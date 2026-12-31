use super::*;

fn names(obj: &Value, key: &str, collection: &str) -> Result<Vec<String>> {
    let Some(arr) = obj.get(key) else {
        return Ok(Vec::new());
    };
    arr.as_array()
        .ok_or_else(bad)?
        .iter()
        .map(|name| Ok(id(name.as_str().ok_or_else(bad)?, collection)?.to_owned()))
        .collect()
}
pub(in crate::admin) fn user(v: &Value) -> Result<User> {
    let name = id(field(v, "name")?, "users")?;
    if name != field(v, "accessKey")? {
        return Err(bad());
    }
    let policies = names(v, "policies", "policies")?;
    Ok(User {
        access_key: name.into(),
        secret_key: None,
        status: match field(v, "status")? {
            "ENABLED" => UserStatus::Enabled,
            "DISABLED" => UserStatus::Disabled,
            _ => return Err(bad()),
        },
        member_of: names(v, "groupNames", "groups")?,
        policy_name: (!policies.is_empty()).then(|| policies.join(",")),
    })
}
pub(in crate::admin) fn service_account(v: &Value) -> Result<ServiceAccount> {
    let key = id(field(v, "name")?, "serviceAccounts")?;
    if field(v, "accessKey")? != key {
        return Err(bad());
    }
    let mut sa = ServiceAccount::new(key);
    sa.parent_user = Some(id(field(v, "parent")?, "users")?.into());
    sa.implied_policy = Some(v["impliedPolicy"].as_bool().ok_or_else(bad)?);
    sa.account_status = Some(
        if v["enabled"].as_bool().ok_or_else(bad)? {
            "on"
        } else {
            "off"
        }
        .into(),
    );
    sa.expiration = v["expireTime"].as_str().map(String::from);
    sa.policy = v.get("policy").map(Value::to_string);
    sa.name = v["displayName"].as_str().map(String::from);
    sa.description = v["description"].as_str().map(String::from);
    Ok(sa)
}
impl AdminClient {
    async fn user_policy_view(&self, path: &str, entity: &str) -> Result<(Vec<String>, String)> {
        let view = self
            .v5(Method::GET, path, &[("view", "DETAIL")], None)
            .await?;
        if field(&view, "name")? != format!("users/{entity}")
            || field(&view, "accessKey")? != entity
            || view["policyStatus"]["state"] != "AVAILABLE"
            || !view["policies"].is_array()
        {
            return Err(bad());
        }
        let policies = names(&view, "policies", "policies")?;
        if !valid_capability_names(&policies) || policies.iter().any(|p| p.contains(',')) {
            return Err(bad());
        }
        Ok((
            policies,
            checked_etag(field(&view, "accessEtag")?)?.to_owned(),
        ))
    }

    async fn v5_user_policy_change(
        &self,
        entity: &str,
        policies: &[String],
        attach: bool,
    ) -> Result<Vec<String>> {
        let path = resource("users", entity)?;
        let (before, etag) = self.user_policy_view(&path, entity).await?;
        let changed: Vec<_> = policies
            .iter()
            .filter(|p| before.contains(p) != attach)
            .cloned()
            .collect();
        // The server must authorize even a no-op against this exact revision.
        let mut next: std::collections::BTreeSet<_> = before.into_iter().collect();
        for name in &changed {
            if attach {
                next.insert(name.clone());
            } else {
                next.remove(name);
            }
        }
        let refs: Vec<_> = next.iter().map(|p| format!("policies/{p}")).collect();
        let receipt = self
            .v5_post(
                &format!("{path}:setAccess"),
                json!({"policies":refs,"etag":etag}),
            )
            .await?;
        let (after, revision) = self
            .user_policy_view(&path, entity)
            .await
            .map_err(|_| unknown_write())?;
        if receipt["name"] != format!("users/{entity}")
            || receipt["accessEtag"] != revision
            || next != after.into_iter().collect()
        {
            return Err(unknown_write());
        }
        Ok(changed)
    }

    pub(in crate::admin) async fn v5_binding_change(
        &self,
        group: bool,
        entity: &str,
        policies: &[String],
        attach: bool,
    ) -> Result<Vec<String>> {
        let principal = format!("{}/{entity}", if group { "groups" } else { "users" });
        let refs: Vec<_> = policies.iter().map(|p| format!("policies/{p}")).collect();
        if serde_json::to_vec(&json!({"principal":principal,"policies":refs}))?.len()
            > MAX_IAM_POLICY_DETACH_REQUEST_BYTES
        {
            return Err(Error::InvalidPath(
                "Policy binding request exceeds the request size limit".into(),
            ));
        }
        if !group && self.get_v5_api_capabilities().await?.user_policy_edits() {
            return self.v5_user_policy_change(entity, policies, attach).await;
        }
        let bindings = self
            .pages(
                "policyBindings:search",
                "policyBindings",
                &[],
                Some(json!({"principals":[principal]})),
            )
            .await?;
        let [binding] = bindings.as_slice() else {
            return Err(bad());
        };
        if field(binding, "principal")? != principal {
            return Err(bad());
        }
        let before = names(binding, "policies", "policies")?;
        let updated = self
            .v5_post(
                if attach {
                    "policyBindings:attach"
                } else {
                    "policyBindings:detach"
                },
                json!({"principal":principal,"policies":refs,"etag":revision(binding)?}),
            )
            .await?;
        if field(&updated, "principal")? != principal || !updated["policies"].is_array() {
            return Err(bad());
        }
        let after = names(&updated, "policies", "policies")?;
        if policies.iter().any(|p| after.contains(p) != attach) {
            return Err(bad());
        }
        Ok(policies
            .iter()
            .filter(|p| before.contains(p) != attach)
            .cloned()
            .collect())
    }
    pub(in crate::admin) async fn v5_sa_update(
        &self,
        key: &str,
        req: UpdateServiceAccountRequest,
    ) -> Result<()> {
        let path = resource("serviceAccounts", key)?;
        let mut changes = json!({"displayName":req.new_name,"description":req.new_description,"expireTime":req.new_expiration});
        if let Some(policy) = req.new_policy {
            changes["policy"] = serde_json::from_str(&policy)?;
        }
        if let Some(s) = req.new_status {
            changes["enabled"] = json!(match s.as_str() {
                "on" | "enabled" => true,
                "off" | "disabled" => false,
                _ => return Err(Error::General("Invalid service account status".into())),
            });
        }
        let map = changes.as_object_mut().ok_or_else(bad)?;
        map.retain(|_, v| !v.is_null());
        let mask = map.keys().cloned().collect::<Vec<_>>().join(",");
        if req.new_secret_key.is_some() && !mask.is_empty() {
            return Err(Error::General(
                "Rotate the secret separately from service account changes".into(),
            ));
        }
        let sa = self.v5_resource("serviceAccounts", key).await?;
        if let Some(secret) = req.new_secret_key {
            self.v5_post(
                &format!("{path}:rotateSecret"),
                json!({"etag":revision(&sa)?,"newSecretKey":secret}),
            )
            .await?;
        } else {
            changes["name"] = sa["name"].clone();
            changes["etag"] = json!(revision(&sa)?);
            self.v5(
                Method::PATCH,
                &path,
                &[("updateMask", &mask)],
                Some(changes),
            )
            .await?;
        }
        Ok(())
    }
}

impl AdminClient {
    pub async fn v5_account(&self, mfa: bool) -> Result<Value> {
        self.v5_get(if mfa { "account/mfa" } else { "account" })
            .await
    }
    pub async fn v5_access_key(&self, key: &str) -> Result<Value> {
        self.v5_resource("accessKeys", key).await
    }
    pub async fn v5_user_mfa(&self, key: &str, reset: bool) -> Result<Value> {
        let path = resource("users", key)?;
        let mfa = self.v5_get(&format!("{path}/mfa")).await?;
        if field(&mfa, "name")? != format!("users/{key}/mfa") {
            return Err(bad());
        }
        if !reset {
            return Ok(mfa);
        }
        self.v5_post(
            &format!("{path}:resetMfa"),
            json!({"etag":revision(&mfa)?,"reason":"Operator requested MFA reset via rc"}),
        )
        .await
    }
    pub async fn v5_reset_secret(&self, key: &str, secret: &SecretValue) -> Result<Value> {
        let user = self.v5_resource("users", key).await?;
        let v = self
            .v5_post(
                &format!("{}:resetSecret", resource("users", key)?),
                json!({"etag":revision(&user)?,"newSecretKey":secret.expose()}),
            )
            .await?;
        if !v["sessionsRevoked"].is_boolean() {
            return Err(bad());
        }
        Ok(json!({"sessionsRevoked":v["sessionsRevoked"],"propagationState":v["propagationState"]}))
    }
    pub(in crate::admin) async fn v5_keys(
        &self,
        q: &BulkAccessKeyQuery,
    ) -> Result<Vec<AccessKeyRecord>> {
        use rc_core::admin::AccessKeyListType;
        q.validate()?;
        let provider = q.provider.to_string();
        // GET lists the caller's keys. Searching with no principals lists all visible owners.
        let rows = if !q.all && q.users.is_empty() {
            self.pages("accessKeys", "accessKeys", &[("provider", &provider)], None)
                .await?
        } else {
            self.pages(
                "accessKeys:search",
                "accessKeys",
                &[],
                Some(json!({"provider":provider,"principals":q.users})),
            )
            .await?
        };
        let mut records = Vec::new();
        for row in rows {
            if field(&row, "provider")? != provider {
                return Err(bad());
            }
            let kind = match field(&row, "kind")? {
                "SERVICE_ACCOUNT" => AccessKeyKind::ServiceAccount,
                "STS" => AccessKeyKind::Sts,
                "USER" => continue,
                _ => return Err(bad()),
            };
            if matches!(
                (q.list_type, kind),
                (AccessKeyListType::UsersOnly, _)
                    | (AccessKeyListType::StsOnly, AccessKeyKind::ServiceAccount)
                    | (AccessKeyListType::ServiceAccountsOnly, AccessKeyKind::Sts)
            ) {
                continue;
            }
            records.push(AccessKeyRecord {
                access_key: id(field(&row, "name")?, "accessKeys")?.into(),
                kind,
                provider: q.provider,
                parent_user: field(&row, "parent")?.into(),
                expiration: row["expireTime"].as_str().map(String::from),
                account_status: None,
                name: None,
                description: None,
                implied_policy: None,
            });
        }
        Ok(records)
    }
    pub(in crate::admin) async fn v5_entities(
        &self,
        q: &PolicyEntitiesQuery,
    ) -> Result<PolicyEntitiesResult> {
        use rc_core::admin::{GroupPolicyEntities, PolicyEntities, UserPolicyEntities};
        q.validate()?;
        let principals: Vec<_> = q
            .users
            .iter()
            .map(|u| format!("users/{u}"))
            .chain(q.groups.iter().map(|g| format!("groups/{g}")))
            .collect();
        let policies: Vec<_> = q.policies.iter().map(|p| format!("policies/{p}")).collect();
        let mut body = json!({});
        if !principals.is_empty() {
            body["principals"] = json!(principals)
        }
        if !policies.is_empty() {
            body["policies"] = json!(policies)
        }
        let rows = self
            .pages("policyBindings:search", "policyBindings", &[], Some(body))
            .await?;
        let mut result = PolicyEntitiesResult {
            timestamp: jiff::Timestamp::now(),
            user_mappings: vec![],
            group_mappings: vec![],
            policy_mappings: vec![],
        };
        let mut reverse = BTreeMap::new();
        for row in rows {
            let p = field(&row, "principal")?;
            let group = p.starts_with("groups/");
            let key = id(p, if group { "groups" } else { "users" })?.to_string();
            let policies = names(&row, "policies", "policies")?;
            for policy in &policies {
                let mapping = reverse
                    .entry(policy.clone())
                    .or_insert_with(|| PolicyEntities {
                        policy: policy.clone(),
                        users: vec![],
                        groups: vec![],
                    });
                if group {
                    mapping.groups.push(key.clone())
                } else {
                    mapping.users.push(key.clone())
                }
            }
            if group {
                result.group_mappings.push(GroupPolicyEntities {
                    group: key,
                    policies,
                })
            } else {
                result.user_mappings.push(UserPolicyEntities {
                    user: key,
                    policies,
                    member_of_mappings: vec![],
                })
            }
        }
        result.policy_mappings = reverse.into_values().collect();
        Ok(result)
    }
}

impl AdminClient {
    pub async fn v5_oidc(&self, key: Option<&str>) -> Result<Value> {
        match key {
            Some(k)
                if k.trim().is_empty() || k.contains('/') || k.chars().any(char::is_control) =>
            {
                Err(Error::InvalidPath("Invalid provider ID".into()))
            }
            Some(k) => oidc_result(
                self.v5_resource("identityProviders", &format!("oidc:{k}"))
                    .await?,
            ),
            None => Ok(
                json!({"identityProviders":self.pages("identityProviders","identityProviders",&[("providerType","OIDC")],None).await?.into_iter().map(oidc_result).collect::<Result<Vec<_>>>()?}),
            ),
        }
    }
    pub async fn v5_oidc_delete(&self, key: &str) -> Result<Value> {
        let current = self.v5_oidc(Some(key)).await?;
        if current["settings"]["source"] != "PERSISTED" {
            return Err(Error::Conflict("Environment-managed OIDC provider".into()));
        }
        self.v5(
            Method::DELETE,
            &resource("identityProviders", &format!("oidc:{key}"))?,
            &[("etag", revision(&current)?)],
            None,
        )
        .await?;
        Ok(json!({"deleted":true}))
    }
    pub async fn v5_oidc_validate(&self, request: OidcValidationRequest) -> Result<Value> {
        request.validate()?;
        let raw = serde_json::to_value(request)?;
        let mut settings = json!({});
        for (key, value) in raw.as_object().ok_or_else(bad)? {
            if value.is_null() || key == "provider_id" {
                continue;
            }
            let mut parts = key.split('_');
            let mut name = parts.next().unwrap_or_default().to_string();
            for part in parts {
                let mut chars = part.chars();
                if let Some(c) = chars.next() {
                    name.push(c.to_ascii_uppercase());
                    name.extend(chars)
                }
            }
            settings[name] = value.clone();
        }
        let preview = self
            .v5_post(
                "identityProviders:validate",
                json!({"providerType":"OIDC","settings":settings}),
            )
            .await?;
        if preview["valid"] != true {
            return Err(Error::Config("OIDC validation failed".into()));
        }
        Ok(json!({"valid":true}))
    }
    pub async fn v5_oidc_change(
        &self,
        key: &str,
        mut change: Value,
        create: bool,
        dry_run: bool,
    ) -> Result<Value> {
        let current = match self.v5_oidc(Some(key)).await {
            Ok(v) => Some(v),
            Err(Error::NotFound(_)) if create => None,
            Err(e) => return Err(e),
        };
        if current
            .as_ref()
            .is_some_and(|v| v["settings"]["source"] != "PERSISTED")
        {
            return Err(Error::Conflict("Environment-managed OIDC provider".into()));
        }
        if change == json!({}) {
            return Err(Error::InvalidPath("No OIDC changes supplied".into()));
        }
        if current.is_none()
            && ["configUrl", "clientId"].iter().any(|key| {
                change["settings"][key]
                    .as_str()
                    .is_none_or(|s| s.trim().is_empty())
            })
        {
            return Err(Error::InvalidPath(
                "Creating an OIDC provider requires --config-url and --client-id".into(),
            ));
        }
        if dry_run {
            return Ok(
                json!({"providerId":key,"dryRun":true,"create":current.is_none(),"fields":change.as_object().ok_or_else(bad)?.keys().collect::<Vec<_>>()}),
            );
        }
        if let Some(v) = current {
            let mask = change
                .as_object()
                .ok_or_else(bad)?
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(",");
            if mask.is_empty() {
                return Err(Error::InvalidPath("No OIDC changes supplied".into()));
            }
            change["name"] = v["name"].clone();
            change["etag"] = json!(revision(&v)?);
            self.v5(
                Method::PATCH,
                &resource("identityProviders", &format!("oidc:{key}"))?,
                &[("updateMask", &mask)],
                Some(change),
            )
            .await
            .and_then(oidc_result)
        } else {
            change["providerType"] = json!("OIDC");
            self.v5(
                Method::POST,
                "identityProviders",
                &[("providerId", key)],
                Some(change),
            )
            .await
            .and_then(oidc_result)
        }
    }
}

fn oidc_result(mut v: Value) -> Result<Value> {
    if v["providerType"] != "OIDC" || !field(&v, "name")?.starts_with("identityProviders/oidc:") {
        return Err(bad());
    }
    v.as_object_mut().ok_or_else(bad)?.retain(|k, _| {
        matches!(
            k.as_str(),
            "name" | "enabled" | "providerType" | "credentialsConfigured" | "settings" | "etag"
        )
    });
    v["settings"]
        .as_object_mut()
        .ok_or_else(bad)?
        .retain(|k, _| {
            matches!(
                k.as_str(),
                "source" | "displayName" | "redirectUriDynamic" | "hideFromUi"
            )
        });
    Ok(v)
}
