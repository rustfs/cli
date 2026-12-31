use super::*;
use rc_core::admin::{
    BackfillStartRequest, OnDemandMigrationConfigRequest, SkipExisting, TierConfig, TierCreds,
};

fn check_tier_write(value: Value, path: &str) -> Result<Value> {
    if value["name"] != path
        || value["state"] != "ACTIVE"
        || value["credentialsConfigured"] != true
        || revision(&value).is_err()
    {
        return Err(unknown_write());
    }
    Ok(value)
}

impl AdminClient {
    pub async fn v5_migration_set(
        &self,
        bucket: &str,
        r: &OnDemandMigrationConfigRequest,
        dry: bool,
    ) -> Result<Value> {
        r.validate()?;
        let path = format!("{}/migration", resource("buckets", bucket)?);
        let old = self.v5_get(&path).await?;
        let source = &r.source;
        let credentials=source.credentials.as_ref().map(|c|json!({"accessKey":c.access_key,"secretKey":c.secret_key.as_str(),"sessionToken":c.session_token.as_ref().map(|v|v.as_str())}));
        if old["name"] != path {
            return Err(bad());
        }
        let mut input = json!({"name":path,"etag":revision(&old)?,"enabled":r.enabled,"source":{"provider":source.provider.as_str().to_ascii_uppercase(),"endpoint":source.endpoint,"region":source.region,"bucket":source.bucket,"pathStyle":source.path_style.as_str().to_ascii_uppercase(),"options":{"skipTlsVerify":source.tls.skip_verify,"caCertPem":source.tls.ca_cert_pem}},"filter":r.filter,"policy":r.policy});
        let mask = if let Some(secret) = credentials {
            input["credentials"] = secret;
            "enabled,source,filter,policy,credentials"
        } else {
            "enabled,source,filter,policy"
        };
        let request_id = uuid::Uuid::new_v4().to_string();
        let mode = if dry {
            ("validateOnly", "true")
        } else {
            ("requestId", request_id.as_str())
        };
        let result = self
            .v5(
                Method::PATCH,
                &path,
                &[("updateMask", mask), mode],
                Some(input),
            )
            .await?;
        if result["name"] != path
            || field(&result, "bucketIncarnationId")? != field(&old, "bucketIncarnationId")?
        {
            return Err(bad());
        }
        Ok(result)
    }
    pub async fn v5_migration(
        &self,
        bucket: &str,
        action: &str,
        request: Option<&BackfillStartRequest>,
    ) -> Result<Value> {
        let base = resource("buckets", bucket)?;
        let path = format!("{base}/migration");
        let job = format!("{base}/backfill");
        let request_id = uuid::Uuid::new_v4().to_string();
        match action {
            "get" => self.v5_get(&path).await,
            "status" => self.v5_get(&format!("{base}/migrationStatus")).await,
            "backfill" => self.v5_get(&job).await,
            "cancel" => {
                let state = self.v5_get(&job).await?;
                self.v5_post(
                    &format!("{job}:cancel"),
                    json!({"runId":field(&state["job"],"runId")?,"requestId":request_id}),
                )
                .await
            }
            "start" | "remove" => {
                let read = if action == "start" {
                    format!("{base}/migrationStatus")
                } else {
                    path.clone()
                };
                let current = self.v5_get(&read).await?;
                if current["name"] != read {
                    return Err(bad());
                }
                let mut body = json!({"etag":revision(&current)?,"requestId":request_id});
                if action == "remove" {
                    return self.v5_post(&format!("{path}:reset"), body).await;
                }
                let r = request.ok_or_else(bad)?;
                body["dryRun"] = json!(r.dry_run);
                if let Some(p) = &r.prefix {
                    body["prefix"] = json!(p)
                }
                body["skipExisting"] = json!(r.skip_existing != Some(SkipExisting::EtagOrSize));
                let receipt = operation(self.v5_post(&format!("{job}:start"), body).await?)?;
                if receipt["name"] != format!("operations/start-bucket-backfill-{request_id}")
                    || receipt["metadata"]["target"] != job
                    || uuid::Uuid::parse_str(field(&receipt["metadata"], "runId")?).is_err()
                {
                    return Err(bad());
                }
                Ok(receipt)
            }
            _ => Err(bad()),
        }
    }
    pub(in crate::admin) async fn v5_transition_start(
        &self,
        r: &ManualTransitionRunRequest,
        wait: bool,
    ) -> Result<ManualTransitionRunResponse> {
        let mut body = json!({"bucket":r.bucket,"mode":"ASYNC","dryRun":r.dry_run});
        if !r.prefix.is_empty() {
            body["prefix"] = json!(r.prefix);
        }
        if r.max_objects > 0 {
            body["maxObjects"] = json!(r.max_objects);
        }
        if let Some(duration) = r.max_duration_seconds {
            body["maxDurationSeconds"] = json!(duration);
        }
        if let Some(tier) = &r.tier {
            body["tier"] = json!(tier);
        }
        let job = self
            .v5(
                Method::POST,
                "transitionJobs",
                &[("requestId", &uuid::Uuid::new_v4().to_string())],
                Some(body),
            )
            .await?;
        let key = id(field(&job, "name")?, "transitionJobs")?;
        loop {
            let detail = self.manual_transition_job_status(key).await?;
            if detail.bucket != r.bucket
                || detail.prefix != r.prefix
                || detail.dry_run != r.dry_run
                || detail.tier != r.tier
            {
                return Err(bad());
            }
            if wait
                && matches!(
                    detail.status.as_str(),
                    "pending" | "queued" | "running" | "cancelling" | "cancel_requested"
                )
            {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                continue;
            }
            if wait && !matches!(detail.status.as_str(), "completed" | "partial") {
                return Err(Error::General(format!(
                    "Transition job {key} did not complete. Inspect its status before retrying."
                )));
            }
            return Ok(ManualTransitionRunResponse {
                state: if wait {
                    detail.status
                } else {
                    "accepted".into()
                },
                mode: detail.mode,
                job_id: Some(detail.job_id),
                status_endpoint: Some(detail.status_endpoint),
                cancel_endpoint: Some(detail.cancel_endpoint),
                report: detail.report,
            });
        }
    }
    async fn v5_tier_rows(&self) -> Result<Vec<Value>> {
        let rows = self
            .pages("tiers", "tiers", &[("view", "WITH_STATS")], None)
            .await?;
        let mut names = std::collections::HashSet::new();
        for row in &rows {
            let name = field(row, "name")?;
            resource("tiers", name)?;
            if !names.insert(name) {
                return Err(bad());
            }
        }
        Ok(rows)
    }
    pub(in crate::admin) async fn v5_tiers(&self) -> Result<Vec<TierConfig>> {
        self.v5_tier_rows()
            .await?
            .into_iter()
            .map(|mut row| {
                let provider = field(&row, "provider")?.to_ascii_lowercase();
                let name = field(&row, "name")?.to_owned();
                row.as_object_mut().ok_or_else(bad)?.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "name" | "endpoint" | "bucket" | "prefix" | "region"
                    )
                });
                let mut config: TierConfig =
                    serde_json::from_value(json!({"type":provider,(provider):row}))
                        .map_err(|_| bad())?;
                config.name = name;
                Ok(config)
            })
            .collect()
    }
    pub(in crate::admin) async fn v5_add_tier(&self, c: &TierConfig) -> Result<()> {
        let provider = c.tier_type.to_string().to_lowercase();
        let mut source = serde_json::to_value(c)?[&provider].take();
        let map = source.as_object_mut().ok_or_else(bad)?;
        map.remove("name");
        let mut creds = json!({});
        for k in ["accessKey", "secretKey", "creds"] {
            if let Some(val) = map.remove(k) {
                creds[k] = val
            }
        }
        if let Some(class) = map.remove("storageClass")
            && class != ""
        {
            source["options"] = json!({"storageClass":class})
        }
        source["provider"] = json!(provider);
        let path = resource("tiers", c.tier_name())?;
        let value = self
            .v5(
                Method::POST,
                "tiers",
                &[
                    ("tierId", c.tier_name()),
                    ("requestId", &uuid::Uuid::new_v4().to_string()),
                ],
                Some(json!({"source":source,"credentials":creds})),
            )
            .await?;
        check_tier_write(value, &path).map(|_| ())
    }
    async fn v5_tier_revision(&self, name: &str) -> Result<(String, String)> {
        let path = resource("tiers", name)?;
        let tiers = self.v5_tier_rows().await?;
        let row = tiers
            .iter()
            .find(|v| v["name"] == name)
            .ok_or_else(|| Error::NotFound("Tier".into()))?;
        Ok((path, revision(row)?.to_owned()))
    }

    pub async fn v5_change_tier(&self, name: &str, creds: Option<&TierCreds>) -> Result<Value> {
        let Some(creds) = creds else {
            return self.v5_remove_tier(name, false).await;
        };
        let (path, etag) = self.v5_tier_revision(name).await?;
        let request_id = uuid::Uuid::new_v4().to_string();
        let value = self
            .v5(
                Method::PATCH,
                &path,
                &[("updateMask", "credentials"), ("requestId", &request_id)],
                Some(json!({"name":path,"etag":etag,"credentials":creds})),
            )
            .await?;
        check_tier_write(value, &path)
    }

    pub async fn v5_remove_tier(&self, name: &str, force: bool) -> Result<Value> {
        let (path, etag) = self.v5_tier_revision(name).await?;
        let request_id = uuid::Uuid::new_v4().to_string();
        let mut query = vec![("etag", etag.as_str())];
        if force {
            query.push(("force", "true"));
        }
        query.push(("requestId", &request_id));
        let value = self.v5(Method::DELETE, &path, &query, None).await?;
        if value["name"] != format!("operations/tier-change-{request_id}")
            || value["metadata"]["target"] != "tiers"
        {
            return Err(unknown_write());
        }
        let value = operation(value)?;
        if value["done"] == true
            && (value["metadata"]["state"] != "SUCCEEDED" || value["response"] != json!({}))
        {
            return Err(unknown_write());
        }
        Ok(value)
    }
    pub async fn v5_tier_mutation(
        &self,
        tier: &str,
        mutation: Option<&str>,
        cancel: bool,
    ) -> Result<Value> {
        let path = resource("tiers", tier)?;
        let target = match mutation {
            Some(key) => resource(&format!("{path}/mutations"), key)?,
            None => format!("{path}/latestMutation"),
        };
        let current = self.v5_get(&target).await?;
        if mutation.is_some() && current["name"] != target {
            return Err(bad());
        }
        if mutation.is_none() {
            id(field(&current, "name")?, &format!("{path}/mutations"))?;
        }
        if !cancel {
            return Ok(current);
        }
        let target = field(&current, "name")?;
        self.v5_post(
            &format!("{target}:cancel"),
            json!({"etag":revision(&current)?}),
        )
        .await
    }
}
