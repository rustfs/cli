mod local;

use super::*;
use rc_core::admin::validate_kms_bundle_name;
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
    if v.get("createTime").is_some_and(|date| {
        date.as_str()
            .is_none_or(|s| s.parse::<jiff::Timestamp>().is_err())
    }) || ["origin", "keyManager"]
        .iter()
        .any(|key| v.get(*key).is_some_and(|v| !v.is_string()))
    {
        return Err(bad());
    }
    project(
        &mut v,
        &[
            "name",
            "state",
            "keyUsage",
            "description",
            "tags",
            "deleteTime",
            "createTime",
            "origin",
            "keyManager",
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
// PARTIAL has one specific meaning for reload: this node committed, but
// the peer broadcast was not fully acknowledged. Other operations still fail.
fn reload_result(mut value: Value, request: &str, etag: &str) -> Result<Value> {
    if value["done"] != true && value["metadata"]["state"] != "PARTIAL" {
        return operation(value);
    }
    if value["name"] != format!("operations/reload-kms-{request}-{}", etag.trim_matches('"'))
        || value["done"] != true
        || value["metadata"]["target"] != "kms"
        || !matches!(
            value["metadata"]["state"].as_str(),
            Some("SUCCEEDED" | "PARTIAL")
        )
        || !value["error"].is_null()
    {
        return Err(bad());
    }
    let response = kms_result(value["response"].take())?;
    if response["state"] != "RUNNING" {
        return Err(bad());
    }
    project(&mut value, &["name", "done", "metadata", "response"])?;
    project(
        &mut value["metadata"],
        &["target", "state", "cancelable", "resultsAvailable"],
    )?;
    value["response"] = response;
    Ok(value)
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
                    reload_result(v, &request_id, revision(&kms)?)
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
    // DeleteKey does not imply DescribeKey. Only a typed V5 denial may
    // select the single-key revision read, never a failed or ambiguous read.
    async fn kms_delete_revision(&self, key: &str, action: &str) -> Result<Value> {
        let path = key_path(key)?;
        let response = self
            .v5_send_with_denial(
                Method::GET,
                &format!("v5/{path}"),
                &[],
                None,
                "application/json",
            )
            .await?;
        if response.status() != StatusCode::FORBIDDEN {
            return key_result(Self::v5_json(response, false).await?, Some(&path));
        }
        let bytes = read_bounded_response_body(response, 16 * 1024, "Admin v5 denial")
            .await
            .map_err(|_| access_denied())?;
        let denial: Value = serde_json::from_slice(&bytes).map_err(|_| access_denied())?;
        let err = &denial["error"];
        let details = err["details"].as_array().ok_or_else(access_denied)?;
        if err["code"] != 403
            || err["status"] != "PERMISSION_DENIED"
            || details.len() != 1
            || details[0]["@type"] != "type.googleapis.com/google.rpc.ErrorInfo"
            || details[0]["domain"] != "admin.rustfs.com"
            || details[0]["reason"] != "ACCESS_DENIED"
        {
            return Err(access_denied());
        }
        let mut page = self
            .v5(Method::GET, "kmsKeys", &[("deleteRevisionFor", key)], None)
            .await?;
        if page.get("nextPageToken").is_some() || page.get("unreadableKeyIds").is_some() {
            return Err(bad());
        }
        let [row] = page["kmsKeys"]
            .as_array_mut()
            .ok_or_else(bad)?
            .as_mut_slice()
        else {
            return Err(bad());
        };
        let current = key_result(row.take(), Some(&path))?;
        kms_revision(&current)?;
        let state = field(&current, "state")?;
        if !matches!(
            (action, state),
            ("scheduleDeletion", "ENABLED" | "DISABLED")
                | ("cancelDeletion" | "destroy", "PENDING_DELETION")
        ) {
            return Err(bad());
        }
        Ok(current)
    }

    pub async fn v5_kms_key_action(
        &self,
        key: &str,
        action: &str,
        mut body: Value,
    ) -> Result<Value> {
        let current = match action {
            "scheduleDeletion" | "cancelDeletion" | "destroy" => {
                self.kms_delete_revision(key, action).await?
            }
            _ => self.v5_kms_key(Some(key), false).await?,
        };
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
        r.validate()?;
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

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn kms_revision(value: &Value) -> Result<&str> {
    let etag = revision(value)?;
    if !digest(&etag[1..etag.len() - 1]) {
        return Err(bad());
    }
    Ok(etag)
}

// The submission ID names the only restore that may be inspected or
// aborted. A missing or mismatched receipt never supplies a recovery ID.
fn archive_restore_result(id: Uuid, result: Result<Value>) -> Result<Value> {
    let name = format!("operations/create-kms-restore-{id}");
    let target = format!("kmsRestores/{id}");
    let unknown = || {
        Error::Network(format!(
            "The outcome is unknown. Inspect {name} with rc admin operation before retrying."
        ))
    };
    let mut value = match result {
        Err(Error::Network(_)) => return Err(unknown()),
        other => other?,
    };
    let meta = &value["metadata"];
    if value["name"] != name
        || value["done"] != true
        || meta["target"] != target
        || meta["cancelable"] != false
        || meta["resultsAvailable"] != false
    {
        return Err(unknown());
    }

    let response = &value["response"];
    let progress = match meta["state"].as_str() {
        Some("SUCCEEDED") => "COMPLETED",
        Some("PARTIAL") => "INCOMPLETE",
        Some("FAILED") if response.is_null() && value["error"]["code"] == 13 => {
            return operation(value);
        }
        Some("CANCELLED") if response.is_null() && value["error"]["code"] == 1 => {
            return operation(value);
        }
        _ => return Err(unknown()),
    };
    if !value["error"].is_null()
        || response["name"] != target
        || response["progress"]["state"] != progress
        || kms_revision(response).is_err()
    {
        return Err(unknown());
    }
    project(&mut value, &["name", "done", "metadata", "response"])?;
    project(
        &mut value["metadata"],
        &["state", "target", "cancelable", "resultsAvailable"],
    )?;
    project(&mut value["response"], &["name", "progress", "etag"])?;
    project(&mut value["response"]["progress"], &["state"])?;
    operation(value)
}

fn generation_number(raw: &str) -> Result<u64> {
    let number = raw.parse::<u64>().map_err(|_| bad())?;
    if number.to_string() != raw {
        return Err(bad());
    }
    Ok(number)
}

fn validate_restore_input(
    bundle: &str,
    generation: Option<u64>,
    apply: Option<&KmsRestoreRequest>,
) -> Result<()> {
    validate_kms_bundle_name(bundle)?;
    if let Some(request) = apply {
        request.validate()?;
        validate_kms_bundle_name(&request.confirm_backup_id)?;
        if request.bundle != bundle || request.observed_generation != generation {
            return Err(Error::InvalidPath(
                "KMS restore confirmation does not match its source".into(),
            ));
        }
    }
    Ok(())
}

fn canonical_uuid(raw: &str) -> Option<Uuid> {
    Uuid::try_parse(raw).ok().filter(|id| {
        id.get_variant() == uuid::Variant::RFC4122
            && id.get_version() == Some(uuid::Version::Random)
            && id.hyphenated().to_string() == raw
    })
}

fn kms_id(name: &str, prefix: &str) -> Result<Uuid> {
    name.strip_prefix(prefix)
        .and_then(canonical_uuid)
        .ok_or_else(|| Error::InvalidPath("Invalid KMS operation or upload ID.".into()))
}

impl AdminClient {
    pub async fn v5_kms_restore(
        &self,
        key: &str,
        generation: Option<u64>,
        apply: Option<&KmsRestoreRequest>,
    ) -> Result<Value> {
        self.v5_kms_restore_with_ids(key, generation, apply, false, None, None)
            .await
    }

    pub async fn v5_kms_restore_with_ids(
        &self,
        key: &str,
        generation: Option<u64>,
        apply: Option<&KmsRestoreRequest>,
        local: bool,
        request_id: Option<&str>,
        plan_id: Option<&str>,
    ) -> Result<Value> {
        // Decide the namespace before any I/O. Reserved or foreign operation
        // IDs cannot become local filenames on a failed lookup.
        if local || (!key.starts_with("kms-restore-") && !key.starts_with("create-kms-")) {
            if !local
                && key
                    .get(key.len().saturating_sub(36)..)
                    .is_some_and(|suffix| Uuid::try_parse(suffix).is_ok())
            {
                return Err(Error::InvalidPath("Expected a KMS backup operation or restore upload ID. Use --local for a named bundle.".into()));
            }
            return self
                .v5_kms_local_restore(key, generation, apply, request_id, plan_id)
                .await;
        }
        if request_id.is_some() || plan_id.is_some() {
            return Err(Error::InvalidPath(
                "--request-id and --plan-id require a local restore".into(),
            ));
        }
        validate_restore_input(key, generation, apply)?;
        let upload = if key.starts_with("kms-restore-") {
            kms_id(key, "kms-restore-")?;
            format!("uploads/{key}")
        } else {
            let request = kms_id(key, "create-kms-backup-")?;
            let operation = self.v5_operation(key).await?;
            if operation["done"] != true
                || operation["metadata"]["state"] != "SUCCEEDED"
                || operation["metadata"]["target"] != "kmsBackups"
                || !operation["error"].is_null()
            {
                return Err(Error::Conflict(
                    "A completed KMS backup operation is required".into(),
                ));
            }
            let backup = &operation["response"];
            let backup_id = id(field(backup, "name")?, "kmsBackups")?;
            validate_kms_bundle_name(backup_id).map_err(|_| bad())?;
            let artifact = &backup["artifact"];
            if artifact["name"] != format!("artifacts/kms-backup-{request}") {
                return Err(bad());
            }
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
        let mut preview = self.v5_post("kmsRestores:validate", body.clone()).await?;
        if preview["valid"] != true
            || preview
                .get("issues")
                .is_some_and(|issues| issues.as_array().is_none_or(|items| !items.is_empty()))
        {
            return Err(Error::Conflict("KMS restore preflight failed".into()));
        }
        project(
            &mut preview,
            &["valid", "issues", "planId", "expireTime", "changes"],
        )?;
        field(&preview, "planId")?;
        for row in preview["changes"].as_array_mut().ok_or_else(bad)? {
            project(row, &["field", "reason", "message"])?;
        }
        let changes = preview["changes"].as_array().ok_or_else(bad)?;
        let change = |key: &str| {
            let mut matching = changes.iter().filter(|row| row["field"] == key);
            let row = matching.next().ok_or_else(bad)?;
            if matching.next().is_some() {
                return Err(bad());
            }
            field(row, "message")
        };
        let seen = change("observedGeneration")?;
        let parsed = generation_number(seen)?;
        if generation.is_some_and(|value| value != parsed)
            || change("confirmConflictPolicy")? != "RESTORE_INTO_EMPTY_TARGET"
        {
            return Err(Error::Conflict(
                "KMS restore preview does not match the requested generation or policy".into(),
            ));
        }
        validate_kms_bundle_name(change("confirmBackupId")?).map_err(|_| bad())?;
        let Some(apply) = apply else {
            return Ok(preview);
        };
        if change("confirmBackupId")? != apply.confirm_backup_id {
            return Err(Error::Conflict(
                "KMS restore confirmations do not match the preview".into(),
            ));
        }
        body["planId"] = json!(field(&preview, "planId")?);
        body["observedGeneration"] = json!(seen);
        body["confirmBackupId"] = json!(apply.confirm_backup_id);
        body["confirmConflictPolicy"] = json!("RESTORE_INTO_EMPTY_TARGET");
        let id = Uuid::new_v4();
        let result = self
            .v5(
                Method::POST,
                "kmsRestores",
                &[("requestId", &id.to_string())],
                Some(body),
            )
            .await;
        archive_restore_result(id, result)
    }
    pub async fn v5_kms_abort(
        &self,
        operation_id: &str,
        request: &KmsRestoreAbortRequest,
    ) -> Result<Value> {
        request.validate()?;
        let operation_id = operation_id
            .strip_prefix("operations/")
            .unwrap_or(operation_id);
        kms_id(operation_id, "create-kms-restore-")?;
        let op = self.v5_operation(operation_id).await?;
        let restore = &op["response"];
        let key = id(field(restore, "name")?, "kmsRestores")?;
        if op["name"] != format!("operations/create-kms-restore-{key}")
            || op["done"] != true
            || !op["error"].is_null()
            || op["metadata"]["state"] != "PARTIAL"
            || op["metadata"]["target"] != restore["name"]
            || restore["progress"]["state"] != "INCOMPLETE"
        {
            return Err(Error::Conflict("This restore cannot be aborted".into()));
        }
        let etag = kms_revision(restore)?;
        let unknown = || {
            Error::Network(format!(
                "The outcome is unknown. Inspect operations/{operation_id} before retrying."
            ))
        };
        let body = json!({
            "etag":etag,
            "confirmTargetKeyDir":request.confirm_target_key_dir,
            "requestId":Uuid::new_v4().to_string()
        });
        let mut canceled = self
            .v5_post(&format!("{}:abort", resource("kmsRestores", key)?), body)
            .await
            .map_err(|error| match error {
                Error::Network(_) => unknown(),
                other => other,
            })?;
        if canceled["name"] != restore["name"]
            || canceled["progress"]["state"] != "CANCELED"
            || !canceled["error"].is_null()
            || kms_revision(&canceled).map_err(|_| unknown())? == etag
        {
            return Err(unknown());
        }
        project(&mut canceled, &["name", "progress", "etag"])?;
        project(&mut canceled["progress"], &["state"])?;
        Ok(canceled)
    }
}
