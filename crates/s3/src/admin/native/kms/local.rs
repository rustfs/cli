//! Named bundles stay on the server. Never cross over to artifact or upload
//! operations after a failed request. Replaying a confirmed restore keeps
//! both the original request identity and its server-issued plan.
use super::*;

fn local_id(request_id: Option<&str>) -> Result<Uuid> {
    match request_id {
        None => Ok(Uuid::new_v4()),
        Some(raw) => canonical_uuid(raw)
            .ok_or_else(|| Error::InvalidPath("Expected a lowercase UUIDv4 request ID".into())),
    }
}

fn project_fields(value: &mut Value, fields: &[&str]) -> Result<()> {
    project(value, fields)?;
    if fields.iter().any(|key| {
        value
            .get(*key)
            .is_none_or(|v| v.is_object() || v.is_array())
    }) {
        return Err(bad());
    }
    Ok(())
}

fn config_summary(value: &mut Value) -> Result<()> {
    let mut reference = value.get_mut("backendReference").ok_or_else(bad)?.take();
    project_fields(
        &mut reference,
        &["kind", "keyDir", "filePermissions", "masterKeyConfigured"],
    )?;
    if reference["kind"] != "local" {
        return Err(bad());
    }
    project_fields(
        value,
        &[
            "formatVersion",
            "backend",
            "defaultKeyId",
            "allowInsecureDevDefaults",
            "timeoutSecs",
            "retryAttempts",
            "enableCache",
        ],
    )?;
    value["backendReference"] = reference;
    Ok(())
}

fn preview(mut value: Value) -> Result<Value> {
    project(&mut value, &["report", "planId", "configComparison"])?;
    let report = &mut value["report"];
    project(
        report,
        &[
            "backupId",
            "targetDeploymentIdentity",
            "blockers",
            "conflicts",
            "externalMismatches",
        ],
    )?;
    field(report, "targetDeploymentIdentity")?;
    let mut permitted = true;
    for (kind, fields) in [
        ("blockers", &["code", "detail"][..]),
        ("conflicts", &["keyId", "kind", "detail"][..]),
        (
            "externalMismatches",
            &["dependency", "expected", "observed"][..],
        ),
    ] {
        let rows = report[kind].as_array_mut().ok_or_else(bad)?;
        permitted &= rows.is_empty();
        for row in rows {
            project_fields(row, fields)?;
            if fields.iter().any(|key| !row[*key].is_string()) {
                return Err(bad());
            }
            if kind == "externalMismatches" {
                // Never print key verifiers, even if an older server includes them.
                row["expected"] = json!("matches bundle");
                row["observed"] = json!("does not match");
            }
        }
    }
    let backup = report["backupId"].as_str().ok_or_else(bad)?;
    if permitted {
        validate_kms_bundle_name(backup).map_err(|_| bad())?;
        if !digest(field(&value, "planId")?) {
            return Err(bad());
        }
    } else if value.get("planId").is_some() {
        return Err(bad());
    }
    if let Some(comparison) = value.get_mut("configComparison") {
        project(comparison, &["identical", "bundle", "current"])?;
        comparison["identical"].as_bool().ok_or_else(bad)?;
        config_summary(&mut comparison["bundle"])?;
        config_summary(&mut comparison["current"])?;
    }
    Ok(value)
}

impl AdminClient {
    pub async fn v5_kms_local_backup_status(&self) -> Result<Value> {
        let mut value = self.v5_get("kms/localBackupStatus").await?;
        let reason = value
            .get("unavailableReason")
            .map(|v| v.as_str().map(str::to_owned).ok_or_else(bad))
            .transpose()?;
        project_fields(
            &mut value,
            &[
                "serviceStatus",
                "backend",
                "responsibility",
                "exportSupported",
                "deploymentIdentity",
                "backupRoot",
                "backupKekConfigured",
                "backupKekId",
                "backupKekVersion",
                "targetKeyDir",
            ],
        )?;
        if !matches!(
            field(&value, "serviceStatus")?,
            "Running" | "Configured" | "NotConfigured" | "Error"
        ) || !value["exportSupported"].is_boolean()
            || !value["backupKekConfigured"].is_boolean()
        {
            return Err(bad());
        }
        if let Some(reason) = reason {
            value["unavailableReason"] = json!(reason);
        }
        Ok(value)
    }

    // Only an unknown outcome may need a manual replay. Never expose the
    // request payload, bundle names, filesystem paths or provider errors.
    async fn local_write(
        &self,
        path: &str,
        id: Uuid,
        body: Value,
        validate: impl FnOnce(&mut Value) -> Result<()>,
    ) -> Result<Value> {
        let plan = body["planId"]
            .as_str()
            .map(|p| format!(" --plan-id {p}"))
            .unwrap_or_default();
        let unknown = || {
            Error::Network(format!(
                "The outcome is unknown. To replay, use the same deployment, caller and arguments with --request-id {id}{plan}."
            ))
        };
        let mut value = self
            .v5(
                Method::POST,
                path,
                &[("requestId", &id.to_string())],
                Some(body),
            )
            .await
            .map_err(|error| match error {
                Error::Network(_) => unknown(),
                other => other,
            })?;
        validate(&mut value).map_err(|_| unknown())?;
        Ok(value)
    }

    pub async fn v5_kms_local_backup(
        &self,
        request: &KmsBackupCreateRequest,
        request_id: Option<&str>,
    ) -> Result<Value> {
        request.validate()?;
        let mut body = json!({});
        if let Some(name) = &request.backup_id {
            body["backupId"] = json!(name);
        }
        self.local_write("kmsLocalBackups", local_id(request_id)?, body, |value| {
            project_fields(
                value,
                &[
                    "backupId",
                    "snapshotGeneration",
                    "deploymentIdentity",
                    "artifactCount",
                    "manifestDigest",
                    "backupKekId",
                    "backupKekVersion",
                    "sanitizedConfigIncluded",
                ],
            )?;
            let id = field(value, "backupId")?;
            if validate_kms_bundle_name(id).is_err()
                || request
                    .backup_id
                    .as_deref()
                    .is_some_and(|expected| expected != id)
                || field(value, "snapshotGeneration")
                    .and_then(generation_number)
                    .is_err()
                || field(value, "deploymentIdentity").is_err()
                || value["artifactCount"].as_u64().is_none_or(|n| n == 0)
                || !value["manifestDigest"].as_str().is_some_and(digest)
                || field(value, "backupKekId").is_err()
                || !value["backupKekVersion"].is_u64()
                || !value["sanitizedConfigIncluded"].is_boolean()
            {
                return Err(bad());
            }
            Ok(())
        })
        .await
    }

    pub(super) async fn v5_kms_local_restore(
        &self,
        bundle: &str,
        generation: Option<u64>,
        apply: Option<&KmsRestoreRequest>,
        request_id: Option<&str>,
        plan_id: Option<&str>,
    ) -> Result<Value> {
        validate_restore_input(bundle, generation, apply)?;
        if apply.is_none() && (request_id.is_some() || plan_id.is_some()) {
            return Err(Error::InvalidPath(
                "--request-id and --plan-id require a confirmed local restore".into(),
            ));
        }
        if plan_id.is_some_and(|plan| request_id.is_none() || !digest(plan)) {
            return Err(Error::InvalidPath(
                "Expected the original --request-id and a 64-character lowercase hexadecimal --plan-id".into(),
            ));
        }
        let mut body = json!({"bundle":bundle});
        if let Some(n) = generation {
            body["observedGeneration"] = json!(n.to_string());
        }
        let Some(request) = apply else {
            return preview(self.v5_post("kmsLocalRestores:validate", body).await?);
        };
        let id = local_id(request_id)?;
        // A committed restore leaves a nonempty target. Send the original
        // binding directly so the server can check its receipt before preflight.
        body["planId"] = if let Some(plan) = plan_id {
            json!(plan)
        } else {
            let checked = preview(
                self.v5_post("kmsLocalRestores:validate", body.clone())
                    .await?,
            )?;
            if checked.get("planId").is_none()
                || checked["report"]["backupId"] != request.confirm_backup_id
            {
                return Err(Error::Conflict(
                    "KMS restore is blocked or the confirmed backup does not match the preview"
                        .into(),
                ));
            }
            checked["planId"].clone()
        };
        body["confirmBackupId"] = json!(request.confirm_backup_id);
        body["confirmConflictPolicy"] = json!("restore-into-empty-target");
        self.local_write("kmsLocalRestores", id, body, |value| {
            project(
                value,
                &[
                    "backupId",
                    "snapshotGeneration",
                    "restoredKeyIds",
                    "saltRestored",
                    "resumed",
                ],
            )?;
            let snapshot = field(value, "snapshotGeneration").and_then(generation_number)?;
            if value["backupId"] != request.confirm_backup_id
                || generation.is_some_and(|seen| snapshot < seen)
                || !value["saltRestored"].is_boolean()
                || !value["resumed"].is_boolean()
                || value["restoredKeyIds"]
                    .as_array()
                    .is_none_or(|keys| keys.iter().any(|k| !k.is_string()))
            {
                return Err(bad());
            }
            Ok(())
        })
        .await
    }

    pub async fn v5_kms_local_abort(
        &self,
        request: &KmsRestoreAbortRequest,
        request_id: Option<&str>,
    ) -> Result<Value> {
        request.validate()?;
        let body = json!({"confirmTargetKeyDir":request.confirm_target_key_dir});
        self.local_write(
            "kmsLocalRestores:abort",
            local_id(request_id)?,
            body,
            |value| {
                if value["aborted"] != true
                    || value["targetKeyDir"] != request.confirm_target_key_dir
                {
                    return Err(bad());
                }
                project(value, &["aborted", "targetKeyDir"])
            },
        )
        .await
    }
}
