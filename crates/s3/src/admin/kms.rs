use super::{
    AdminClient, BoundedJsonResponse, KmsKeyResponse, KmsLifecycleResponse, kms_backend_kind,
    kms_lifecycle_state, kms_mutation_error, safe_backend_endpoint, sanitize_kms_lifecycle_error,
    sanitize_kms_mutation_error,
};
use rc_core::admin::{
    KmsBackendCapabilities, KmsBackendKind, KmsBackupCreateRequest, KmsBackupCreateResult,
    KmsBackupResponsibility, KmsBackupStatus, KmsClearCacheResult, KmsConfigComparison,
    KmsKeyImpact, KmsKeyMutationResult, KmsRekeyStartRequest, KmsRekeyStatus,
    KmsRestoreAbortRequest, KmsRestoreAbortResult, KmsRestoreConflictPolicy,
    KmsRestoreDryRunReport, KmsRestoreDryRunRequest, KmsRestoreDryRunResult, KmsRestoreRequest,
    KmsRestoreResult, KmsSanitizedBackendReference, KmsSanitizedConfig, KmsServiceState, KmsStatus,
    KmsTagKeyRequest, KmsUntagKeyRequest, KmsUpdateKeyDescriptionRequest,
};
use rc_core::{Error, Result};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const MAX_KMS_ADMIN_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct KmsRuntimeStatusWireResponse {
    #[serde(default)]
    backend_type: Option<String>,
    #[serde(default)]
    capabilities: Option<KmsBackendCapabilities>,
}

#[derive(Debug, Serialize)]
struct KmsKeyIdBody<'a> {
    key_id: &'a str,
}

#[derive(Debug, Serialize)]
struct KmsUpdateDescriptionBody<'a> {
    key_id: &'a str,
    description: &'a str,
}

#[derive(Debug, Serialize)]
struct KmsTagKeyBody<'a> {
    key_id: &'a str,
    tags: &'a BTreeMap<String, String>,
}

#[derive(Debug, Serialize)]
struct KmsUntagKeyBody<'a> {
    key_id: &'a str,
    tag_keys: &'a [String],
}

#[derive(Debug, Deserialize)]
struct KmsKeyMutationWireResponse {
    success: bool,
    message: String,
    #[serde(default)]
    key_id: Option<String>,
    #[serde(default)]
    key_metadata: Option<KmsKeyResponse>,
}

#[derive(Debug, Deserialize)]
struct KmsClearCacheWireResponse {
    status: String,
}

#[derive(Debug, Deserialize)]
struct KmsBackupStatusWireResponse {
    service_status: String,
    #[serde(default)]
    backend: Option<String>,
    #[serde(default)]
    responsibility: Option<KmsBackupResponsibility>,
    #[serde(default)]
    export_supported: bool,
    #[serde(default)]
    deployment_identity: Option<String>,
    #[serde(default)]
    backup_root: Option<String>,
    #[serde(default)]
    backup_kek_configured: bool,
    #[serde(default)]
    backup_kek_id: Option<String>,
    #[serde(default)]
    backup_kek_version: Option<u32>,
    #[serde(default)]
    target_key_dir: Option<String>,
    #[serde(default)]
    unavailable_reason: Option<String>,
}

#[derive(Debug, Serialize)]
struct KmsBackupCreateBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    backup_id: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
struct KmsBackupCreateWireResponse {
    backup_id: String,
    snapshot_generation: u64,
    deployment_identity: String,
    artifact_count: u64,
    manifest_digest: String,
    backup_kek_id: String,
    backup_kek_version: u32,
    #[serde(default)]
    sanitized_config_included: bool,
}

#[derive(Debug, Serialize)]
struct KmsRestoreDryRunBody<'a> {
    bundle: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    observed_generation: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct KmsRestoreDryRunWireResponse {
    report: KmsRestoreDryRunReport,
    #[serde(default)]
    config_comparison: Option<KmsConfigComparisonWire>,
}

#[derive(Debug, Deserialize)]
struct KmsConfigComparisonWire {
    bundle: KmsSanitizedConfigWire,
    current: KmsSanitizedConfigWire,
    identical: bool,
}

#[derive(Debug, Deserialize)]
struct KmsSanitizedConfigWire {
    format_version: u32,
    backend: String,
    #[serde(default)]
    default_key_id: Option<String>,
    #[serde(default)]
    allow_insecure_dev_defaults: bool,
    timeout_secs: u64,
    retry_attempts: u32,
    enable_cache: bool,
    backend_reference: KmsSanitizedBackendReferenceWire,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum KmsSanitizedBackendReferenceWire {
    Local {
        key_dir: String,
        #[serde(default)]
        file_permissions: Option<u32>,
        #[serde(default)]
        master_key_configured: bool,
    },
    VaultKv2 {
        address: String,
        #[serde(default)]
        namespace: Option<String>,
        kv_mount: String,
        key_path_prefix: String,
        auth_method: String,
        #[serde(default)]
        tls_configured: bool,
    },
    VaultTransit {
        address: String,
        #[serde(default)]
        namespace: Option<String>,
        mount_path: String,
        metadata_kv_mount: String,
        metadata_key_prefix: String,
        auth_method: String,
        #[serde(default)]
        tls_configured: bool,
    },
    Static {
        key_id: String,
    },
    Aws {
        #[serde(default)]
        region: Option<String>,
        #[serde(default)]
        endpoint_url: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Serialize)]
struct KmsRestoreBody<'a> {
    bundle: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    observed_generation: Option<u64>,
    confirm_backup_id: &'a str,
    confirm_conflict_policy: KmsRestoreConflictPolicy,
}

#[derive(Debug, Serialize)]
struct KmsRestoreAbortBody<'a> {
    confirm_target_key_dir: &'a str,
}

#[derive(Debug, Serialize)]
struct KmsRekeyStartBody<'a> {
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    buckets: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    prefix: Option<&'a str>,
}

fn kms_backup_service_state(raw: &str) -> KmsServiceState {
    let trimmed = raw.trim();
    if ["notconfigured", "not-configured", "not_configured"]
        .iter()
        .any(|candidate| trimmed.eq_ignore_ascii_case(candidate))
    {
        KmsServiceState::NotConfigured
    } else if trimmed.eq_ignore_ascii_case("configured") {
        KmsServiceState::Configured
    } else if trimmed.eq_ignore_ascii_case("running") {
        KmsServiceState::Running
    } else if trimmed.eq_ignore_ascii_case("error")
        || trimmed
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("error"))
    {
        KmsServiceState::Error
    } else {
        KmsServiceState::Unknown
    }
}

fn strip_inline_url_secrets(value: &str) -> String {
    value
        .split_whitespace()
        .map(|token| {
            let trimmed = token.trim_matches(|ch: char| {
                matches!(ch, '\'' | '"' | '(' | ')' | '[' | ']' | ',' | ';')
            });
            if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
                && let Some(sanitized) = safe_backend_endpoint(trimmed)
            {
                token.replace(trimmed, &sanitized)
            } else {
                token.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

impl AdminClient {
    pub(super) fn sanitize_kms_text(&self, text: &mut String) {
        self.redact_admin_credentials(text);
        if text.contains("http://") || text.contains("https://") {
            *text = strip_inline_url_secrets(text);
        }
    }

    pub(super) fn sanitize_kms_impact(&self, impact: &mut KmsKeyImpact) {
        self.sanitize_kms_text(&mut impact.key_id);
        for reference in &mut impact.references {
            self.sanitize_kms_text(&mut reference.id);
            self.sanitize_kms_text(&mut reference.detail);
        }
    }

    fn sanitize_config_wire(&self, wire: KmsSanitizedConfigWire) -> KmsSanitizedConfig {
        let mut default_key_id = wire.default_key_id;
        if let Some(key_id) = &mut default_key_id {
            self.sanitize_kms_text(key_id);
        }
        let backend_reference = match wire.backend_reference {
            KmsSanitizedBackendReferenceWire::Local {
                mut key_dir,
                file_permissions,
                master_key_configured,
            } => {
                self.sanitize_kms_text(&mut key_dir);
                KmsSanitizedBackendReference::Local {
                    key_dir,
                    file_permissions,
                    master_key_configured,
                }
            }
            KmsSanitizedBackendReferenceWire::VaultKv2 {
                address,
                mut namespace,
                mut kv_mount,
                mut key_path_prefix,
                mut auth_method,
                tls_configured,
            } => {
                if let Some(ns) = &mut namespace {
                    self.sanitize_kms_text(ns);
                }
                self.sanitize_kms_text(&mut kv_mount);
                self.sanitize_kms_text(&mut key_path_prefix);
                self.sanitize_kms_text(&mut auth_method);
                KmsSanitizedBackendReference::VaultKv2 {
                    address: safe_backend_endpoint(&address),
                    namespace,
                    kv_mount,
                    key_path_prefix,
                    auth_method,
                    tls_configured,
                }
            }
            KmsSanitizedBackendReferenceWire::VaultTransit {
                address,
                mut namespace,
                mut mount_path,
                mut metadata_kv_mount,
                mut metadata_key_prefix,
                mut auth_method,
                tls_configured,
            } => {
                if let Some(ns) = &mut namespace {
                    self.sanitize_kms_text(ns);
                }
                self.sanitize_kms_text(&mut mount_path);
                self.sanitize_kms_text(&mut metadata_kv_mount);
                self.sanitize_kms_text(&mut metadata_key_prefix);
                self.sanitize_kms_text(&mut auth_method);
                KmsSanitizedBackendReference::VaultTransit {
                    address: safe_backend_endpoint(&address),
                    namespace,
                    mount_path,
                    metadata_kv_mount,
                    metadata_key_prefix,
                    auth_method,
                    tls_configured,
                }
            }
            KmsSanitizedBackendReferenceWire::Static { mut key_id } => {
                self.sanitize_kms_text(&mut key_id);
                KmsSanitizedBackendReference::Static { key_id }
            }
            KmsSanitizedBackendReferenceWire::Aws {
                mut region,
                endpoint_url,
            } => {
                if let Some(region_value) = &mut region {
                    self.sanitize_kms_text(region_value);
                }
                KmsSanitizedBackendReference::Aws {
                    region,
                    endpoint_url: endpoint_url.as_deref().and_then(safe_backend_endpoint),
                }
            }
            KmsSanitizedBackendReferenceWire::Unknown => KmsSanitizedBackendReference::Unknown,
        };
        KmsSanitizedConfig {
            format_version: wire.format_version,
            backend: kms_backend_kind(&wire.backend),
            default_key_id,
            allow_insecure_dev_defaults: wire.allow_insecure_dev_defaults,
            timeout_secs: wire.timeout_secs,
            retry_attempts: wire.retry_attempts,
            enable_cache: wire.enable_cache,
            backend_reference,
        }
    }

    fn map_kms_cluster_error(&self, status: StatusCode, _body: &str) -> Error {
        match status {
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => {
                Error::Auth("KMS administration permission was denied".to_string())
            }
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => Error::UnsupportedFeature(
                "The RustFS KMS administration route is unavailable".to_string(),
            ),
            StatusCode::NOT_IMPLEMENTED => Error::UnsupportedFeature(
                "KMS operation is not supported by the configured backend".to_string(),
            ),
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => Error::Conflict(
                "KMS operation conflicts with current server state or prerequisites".to_string(),
            ),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                Error::General("KMS administration request was rejected".to_string())
            }
            _ => Error::Network("KMS service is unavailable".to_string()),
        }
    }

    fn map_kms_rekey_lookup_error(&self, status: StatusCode, body: &str) -> Error {
        if status == StatusCode::NOT_FOUND {
            if body.to_ascii_lowercase().contains("no rekey sweep") {
                return Error::NotFound("No KMS rekey sweep has run".to_string());
            }
            return Error::UnsupportedFeature(
                "The RustFS KMS rekey route is unavailable".to_string(),
            );
        }
        self.map_kms_cluster_error(status, body)
    }

    async fn request_kms_cluster_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: Option<&[(&str, &str)]>,
        body: Option<&[u8]>,
        error_mapper: fn(&AdminClient, StatusCode, &str) -> Error,
    ) -> Result<T> {
        let bytes = self
            .request_bounded_bytes(
                method,
                path,
                query,
                body,
                BoundedJsonResponse {
                    max_bytes: MAX_KMS_ADMIN_RESPONSE_BYTES,
                    name: "KMS administration response",
                    error_mapper,
                },
            )
            .await?;
        serde_json::from_slice(&bytes).map_err(Error::Json)
    }

    async fn post_kms_key_mutation<B: Serialize>(
        &self,
        operation: &str,
        path: &str,
        fallback_key_id: &str,
        payload: &B,
    ) -> Result<KmsKeyMutationResult> {
        let body = serde_json::to_vec(payload).map_err(Error::Json)?;
        let response: KmsKeyMutationWireResponse = self
            .request(Method::POST, path, None, Some(&body))
            .await
            .map_err(|error| sanitize_kms_mutation_error(operation, error))?;
        if !response.success {
            return Err(kms_mutation_error(operation, &response.message));
        }
        let key = response.key_metadata.map(Into::into);
        let key_id = response
            .key_id
            .filter(|id| !id.trim().is_empty())
            .or_else(|| {
                key.as_ref()
                    .map(|item: &rc_core::admin::KmsKey| item.key_id.clone())
            })
            .unwrap_or_else(|| fallback_key_id.to_string());
        Ok(KmsKeyMutationResult { key_id, key })
    }

    pub(super) async fn kms_status_with_capabilities(&self) -> Result<KmsStatus> {
        let mut status = self.kms_service_status_only().await?;
        if status.state == KmsServiceState::Running {
            match self
                .request_kms_cluster_json::<KmsRuntimeStatusWireResponse>(
                    Method::GET,
                    "/kms/status",
                    None,
                    None,
                    Self::map_kms_cluster_error,
                )
                .await
            {
                Ok(runtime) => {
                    status.capabilities = runtime.capabilities;
                    if matches!(status.backend, None | Some(KmsBackendKind::Unknown))
                        && let Some(backend_type) = runtime.backend_type.as_deref()
                    {
                        status.backend = Some(kms_backend_kind(backend_type));
                    }
                }
                // Older servers may not expose GET /kms/status yet; keep capabilities additive.
                Err(Error::NotFound(_) | Error::UnsupportedFeature(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(status)
    }

    pub(super) async fn kms_rotate_key_impl(&self, key_id: &str) -> Result<KmsKeyMutationResult> {
        let key_id = validate_key_id_arg(key_id)?;
        self.post_kms_key_mutation(
            "rotation",
            "/kms/keys/rotate",
            key_id,
            &KmsKeyIdBody { key_id },
        )
        .await
    }

    pub(super) async fn kms_enable_key_impl(&self, key_id: &str) -> Result<KmsKeyMutationResult> {
        let key_id = validate_key_id_arg(key_id)?;
        self.post_kms_key_mutation(
            "enable",
            "/kms/keys/enable",
            key_id,
            &KmsKeyIdBody { key_id },
        )
        .await
    }

    pub(super) async fn kms_disable_key_impl(&self, key_id: &str) -> Result<KmsKeyMutationResult> {
        let key_id = validate_key_id_arg(key_id)?;
        self.post_kms_key_mutation(
            "disable",
            "/kms/keys/disable",
            key_id,
            &KmsKeyIdBody { key_id },
        )
        .await
    }

    pub(super) async fn kms_update_key_description_impl(
        &self,
        request: &KmsUpdateKeyDescriptionRequest,
    ) -> Result<KmsKeyMutationResult> {
        request.validate()?;
        let key_id = request.key_id.trim();
        self.post_kms_key_mutation(
            "description update",
            "/kms/keys/update-description",
            key_id,
            &KmsUpdateDescriptionBody {
                key_id,
                description: &request.description,
            },
        )
        .await
    }

    pub(super) async fn kms_tag_key_impl(
        &self,
        request: &KmsTagKeyRequest,
    ) -> Result<KmsKeyMutationResult> {
        request.validate()?;
        let key_id = request.key_id.trim();
        self.post_kms_key_mutation(
            "tag update",
            "/kms/keys/tag",
            key_id,
            &KmsTagKeyBody {
                key_id,
                tags: &request.tags,
            },
        )
        .await
    }

    pub(super) async fn kms_untag_key_impl(
        &self,
        request: &KmsUntagKeyRequest,
    ) -> Result<KmsKeyMutationResult> {
        request.validate()?;
        let key_id = request.key_id.trim();
        self.post_kms_key_mutation(
            "tag removal",
            "/kms/keys/untag",
            key_id,
            &KmsUntagKeyBody {
                key_id,
                tag_keys: &request.tag_keys,
            },
        )
        .await
    }

    pub(super) async fn kms_reload_impl(&self) -> Result<KmsServiceState> {
        let response: KmsLifecycleResponse = self
            .request_sensitive(Method::POST, "/kms/reload", None)
            .await
            .map_err(|error| sanitize_kms_lifecycle_error("reload", error))?;
        kms_lifecycle_state("reload", response)
    }

    pub(super) async fn kms_clear_cache_impl(&self) -> Result<KmsClearCacheResult> {
        let response: KmsClearCacheWireResponse = self
            .request_kms_cluster_json(
                Method::POST,
                "/kms/clear-cache",
                None,
                None,
                Self::map_kms_cluster_error,
            )
            .await?;
        if !response.status.trim().eq_ignore_ascii_case("success") {
            return Err(Error::General(
                "KMS cache clear request was rejected".to_string(),
            ));
        }
        Ok(KmsClearCacheResult {
            status: "success".to_string(),
        })
    }

    pub(super) async fn kms_backup_status_impl(&self) -> Result<KmsBackupStatus> {
        let mut wire: KmsBackupStatusWireResponse = self
            .request_kms_cluster_json(
                Method::GET,
                "/kms/backup",
                None,
                None,
                Self::map_kms_cluster_error,
            )
            .await?;
        if let Some(reason) = &mut wire.unavailable_reason {
            self.sanitize_kms_text(reason);
        }
        if let Some(root) = &mut wire.backup_root {
            self.sanitize_kms_text(root);
        }
        if let Some(target_dir) = &mut wire.target_key_dir {
            self.sanitize_kms_text(target_dir);
        }
        Ok(KmsBackupStatus {
            service_state: kms_backup_service_state(&wire.service_status),
            backend: wire.backend.as_deref().map(kms_backend_kind),
            responsibility: wire.responsibility,
            export_supported: wire.export_supported,
            deployment_identity: wire.deployment_identity,
            backup_root: wire.backup_root,
            backup_kek_configured: wire.backup_kek_configured,
            backup_kek_id: wire.backup_kek_id,
            backup_kek_version: wire.backup_kek_version,
            target_key_dir: wire.target_key_dir,
            unavailable_reason: wire.unavailable_reason,
        })
    }

    pub(super) async fn kms_backup_create_impl(
        &self,
        request: &KmsBackupCreateRequest,
    ) -> Result<KmsBackupCreateResult> {
        request.validate()?;
        let body = if request.backup_id.is_some() {
            Some(
                serde_json::to_vec(&KmsBackupCreateBody {
                    backup_id: request.backup_id.as_deref(),
                })
                .map_err(Error::Json)?,
            )
        } else {
            None
        };
        let wire: KmsBackupCreateWireResponse = self
            .request_kms_cluster_json(
                Method::POST,
                "/kms/backup",
                None,
                body.as_deref(),
                Self::map_kms_cluster_error,
            )
            .await?;
        Ok(KmsBackupCreateResult {
            backup_id: wire.backup_id,
            snapshot_generation: wire.snapshot_generation,
            deployment_identity: wire.deployment_identity,
            artifact_count: wire.artifact_count,
            manifest_digest: wire.manifest_digest,
            backup_kek_id: wire.backup_kek_id,
            backup_kek_version: wire.backup_kek_version,
            sanitized_config_included: wire.sanitized_config_included,
        })
    }

    pub(super) async fn kms_restore_dry_run_impl(
        &self,
        request: &KmsRestoreDryRunRequest,
    ) -> Result<KmsRestoreDryRunResult> {
        request.validate()?;
        let body = serde_json::to_vec(&KmsRestoreDryRunBody {
            bundle: &request.bundle,
            observed_generation: request.observed_generation,
        })
        .map_err(Error::Json)?;
        let mut wire: KmsRestoreDryRunWireResponse = self
            .request_kms_cluster_json(
                Method::POST,
                "/kms/restore/dry-run",
                None,
                Some(&body),
                Self::map_kms_cluster_error,
            )
            .await?;
        for blocker in &mut wire.report.blockers {
            self.sanitize_kms_text(&mut blocker.detail);
        }
        for conflict in &mut wire.report.conflicts {
            self.sanitize_kms_text(&mut conflict.key_id);
            self.sanitize_kms_text(&mut conflict.detail);
        }
        for mismatch in &mut wire.report.external_mismatches {
            self.sanitize_kms_text(&mut mismatch.dependency);
            self.sanitize_kms_text(&mut mismatch.expected);
            self.sanitize_kms_text(&mut mismatch.observed);
        }
        let config_comparison = wire
            .config_comparison
            .map(|comparison| KmsConfigComparison {
                bundle: self.sanitize_config_wire(comparison.bundle),
                current: self.sanitize_config_wire(comparison.current),
                identical: comparison.identical,
            });
        Ok(KmsRestoreDryRunResult {
            report: wire.report,
            config_comparison,
        })
    }

    pub(super) async fn kms_restore_impl(
        &self,
        request: &KmsRestoreRequest,
    ) -> Result<KmsRestoreResult> {
        request.validate()?;
        let body = serde_json::to_vec(&KmsRestoreBody {
            bundle: &request.bundle,
            observed_generation: request.observed_generation,
            confirm_backup_id: request.confirm_backup_id.trim(),
            confirm_conflict_policy: request.confirm_conflict_policy,
        })
        .map_err(Error::Json)?;
        self.request_kms_cluster_json(
            Method::POST,
            "/kms/restore",
            None,
            Some(&body),
            Self::map_kms_cluster_error,
        )
        .await
    }

    pub(super) async fn kms_restore_abort_impl(
        &self,
        request: &KmsRestoreAbortRequest,
    ) -> Result<KmsRestoreAbortResult> {
        request.validate()?;
        let body = serde_json::to_vec(&KmsRestoreAbortBody {
            confirm_target_key_dir: request.confirm_target_key_dir.trim(),
        })
        .map_err(Error::Json)?;
        let mut result: KmsRestoreAbortResult = self
            .request_kms_cluster_json(
                Method::POST,
                "/kms/restore/abort",
                None,
                Some(&body),
                Self::map_kms_cluster_error,
            )
            .await?;
        self.sanitize_kms_text(&mut result.target_key_dir);
        Ok(result)
    }

    pub(super) async fn kms_rekey_start_impl(
        &self,
        request: &KmsRekeyStartRequest,
    ) -> Result<KmsRekeyStatus> {
        request.validate()?;
        let trimmed_buckets = request
            .buckets
            .iter()
            .map(|bucket| bucket.trim().to_string())
            .collect::<Vec<_>>();
        let body = if trimmed_buckets.is_empty() && request.prefix.is_none() {
            None
        } else {
            Some(
                serde_json::to_vec(&KmsRekeyStartBody {
                    buckets: &trimmed_buckets,
                    prefix: request.prefix.as_deref(),
                })
                .map_err(Error::Json)?,
            )
        };
        self.request_kms_cluster_json(
            Method::POST,
            "/kms/keys/rekey",
            None,
            body.as_deref(),
            Self::map_kms_cluster_error,
        )
        .await
    }

    pub(super) async fn kms_rekey_status_impl(&self) -> Result<KmsRekeyStatus> {
        self.request_kms_cluster_json(
            Method::GET,
            "/kms/keys/rekey/status",
            None,
            None,
            Self::map_kms_rekey_lookup_error,
        )
        .await
    }

    pub(super) async fn kms_rekey_cancel_impl(&self) -> Result<KmsRekeyStatus> {
        self.request_kms_cluster_json(
            Method::POST,
            "/kms/keys/rekey/cancel",
            None,
            None,
            Self::map_kms_rekey_lookup_error,
        )
        .await
    }
}

fn validate_key_id_arg(key_id: &str) -> Result<&str> {
    let trimmed = key_id.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidPath("KMS key id cannot be empty".to_string()));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::InvalidPath(
            "KMS key id cannot contain control characters".to_string(),
        ));
    }
    Ok(trimmed)
}
