use super::*;
use uuid::Uuid;

fn tags(values: &BTreeMap<String, String>) -> Vec<Value> {
    values
        .iter()
        .map(|(k, v)| json!({"key":k,"value":v}))
        .collect()
}

fn key_path(key: &str) -> Result<String> {
    if key.trim().is_empty()
        || key.len() > 2048
        || matches!(key, "." | "..")
        || key.chars().any(char::is_control)
    {
        return Err(Error::InvalidPath("Invalid KMS key".into()));
    }
    Ok(format!("kmsKeys/{}", urlencoding::encode(key)))
}
fn key_id(name: &str) -> Result<String> {
    let decoded = urlencoding::decode(id(name, "kmsKeys")?).map_err(|_| bad())?;
    if key_path(&decoded).map_err(|_| bad())? != name {
        return Err(bad());
    }
    Ok(decoded.into_owned())
}
fn default_key_id(kms: &Value) -> Result<String> {
    let name = field(kms, "defaultKey")?;
    // A published configuration carries its revision and a literal provider ID,
    // which may itself start with "kmsKeys/". Keep resource-name compatibility
    // for summaries without a configuration revision.
    if kms.get("configEtag").is_none() && name.starts_with("kmsKeys/") {
        return key_id(name);
    }
    if key_path(name).is_err() {
        return Err(bad());
    }
    Ok(name.to_owned())
}
fn project(v: &mut Value, allowed: &[&str]) -> Result<()> {
    v.as_object_mut()
        .ok_or_else(bad)?
        .retain(|k, _| allowed.contains(&k.as_str()));
    Ok(())
}
fn key_result(mut v: Value, expected: Option<&str>) -> Result<Value> {
    let name = field(&v, "name")?;
    key_id(name)?;
    if expected.is_some_and(|path| path != name) {
        return Err(bad());
    }
    field(&v, "state")?;
    project(
        &mut v,
        &[
            "name",
            "state",
            "keyUsage",
            "description",
            "tags",
            "deleteTime",
            "impact",
            "etag",
            "defaultAssignment",
        ],
    )?;
    if let Some(tags) = v.get_mut("tags") {
        for tag in tags.as_array_mut().ok_or_else(bad)? {
            project(tag, &["key", "value"])?;
        }
    }
    if let Some(impact) = v.get_mut("impact") {
        project(impact, &["completeness", "coverage", "references"])?;
    }
    if let Some(assignment) = v.get_mut("defaultAssignment") {
        project(assignment, &["state", "configEtag"])?;
    }
    Ok(v)
}
pub(in crate::admin) fn kms_result(mut v: Value) -> Result<Value> {
    if field(&v, "name")? != "kms" {
        return Err(bad());
    }
    field(&v, "provider")?;
    if !matches!(
        field(&v, "state")?,
        "NOT_CONFIGURED" | "CONFIGURED" | "RUNNING" | "ERROR"
    ) {
        return Err(bad());
    }
    revision(&v)?;
    project(
        &mut v,
        &[
            "name",
            "state",
            "provider",
            "etag",
            "healthy",
            "configEtag",
            "defaultKey",
        ],
    )?;
    Ok(v)
}
impl AdminClient {
    pub async fn v5_kms_control(&self, action: &str) -> Result<Value> {
        let request_id = Uuid::new_v4().to_string();
        let body = json!({"requestId":request_id});
        match action {
            "status" => {
                let mut kms = kms_result(self.v5_get("kms").await?)?;
                if kms["state"] == "RUNNING" {
                    let mut status = self.v5_get("kms/status").await?;
                    if status["state"] != kms["state"] || status["provider"] != kms["provider"] {
                        return Err(bad());
                    }
                    field(&status, "backendStatus")?;
                    status["cacheEnabled"].as_bool().ok_or_else(bad)?;
                    for check in status["checks"].as_array_mut().ok_or_else(bad)? {
                        project(check, &["field", "reason", "message"])?;
                    }
                    project(
                        &mut status["capabilities"],
                        &[
                            "encrypt",
                            "decrypt",
                            "generateDataKey",
                            "rotate",
                            "enableDisable",
                            "scheduleDeletion",
                            "versioning",
                            "physicalDelete",
                            "updateKeyMetadata",
                            "rewrap",
                            "productionSupported",
                        ],
                    )?;
                    project(&mut status["clusterConfig"], &["consistent"])?;
                    if let Some(stats) = status.get_mut("cacheStats") {
                        project(
                            stats,
                            &["hitCount", "missCount", "entryCount", "evictionCount"],
                        )?;
                    }
                    for k in [
                        "backendStatus",
                        "checks",
                        "cacheEnabled",
                        "capabilities",
                        "clusterConfig",
                        "cacheStats",
                    ] {
                        if let Some(v) = status.get_mut(k) {
                            kms[k] = v.take();
                        }
                    }
                }
                Ok(kms)
            }
            "backupStatus" => self.v5_get("kms/backupStatus").await,
            "start" => kms_result(self.v5_post("kms:start", body).await?),
            "clearCache" => {
                let receipt = self.v5_post("kms:clearCache", body).await?;
                if receipt["accepted"] != true {
                    return Err(Error::Conflict("KMS cache clear was not accepted".into()));
                }
                Ok(receipt)
            }
            "stop" | "reload" | "restart" => {
                let kms = self.v5_get("kms").await?;
                let mut body = json!({"requestId":request_id,"etag":revision(&kms)?});
                if action == "restart" {
                    body["force"] = json!(true);
                    return kms_result(self.v5_post("kms:start", body).await?);
                }
                let v = self.v5_post(&format!("kms:{action}"), body).await?;
                if action == "reload" {
                    operation(v)
                } else {
                    kms_result(v)
                }
            }
            "rekeyStatus" => {
                self.v5(Method::GET, "kms/rekeyStatus", &[("view", "FULL")], None)
                    .await
            }
            "rekeyCancel" => {
                let job = self.v5_get("kms/rekeyStatus").await?;
                let path = resource("operations", id(field(&job, "operation")?, "operations")?)?;
                self.v5_post(&format!("{path}:cancel"), body).await
            }
            _ => Err(bad()),
        }
    }
    pub async fn v5_kms_default_key(&self) -> Result<String> {
        let kms = self.v5_get("kms").await?;
        default_key_id(&kms)
    }
    pub async fn v5_kms_keys(&self, limit: u32, marker: Option<&str>) -> Result<Value> {
        let limit = limit.to_string();
        let mut query = vec![("pageSize", limit.as_str())];
        if let Some(token) = marker {
            query.push(("pageToken", token))
        }
        let mut v = self.v5(Method::GET, "kmsKeys", &query, None).await?;
        project(&mut v, &["kmsKeys", "unreadableKeyIds", "nextPageToken"])?;
        for row in v["kmsKeys"].as_array_mut().ok_or_else(bad)? {
            *row = key_result(row.take(), None)?;
        }
        Ok(v)
    }
    pub async fn v5_kms_key(&self, key: Option<&str>, impact: bool) -> Result<Value> {
        let default_key;
        let key = match key {
            Some(k) => k,
            None => {
                default_key = self.v5_kms_default_key().await?;
                &default_key
            }
        };
        let path = key_path(key)?;
        let v = self
            .v5(
                Method::GET,
                &path,
                if impact {
                    &[("includeImpact", "true")]
                } else {
                    &[]
                },
                None,
            )
            .await?;
        key_result(v, Some(&path))
    }
    pub async fn v5_kms_create(&self, r: &KmsCreateKeyRequest) -> Result<Value> {
        let mut map = r.tags.clone();
        if let Some(name) = &r.name {
            map.insert("name".into(), name.clone());
        }
        let mut body = json!({"tags":tags(&map)});
        if let Some(d) = &r.description {
            body["description"] = json!(d)
        }
        key_result(
            self.v5(
                Method::POST,
                "kmsKeys",
                &[("requestId", &Uuid::new_v4().to_string())],
                Some(body),
            )
            .await?,
            None,
        )
    }
    pub async fn v5_kms_key_action(
        &self,
        key: &str,
        action: &str,
        mut body: Value,
    ) -> Result<Value> {
        let current = self.v5_kms_key(Some(key), false).await?;
        let path = field(&current, "name")?;
        body["etag"] = json!(revision(&current)?);
        let request_id = Uuid::new_v4().to_string();
        if action == "description" {
            body["name"] = json!(path);
            return key_result(
                self.v5(
                    Method::PATCH,
                    path,
                    &[("updateMask", "description"), ("requestId", &request_id)],
                    Some(body),
                )
                .await?,
                Some(path),
            );
        }
        let action = match action {
            "key_enable" => "enable",
            "key_disable" => "disable",
            "key_rotate" => "rotate",
            "destroy" | "cancelDeletion" | "scheduleDeletion" | "addTags" | "removeTags" => action,
            _ => return Err(bad()),
        };
        if action != "destroy" {
            body["requestId"] = json!(request_id)
        }
        let v = self.v5_post(&format!("{path}:{action}"), body).await?;
        if action == "rotate" {
            operation(v)
        } else if action == "destroy" && v == json!({}) {
            Ok(v)
        } else {
            key_result(v, Some(path))
        }
    }
    pub async fn v5_kms_delete(&self, r: &KmsDeleteKeyRequest) -> Result<Value> {
        if r.force_immediate {
            self.v5_kms_key_action(
                &r.key_id,
                "destroy",
                json!({"confirmKeyId":r.confirm_key_id}),
            )
            .await
        } else {
            self.v5_kms_key_action(
                &r.key_id,
                "scheduleDeletion",
                json!({"pendingWindowInDays":r.pending_window_in_days}),
            )
            .await
        }
    }
    pub async fn v5_kms_tag(&self, r: &KmsTagKeyRequest) -> Result<Value> {
        self.v5_kms_key_action(&r.key_id, "addTags", json!({"tags":tags(&r.tags)}))
            .await
    }
    pub async fn v5_kms_backup(&self, r: &KmsBackupCreateRequest) -> Result<Value> {
        let mut body = json!({});
        if let Some(name) = &r.backup_id {
            body["backupId"] = json!(name);
        }
        operation(
            self.v5(
                Method::POST,
                "kmsBackups",
                &[("requestId", &Uuid::new_v4().to_string())],
                Some(body),
            )
            .await?,
        )
    }
    pub async fn v5_kms_rekey(&self, r: &KmsRekeyStartRequest) -> Result<Value> {
        let mut body = json!({"requestId":Uuid::new_v4().to_string(),"buckets":r.buckets,"allBuckets":r.buckets.is_empty()});
        if let Some(prefix) = &r.prefix {
            body["prefix"] = json!(prefix)
        }
        operation(self.v5_post("kms:rekey", body).await?)
    }
}

impl AdminClient {
    pub async fn v5_kms_restore(
        &self,
        key: &str,
        generation: Option<u64>,
        apply: Option<&KmsRestoreRequest>,
    ) -> Result<Value> {
        let upload = if key.starts_with("kms-restore-") {
            format!("uploads/{key}")
        } else {
            let operation = self.v5_operation(key).await?;
            let artifact = &operation["response"]["artifact"];
            let archive = self
                .v5_download(artifact, "application/zip", 64 * 1024 * 1024)
                .await?;
            self.v5_upload(archive, "KMS_RESTORE", "kmsRestores")
                .await?
        };
        let mut body = json!({"upload":upload});
        if let Some(value) = generation {
            body["observedGeneration"] = json!(value.to_string())
        }
        let preview = self.v5_post("kmsRestores:validate", body.clone()).await?;
        if preview["valid"] != true {
            return Err(Error::Conflict("KMS restore preflight failed".into()));
        }
        let Some(apply) = apply else {
            return Ok(preview);
        };
        let changes = preview["changes"].as_array().ok_or_else(bad)?;
        let change = |key: &str| {
            field(
                changes
                    .iter()
                    .find(|row| row["field"] == key)
                    .ok_or_else(bad)?,
                "message",
            )
        };
        if change("confirmBackupId")? != apply.confirm_backup_id
            || change("confirmConflictPolicy")? != "RESTORE_INTO_EMPTY_TARGET"
            || !matches!(
                apply.confirm_conflict_policy,
                rc_core::admin::KmsRestoreConflictPolicy::RestoreIntoEmptyTarget
            )
        {
            return Err(Error::Conflict(
                "KMS restore confirmations do not match the preview".into(),
            ));
        }
        body["planId"] = json!(field(&preview, "planId")?);
        body["observedGeneration"] = json!(change("observedGeneration")?);
        body["confirmBackupId"] = json!(apply.confirm_backup_id);
        body["confirmConflictPolicy"] = json!("RESTORE_INTO_EMPTY_TARGET");
        operation(
            self.v5(
                Method::POST,
                "kmsRestores",
                &[("requestId", &Uuid::new_v4().to_string())],
                Some(body),
            )
            .await?,
        )
    }
    pub async fn v5_kms_abort(
        &self,
        operation_id: &str,
        request: &KmsRestoreAbortRequest,
    ) -> Result<Value> {
        let op = self.v5_operation(operation_id).await?;
        let restore = &op["response"];
        let key = id(field(restore, "name")?, "kmsRestores")?;
        if op["name"] != format!("operations/create-kms-restore-{key}")
            || restore["progress"]["state"] != "INCOMPLETE"
        {
            return Err(Error::Conflict("This restore cannot be aborted".into()));
        }
        self.v5_post(&format!("{}:abort",resource("kmsRestores",key)?),json!({"etag":revision(restore)?,"confirmTargetKeyDir":request.confirm_target_key_dir,"requestId":Uuid::new_v4().to_string()})).await
    }
}
