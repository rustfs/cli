//! Typed contracts for RustFS KMS administration.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use zeroize::Zeroize;

use crate::error::Result;

/// Runtime state of the RustFS KMS service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsServiceState {
    NotConfigured,
    Configured,
    Running,
    Error,
    Unknown,
}

/// Configured KMS backend family.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsBackendKind {
    Local,
    VaultKv2,
    VaultTransit,
    Static,
    Aws,
    #[serde(other)]
    Unknown,
}

/// Operations supported by the active KMS backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsBackendCapabilities {
    pub encrypt: bool,
    pub decrypt: bool,
    pub generate_data_key: bool,
    pub rotate: bool,
    pub enable_disable: bool,
    pub schedule_deletion: bool,
    pub versioning: bool,
    pub physical_delete: bool,
    pub update_key_metadata: bool,
    pub rewrap: bool,
    #[serde(default)]
    pub production_supported: bool,
}

/// Non-secret KMS cache configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsCacheSummary {
    pub enabled: bool,
    pub max_keys: Option<u64>,
    pub ttl_seconds: Option<u64>,
    pub metrics_enabled: Option<bool>,
}

/// Non-secret KMS configuration summary returned by RustFS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsConfigSummary {
    pub backend: KmsBackendKind,
    pub default_key_id: Option<String>,
    pub timeout_seconds: Option<u64>,
    pub retry_attempts: Option<u32>,
    pub cache: KmsCacheSummary,
    pub endpoint: Option<String>,
    pub auth_method: Option<String>,
    pub credentials_configured: Option<bool>,
    pub tls_verification_disabled: Option<bool>,
}

/// KMS health and configuration state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsStatus {
    pub state: KmsServiceState,
    pub backend: Option<KmsBackendKind>,
    pub healthy: Option<bool>,
    pub error_message: Option<String>,
    pub config: Option<KmsConfigSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<KmsBackendCapabilities>,
}

/// KMS key state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsKeyState {
    Enabled,
    Active,
    Disabled,
    PendingDeletion,
    PendingImport,
    Unavailable,
    Deleted,
    Unknown,
}

/// KMS key usage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsKeyUsage {
    EncryptDecrypt,
    SignVerify,
    Unknown,
}

/// A normalized KMS key returned by list or describe operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsKey {
    pub key_id: String,
    pub state: KmsKeyState,
    pub usage: KmsKeyUsage,
    pub description: Option<String>,
    pub algorithm: Option<String>,
    pub version: Option<u32>,
    pub created_at: Option<String>,
    pub deletion_date: Option<String>,
    pub rotated_at: Option<String>,
    pub origin: Option<String>,
    pub manager: Option<String>,
    pub tags: BTreeMap<String, String>,
}

/// One page of KMS keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsKeyPage {
    pub keys: Vec<KmsKey>,
    pub truncated: bool,
    pub next_marker: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreadable_key_ids: Vec<String>,
}

/// Configuration or storage scope checked by a KMS key impact report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsReferenceScope {
    BucketDefaultEncryption,
    ServiceDefaultKey,
    ObjectEnvelopes,
    InProgressMultipartUploads,
    #[serde(other)]
    Unknown,
}

/// Category of a KMS key reference entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsKeyReferenceKind {
    BucketDefaultEncryption,
    ServiceDefaultKey,
    UnreadableSource,
    UnreadableResource,
    #[serde(other)]
    Unknown,
}

/// Exhaustiveness of a KMS key impact report over its scanned sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsReferenceCompleteness {
    Exact,
    ObservedOnly,
    Unavailable,
    #[serde(other)]
    Unknown,
}

/// One configuration reference or unreadable source pointing at a KMS key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsKeyReference {
    pub kind: KmsKeyReferenceKind,
    pub id: String,
    pub detail: String,
}

/// Scanned and unscanned scopes for a KMS key impact report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsReferenceCoverage {
    pub scanned: Vec<KmsReferenceScope>,
    pub not_scanned: Vec<KmsReferenceScope>,
}

/// Configuration reference impact report for a KMS key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsKeyImpact {
    pub key_id: String,
    pub completeness: KmsReferenceCompleteness,
    pub coverage: KmsReferenceCoverage,
    pub references: Vec<KmsKeyReference>,
}

/// Result returned when describing a KMS key, optionally including impact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsDescribeKeyResult {
    pub key: KmsKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<KmsKeyImpact>,
}

/// Metadata used to create a KMS key without exposing key material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsCreateKeyRequest {
    pub name: Option<String>,
    pub description: Option<String>,
    pub tags: BTreeMap<String, String>,
}

/// Result returned after creating a KMS key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsCreateKeyResult {
    pub key_id: String,
    pub key: Option<KmsKey>,
}

/// Request to schedule or immediately delete a KMS key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsDeleteKeyRequest {
    pub key_id: String,
    pub pending_window_in_days: Option<u32>,
    pub force_immediate: bool,
    pub confirm_key_id: Option<String>,
}

impl KmsDeleteKeyRequest {
    /// Validate deletion request invariants before network transmission.
    pub fn validate(&self) -> Result<()> {
        let key_id = validate_required_identifier("KMS key id", &self.key_id)?;
        if self.force_immediate {
            if self.pending_window_in_days.is_some() {
                return Err(crate::Error::InvalidPath(
                    "Immediate KMS deletion cannot include a pending window".to_string(),
                ));
            }
            if self.confirm_key_id.as_deref() != Some(key_id) {
                return Err(crate::Error::InvalidPath(
                    "Immediate KMS key deletion requires confirm_key_id matching the target key id"
                        .to_string(),
                ));
            }
        } else {
            if self.confirm_key_id.is_some() {
                return Err(crate::Error::InvalidPath(
                    "Scheduled KMS key deletion cannot include confirm_key_id".to_string(),
                ));
            }
            if self
                .pending_window_in_days
                .is_some_and(|days| !(7..=30).contains(&days))
            {
                return Err(crate::Error::InvalidPath(
                    "KMS deletion pending window must be between 7 and 30 days".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Result returned after requesting KMS key deletion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsDeleteKeyResult {
    pub key_id: String,
    pub deletion_date: Option<String>,
    pub immediate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<KmsKeyImpact>,
}

/// Result returned after cancelling scheduled KMS key deletion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsCancelKeyDeletionResult {
    pub key_id: String,
    pub key: Option<KmsKey>,
}

/// Result returned after mutating a KMS key's lifecycle state or metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsKeyMutationResult {
    pub key_id: String,
    pub key: Option<KmsKey>,
}

/// Request to update or clear a KMS key's description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsUpdateKeyDescriptionRequest {
    pub key_id: String,
    pub description: String,
}

impl KmsUpdateKeyDescriptionRequest {
    pub fn validate(&self) -> Result<()> {
        validate_required_identifier("KMS key id", &self.key_id)?;
        validate_no_control_chars("KMS key description", &self.description)
    }
}

/// Request to add or overwrite tags on a KMS key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsTagKeyRequest {
    pub key_id: String,
    pub tags: BTreeMap<String, String>,
}

impl KmsTagKeyRequest {
    pub fn validate(&self) -> Result<()> {
        validate_required_identifier("KMS key id", &self.key_id)?;
        if self.tags.is_empty() {
            return Err(crate::Error::InvalidPath(
                "At least one KMS key tag is required".to_string(),
            ));
        }
        for (key, value) in &self.tags {
            let trimmed = validate_required_identifier("KMS tag key", key)?;
            if trimmed == "name" {
                return Err(crate::Error::InvalidPath(
                    "The KMS tag key 'name' identifies the key and cannot be updated".to_string(),
                ));
            }
            validate_no_control_chars("KMS tag value", value)?;
        }
        Ok(())
    }
}

/// Request to remove tag keys from a KMS key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsUntagKeyRequest {
    pub key_id: String,
    pub tag_keys: Vec<String>,
}

impl KmsUntagKeyRequest {
    pub fn validate(&self) -> Result<()> {
        validate_required_identifier("KMS key id", &self.key_id)?;
        if self.tag_keys.is_empty() {
            return Err(crate::Error::InvalidPath(
                "At least one KMS tag key is required".to_string(),
            ));
        }
        for key in &self.tag_keys {
            let trimmed = validate_required_identifier("KMS tag key", key)?;
            if trimmed == "name" {
                return Err(crate::Error::InvalidPath(
                    "The KMS tag key 'name' identifies the key and cannot be removed".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Result returned after clearing the KMS metadata cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsClearCacheResult {
    pub status: String,
}

/// Maximum length of a KMS backup bundle name accepted by the server.
pub const MAX_KMS_BUNDLE_NAME_LEN: usize = 128;

/// Validate a single-segment KMS backup bundle identifier.
pub fn validate_kms_bundle_name(name: &str) -> Result<&str> {
    if name.is_empty() {
        return Err(crate::Error::InvalidPath(
            "KMS backup bundle name cannot be empty".to_string(),
        ));
    }
    if name.len() > MAX_KMS_BUNDLE_NAME_LEN {
        return Err(crate::Error::InvalidPath(format!(
            "KMS backup bundle name cannot exceed {MAX_KMS_BUNDLE_NAME_LEN} characters"
        )));
    }
    if name == "." || name == ".." || name.starts_with('.') {
        return Err(crate::Error::InvalidPath(
            "KMS backup bundle name cannot start with a dot or use path traversal".to_string(),
        ));
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
    {
        return Err(crate::Error::InvalidPath(
            "KMS backup bundle name may only contain [A-Za-z0-9._-]".to_string(),
        ));
    }
    Ok(name)
}

/// What a KMS backup bundle owns for the configured backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsBackupResponsibility {
    FullMaterial,
    ReferenceOnly,
    MetadataPlusExternalRoot,
    #[serde(other)]
    Unknown,
}

/// Non-secret readiness and status summary of the KMS backup subsystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsBackupStatus {
    pub service_state: KmsServiceState,
    pub backend: Option<KmsBackendKind>,
    pub responsibility: Option<KmsBackupResponsibility>,
    pub export_supported: bool,
    pub deployment_identity: Option<String>,
    pub backup_root: Option<String>,
    pub backup_kek_configured: bool,
    pub backup_kek_id: Option<String>,
    pub backup_kek_version: Option<u32>,
    pub target_key_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

/// Request to export a KMS backup bundle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KmsBackupCreateRequest {
    pub backup_id: Option<String>,
}

impl KmsBackupCreateRequest {
    pub fn validate(&self) -> Result<()> {
        if let Some(backup_id) = self.backup_id.as_deref() {
            validate_kms_bundle_name(backup_id)?;
        }
        Ok(())
    }
}

/// Metadata returned after creating a KMS backup bundle (never contains KEK material).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsBackupCreateResult {
    pub backup_id: String,
    pub snapshot_generation: u64,
    pub deployment_identity: String,
    pub artifact_count: u64,
    pub manifest_digest: String,
    pub backup_kek_id: String,
    pub backup_kek_version: u32,
    pub sanitized_config_included: bool,
}

/// Explicit conflict resolution policy for destructive KMS restore operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsRestoreConflictPolicy {
    Fail,
    RestoreIntoEmptyTarget,
}

/// Machine-readable blocker preventing a KMS restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsRestoreBlockerCode {
    BundleCorrupted,
    BundleTruncated,
    UnknownFormatVersion,
    WrongBackupKek,
    MissingArtifact,
    IncompleteBundle,
    UnsupportedBackend,
    DeploymentMismatch,
    ExternalDependencyUnavailable,
    #[serde(other)]
    Unknown,
}

/// One restore preflight blocker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsRestoreBlocker {
    pub code: KmsRestoreBlockerCode,
    pub detail: String,
}

/// Kind of conflict between a backup bundle and existing target state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsRestoreConflictKind {
    KeyAlreadyExists,
    VersionRegression,
    GenerationRegression,
    StateRegression,
    #[serde(other)]
    Unknown,
}

/// One conflict detected during restore preflight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsRestoreConflict {
    pub key_id: String,
    pub kind: KmsRestoreConflictKind,
    pub detail: String,
}

/// External dependency mismatch detected during restore preflight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsExternalDependencyMismatch {
    pub dependency: String,
    pub expected: String,
    pub observed: String,
}

/// Zero-write restore preflight report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsRestoreDryRunReport {
    pub backup_id: String,
    pub target_deployment_identity: String,
    pub blockers: Vec<KmsRestoreBlocker>,
    pub conflicts: Vec<KmsRestoreConflict>,
    pub external_mismatches: Vec<KmsExternalDependencyMismatch>,
}

impl KmsRestoreDryRunReport {
    pub fn restore_permitted(&self) -> bool {
        self.blockers.is_empty() && self.conflicts.is_empty() && self.external_mismatches.is_empty()
    }
}

/// Non-secret backend coordinates recorded in a KMS backup bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum KmsSanitizedBackendReference {
    Local {
        key_dir: String,
        file_permissions: Option<u32>,
        master_key_configured: bool,
    },
    VaultKv2 {
        address: Option<String>,
        namespace: Option<String>,
        kv_mount: String,
        key_path_prefix: String,
        auth_method: String,
        tls_configured: bool,
    },
    VaultTransit {
        address: Option<String>,
        namespace: Option<String>,
        mount_path: String,
        metadata_kv_mount: String,
        metadata_key_prefix: String,
        auth_method: String,
        tls_configured: bool,
    },
    Static {
        key_id: String,
    },
    Aws {
        region: Option<String>,
        endpoint_url: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// Allowlisted non-secret KMS configuration summary stored inside a backup bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsSanitizedConfig {
    pub format_version: u32,
    pub backend: KmsBackendKind,
    pub default_key_id: Option<String>,
    pub allow_insecure_dev_defaults: bool,
    pub timeout_secs: u64,
    pub retry_attempts: u32,
    pub enable_cache: bool,
    pub backend_reference: KmsSanitizedBackendReference,
}

/// Comparison between a backup bundle's sanitized config and the running node's config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsConfigComparison {
    pub bundle: KmsSanitizedConfig,
    pub current: KmsSanitizedConfig,
    pub identical: bool,
}

/// Request for a zero-write KMS restore preflight (`POST /kms/restore/dry-run`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsRestoreDryRunRequest {
    pub bundle: String,
    pub observed_generation: Option<u64>,
}

impl KmsRestoreDryRunRequest {
    pub fn validate(&self) -> Result<()> {
        validate_kms_bundle_name(&self.bundle).map(|_| ())
    }
}

/// Result returned by a KMS restore dry-run preflight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsRestoreDryRunResult {
    pub report: KmsRestoreDryRunReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_comparison: Option<KmsConfigComparison>,
}

/// Destructive KMS restore request (`POST /kms/restore`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsRestoreRequest {
    pub bundle: String,
    pub observed_generation: Option<u64>,
    pub confirm_backup_id: String,
    pub confirm_conflict_policy: KmsRestoreConflictPolicy,
}

impl KmsRestoreRequest {
    pub fn validate(&self) -> Result<()> {
        validate_kms_bundle_name(&self.bundle)?;
        validate_required_identifier("Confirmed backup id", &self.confirm_backup_id)?;
        if self.confirm_conflict_policy == KmsRestoreConflictPolicy::Fail {
            return Err(crate::Error::InvalidPath(
                "Destructive KMS restore requires a writing conflict policy such as restore-into-empty-target"
                    .to_string(),
            ));
        }
        Ok(())
    }
}

/// Result returned after completing a KMS restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsRestoreResult {
    pub backup_id: String,
    pub snapshot_generation: u64,
    pub restored_key_ids: Vec<String>,
    pub salt_restored: bool,
    pub resumed: bool,
}

/// Request to abort an interrupted KMS restore (`POST /kms/restore/abort`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KmsRestoreAbortRequest {
    pub confirm_target_key_dir: String,
}

impl KmsRestoreAbortRequest {
    pub fn validate(&self) -> Result<()> {
        validate_required_identifier(
            "Confirmed target key directory",
            &self.confirm_target_key_dir,
        )
        .map(|_| ())
    }
}

/// Result returned after aborting an interrupted KMS restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsRestoreAbortResult {
    pub target_key_dir: String,
    pub aborted: bool,
}

/// State of a bulk DEK rekey job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KmsRekeyJobState {
    Running,
    Completed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

/// Request to start a bulk DEK rekey sweep (`POST /kms/keys/rekey`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KmsRekeyStartRequest {
    pub buckets: Vec<String>,
    pub prefix: Option<String>,
}

impl KmsRekeyStartRequest {
    pub fn validate(&self) -> Result<()> {
        for bucket in &self.buckets {
            let trimmed = validate_required_identifier("KMS rekey bucket", bucket)?;
            if trimmed.contains('/') {
                return Err(crate::Error::InvalidPath(
                    "KMS rekey bucket cannot contain '/'".to_string(),
                ));
            }
        }
        if let Some(prefix) = self.prefix.as_deref() {
            validate_no_control_chars("KMS rekey prefix", prefix)?;
        }
        Ok(())
    }
}

/// Progress snapshot of a bulk DEK rekey sweep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KmsRekeyStatus {
    pub job_id: String,
    pub state: KmsRekeyJobState,
    pub buckets: Vec<String>,
    pub current_bucket: Option<String>,
    pub scanned: u64,
    pub rewrapped: u64,
    pub already_current: u64,
    pub not_applicable: u64,
    pub failed: u64,
}

/// Strict Local backend configuration accepted by RustFS beta.10.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KmsLocalConfigureRequest {
    pub key_dir: PathBuf,
    pub master_key: Option<String>,
    pub file_permissions: Option<u32>,
    pub default_key_id: Option<String>,
    pub timeout_seconds: Option<u64>,
    pub retry_attempts: Option<u32>,
    pub enable_cache: Option<bool>,
    pub max_cached_keys: Option<usize>,
    pub cache_ttl_seconds: Option<u64>,
    pub allow_insecure_dev_defaults: Option<bool>,
}

/// Vault authentication configuration. This type intentionally has no Debug implementation.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum KmsVaultAuthMethod {
    Token { token: String },
    AppRole { role_id: String, secret_id: String },
}

/// Strict Vault KV2 backend configuration accepted by RustFS beta.10.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KmsVaultKv2ConfigureRequest {
    pub address: String,
    pub auth_method: KmsVaultAuthMethod,
    pub namespace: Option<String>,
    pub mount_path: Option<String>,
    pub kv_mount: Option<String>,
    pub key_path_prefix: Option<String>,
    pub skip_tls_verify: Option<bool>,
    pub default_key_id: Option<String>,
    pub timeout_seconds: Option<u64>,
    pub retry_attempts: Option<u32>,
    pub enable_cache: Option<bool>,
    pub max_cached_keys: Option<usize>,
    pub cache_ttl_seconds: Option<u64>,
    pub allow_insecure_dev_defaults: Option<bool>,
}

/// Strict Vault Transit backend configuration accepted by RustFS beta.10.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KmsVaultTransitConfigureRequest {
    pub address: String,
    pub auth_method: KmsVaultAuthMethod,
    pub namespace: Option<String>,
    pub mount_path: Option<String>,
    pub skip_tls_verify: Option<bool>,
    pub default_key_id: Option<String>,
    pub timeout_seconds: Option<u64>,
    pub retry_attempts: Option<u32>,
    pub enable_cache: Option<bool>,
    pub max_cached_keys: Option<usize>,
    pub cache_ttl_seconds: Option<u64>,
    pub allow_insecure_dev_defaults: Option<bool>,
}

/// Sensitive KMS configuration request. It intentionally cannot be formatted with Debug.
#[derive(Serialize, Deserialize)]
#[serde(tag = "backend_type")]
pub enum KmsConfigureRequest {
    Local(KmsLocalConfigureRequest),
    #[serde(rename = "VaultKV2")]
    VaultKv2(KmsVaultKv2ConfigureRequest),
    VaultTransit(KmsVaultTransitConfigureRequest),
}

impl KmsConfigureRequest {
    /// Validate server request shape and security invariants without exposing values.
    pub fn validate(&self, allow_existing_credentials: bool) -> Result<()> {
        match self {
            Self::Local(request) => validate_local_configuration(request),
            Self::VaultKv2(request) => {
                validate_vault_kv2_configuration(request, allow_existing_credentials)
            }
            Self::VaultTransit(request) => {
                validate_vault_transit_configuration(request, allow_existing_credentials)
            }
        }
    }

    fn zeroize_sensitive(&mut self) {
        match self {
            Self::Local(request) => request.master_key.zeroize(),
            Self::VaultKv2(request) => request.auth_method.zeroize_sensitive(),
            Self::VaultTransit(request) => request.auth_method.zeroize_sensitive(),
        }
    }
}

impl Drop for KmsConfigureRequest {
    fn drop(&mut self) {
        self.zeroize_sensitive();
    }
}

impl KmsVaultAuthMethod {
    fn zeroize_sensitive(&mut self) {
        match self {
            Self::Token { token } => token.zeroize(),
            Self::AppRole { role_id, secret_id } => {
                role_id.zeroize();
                secret_id.zeroize();
            }
        }
    }
}

fn validate_local_configuration(request: &KmsLocalConfigureRequest) -> Result<()> {
    validate_common_configuration(
        request.timeout_seconds,
        request.retry_attempts,
        request.enable_cache,
        request.max_cached_keys,
        request.cache_ttl_seconds,
    )?;
    validate_optional_text("Default KMS key id", request.default_key_id.as_deref())?;
    if !request.key_dir.is_absolute() {
        return Err(crate::Error::InvalidPath(
            "Local KMS key directory must be an absolute path".to_string(),
        ));
    }
    let allow_insecure = request.allow_insecure_dev_defaults.unwrap_or(false);
    if !allow_insecure && request.master_key.as_deref().is_none_or(str::is_empty) {
        return Err(crate::Error::InvalidPath(
            "Local KMS requires a master key outside explicit development mode".to_string(),
        ));
    }
    if request
        .master_key
        .as_deref()
        .is_some_and(|value| value.chars().any(char::is_control))
    {
        return Err(crate::Error::InvalidPath(
            "Local KMS master key contains invalid characters".to_string(),
        ));
    }
    if request.file_permissions.is_some_and(|mode| mode > 0o777) {
        return Err(crate::Error::InvalidPath(
            "Local KMS file permissions must be an octal mode between 000 and 777".to_string(),
        ));
    }
    if !allow_insecure
        && request
            .file_permissions
            .is_some_and(|mode| mode & 0o077 != 0)
    {
        return Err(crate::Error::InvalidPath(
            "Local KMS key files cannot grant group or other permissions".to_string(),
        ));
    }
    Ok(())
}

fn validate_vault_kv2_configuration(
    request: &KmsVaultKv2ConfigureRequest,
    allow_existing_credentials: bool,
) -> Result<()> {
    validate_vault_configuration(
        "Vault KV2",
        &request.address,
        &request.auth_method,
        request.mount_path.as_deref(),
        request.skip_tls_verify,
        request.allow_insecure_dev_defaults,
        request.timeout_seconds,
        request.retry_attempts,
        request.enable_cache,
        request.max_cached_keys,
        request.cache_ttl_seconds,
        allow_existing_credentials,
    )?;
    validate_optional_text("Vault KV mount", request.kv_mount.as_deref())?;
    validate_optional_text("Vault key path prefix", request.key_path_prefix.as_deref())?;
    validate_optional_text("Default KMS key id", request.default_key_id.as_deref())
}

fn validate_vault_transit_configuration(
    request: &KmsVaultTransitConfigureRequest,
    allow_existing_credentials: bool,
) -> Result<()> {
    validate_vault_configuration(
        "Vault Transit",
        &request.address,
        &request.auth_method,
        request.mount_path.as_deref(),
        request.skip_tls_verify,
        request.allow_insecure_dev_defaults,
        request.timeout_seconds,
        request.retry_attempts,
        request.enable_cache,
        request.max_cached_keys,
        request.cache_ttl_seconds,
        allow_existing_credentials,
    )?;
    validate_optional_text("Default KMS key id", request.default_key_id.as_deref())
}

#[allow(clippy::too_many_arguments)]
fn validate_vault_configuration(
    backend: &str,
    address: &str,
    auth_method: &KmsVaultAuthMethod,
    mount_path: Option<&str>,
    skip_tls_verify: Option<bool>,
    allow_insecure_dev_defaults: Option<bool>,
    timeout_seconds: Option<u64>,
    retry_attempts: Option<u32>,
    enable_cache: Option<bool>,
    max_cached_keys: Option<usize>,
    cache_ttl_seconds: Option<u64>,
    allow_existing_credentials: bool,
) -> Result<()> {
    validate_common_configuration(
        timeout_seconds,
        retry_attempts,
        enable_cache,
        max_cached_keys,
        cache_ttl_seconds,
    )?;
    validate_optional_text("Vault mount path", mount_path)?;
    let parsed = url::Url::parse(address).map_err(|_| {
        crate::Error::InvalidPath(format!(
            "{backend} address must be a valid HTTP or HTTPS URL"
        ))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(crate::Error::InvalidPath(format!(
            "{backend} address must be a valid HTTP or HTTPS URL"
        )));
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(crate::Error::InvalidPath(format!(
            "{backend} address cannot contain credentials, a query, or a fragment"
        )));
    }
    let allow_insecure = allow_insecure_dev_defaults.unwrap_or(false);
    if !allow_insecure && parsed.scheme() != "https" {
        return Err(crate::Error::InvalidPath(format!(
            "{backend} requires HTTPS outside explicit development mode"
        )));
    }
    if !allow_insecure && skip_tls_verify.unwrap_or(false) {
        return Err(crate::Error::InvalidPath(format!(
            "{backend} cannot skip TLS verification outside explicit development mode"
        )));
    }
    validate_vault_auth(auth_method, allow_existing_credentials, allow_insecure)
}

fn validate_vault_auth(
    auth_method: &KmsVaultAuthMethod,
    allow_existing_credentials: bool,
    allow_insecure: bool,
) -> Result<()> {
    match auth_method {
        KmsVaultAuthMethod::Token { token } if token.is_empty() && allow_existing_credentials => {
            Ok(())
        }
        KmsVaultAuthMethod::Token { token } if token.is_empty() => Err(crate::Error::InvalidPath(
            "Vault token cannot be empty for initial configuration".to_string(),
        )),
        KmsVaultAuthMethod::Token { token } if token.chars().any(char::is_control) => Err(
            crate::Error::InvalidPath("Vault token contains invalid characters".to_string()),
        ),
        KmsVaultAuthMethod::Token { token } if token == "dev-token" && !allow_insecure => {
            Err(crate::Error::InvalidPath(
                "Vault development token requires explicit development mode".to_string(),
            ))
        }
        KmsVaultAuthMethod::Token { .. } => Ok(()),
        KmsVaultAuthMethod::AppRole { role_id, secret_id }
            if role_id.is_empty() || secret_id.is_empty() =>
        {
            Err(crate::Error::InvalidPath(
                "Vault AppRole id and secret cannot be empty".to_string(),
            ))
        }
        KmsVaultAuthMethod::AppRole { role_id, secret_id }
            if role_id.chars().any(char::is_control) || secret_id.chars().any(char::is_control) =>
        {
            Err(crate::Error::InvalidPath(
                "Vault AppRole credentials contain invalid characters".to_string(),
            ))
        }
        KmsVaultAuthMethod::AppRole { .. } => Ok(()),
    }
}

fn validate_common_configuration(
    timeout_seconds: Option<u64>,
    retry_attempts: Option<u32>,
    enable_cache: Option<bool>,
    max_cached_keys: Option<usize>,
    cache_ttl_seconds: Option<u64>,
) -> Result<()> {
    if timeout_seconds == Some(0) {
        return Err(crate::Error::InvalidPath(
            "KMS timeout must be greater than zero".to_string(),
        ));
    }
    if retry_attempts == Some(0) {
        return Err(crate::Error::InvalidPath(
            "KMS retry attempts must be greater than zero".to_string(),
        ));
    }
    if enable_cache.unwrap_or(true) && max_cached_keys == Some(0) {
        return Err(crate::Error::InvalidPath(
            "KMS cache size must be greater than zero when caching is enabled".to_string(),
        ));
    }
    if cache_ttl_seconds == Some(0) {
        return Err(crate::Error::InvalidPath(
            "KMS cache TTL must be greater than zero".to_string(),
        ));
    }
    Ok(())
}

fn validate_optional_text(label: &str, value: Option<&str>) -> Result<()> {
    if value.is_some_and(|value| value.is_empty() || value.chars().any(char::is_control)) {
        return Err(crate::Error::InvalidPath(format!(
            "{label} cannot be empty or contain control characters"
        )));
    }
    Ok(())
}

fn validate_required_identifier<'a>(label: &str, value: &'a str) -> Result<&'a str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(crate::Error::InvalidPath(format!(
            "{label} cannot be empty"
        )));
    }
    validate_no_control_chars(label, trimmed)?;
    Ok(trimmed)
}

fn validate_no_control_chars(label: &str, value: &str) -> Result<()> {
    if value.chars().any(char::is_control) {
        return Err(crate::Error::InvalidPath(format!(
            "{label} cannot contain control characters"
        )));
    }
    Ok(())
}

/// RustFS KMS administration operations.
#[async_trait]
pub trait KmsApi: Send + Sync {
    async fn kms_status(&self) -> Result<KmsStatus>;
    async fn kms_service_status(&self) -> Result<KmsStatus> {
        self.kms_status().await
    }
    async fn kms_list_keys(&self, limit: u32, marker: Option<&str>) -> Result<KmsKeyPage>;
    async fn kms_describe_key(&self, key_id: &str) -> Result<KmsKey> {
        Ok(self.kms_describe_key_with_impact(key_id, false).await?.key)
    }
    async fn kms_describe_key_with_impact(
        &self,
        key_id: &str,
        include_impact: bool,
    ) -> Result<KmsDescribeKeyResult>;
    async fn kms_create_key(&self, request: &KmsCreateKeyRequest) -> Result<KmsCreateKeyResult>;
    async fn kms_delete_key(&self, request: &KmsDeleteKeyRequest) -> Result<KmsDeleteKeyResult>;
    async fn kms_cancel_key_deletion(&self, key_id: &str) -> Result<KmsCancelKeyDeletionResult>;
    async fn kms_rotate_key(&self, key_id: &str) -> Result<KmsKeyMutationResult>;
    async fn kms_enable_key(&self, key_id: &str) -> Result<KmsKeyMutationResult>;
    async fn kms_disable_key(&self, key_id: &str) -> Result<KmsKeyMutationResult>;
    async fn kms_update_key_description(
        &self,
        request: &KmsUpdateKeyDescriptionRequest,
    ) -> Result<KmsKeyMutationResult>;
    async fn kms_tag_key(&self, request: &KmsTagKeyRequest) -> Result<KmsKeyMutationResult>;
    async fn kms_untag_key(&self, request: &KmsUntagKeyRequest) -> Result<KmsKeyMutationResult>;
    async fn kms_configure(&self, request: &KmsConfigureRequest) -> Result<KmsServiceState>;
    async fn kms_reconfigure(&self, request: &KmsConfigureRequest) -> Result<KmsServiceState>;
    async fn kms_reload(&self) -> Result<KmsServiceState>;
    async fn kms_clear_cache(&self) -> Result<KmsClearCacheResult>;
    async fn kms_start(&self, force: bool) -> Result<KmsServiceState>;
    async fn kms_stop(&self) -> Result<KmsServiceState>;
    async fn kms_backup_status(&self) -> Result<KmsBackupStatus>;
    async fn kms_backup_create(
        &self,
        request: &KmsBackupCreateRequest,
    ) -> Result<KmsBackupCreateResult>;
    async fn kms_restore_dry_run(
        &self,
        request: &KmsRestoreDryRunRequest,
    ) -> Result<KmsRestoreDryRunResult>;
    async fn kms_restore(&self, request: &KmsRestoreRequest) -> Result<KmsRestoreResult>;
    async fn kms_restore_abort(
        &self,
        request: &KmsRestoreAbortRequest,
    ) -> Result<KmsRestoreAbortResult>;
    async fn kms_rekey_start(&self, request: &KmsRekeyStartRequest) -> Result<KmsRekeyStatus>;
    async fn kms_rekey_status(&self) -> Result<KmsRekeyStatus>;
    async fn kms_rekey_cancel(&self) -> Result<KmsRekeyStatus>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_readable_states_are_stable() {
        assert_eq!(
            serde_json::to_string(&KmsServiceState::NotConfigured)
                .expect("service state should serialize"),
            "\"not-configured\""
        );
        assert_eq!(
            serde_json::to_string(&KmsKeyState::PendingDeletion)
                .expect("key state should serialize"),
            "\"pending-deletion\""
        );
        assert_eq!(
            serde_json::to_string(&KmsBackendKind::Aws).expect("aws backend should serialize"),
            "\"aws\""
        );
        assert_eq!(
            serde_json::to_string(&KmsBackendKind::Static)
                .expect("static backend should serialize"),
            "\"static\""
        );
    }

    #[test]
    fn status_capabilities_and_unreadable_keys_remain_optional_for_older_servers() {
        let legacy_status: KmsStatus = serde_json::from_str(
            r#"{"state":"running","backend":"aws","healthy":true,"error_message":null,"config":null}"#,
        )
        .expect("legacy status without capabilities should deserialize");
        assert_eq!(legacy_status.backend, Some(KmsBackendKind::Aws));
        assert!(legacy_status.capabilities.is_none());
        let encoded = serde_json::to_value(&legacy_status).expect("status should serialize");
        assert!(encoded.get("capabilities").is_none());

        let legacy_page: KmsKeyPage =
            serde_json::from_str(r#"{"keys":[],"truncated":false,"next_marker":null}"#)
                .expect("legacy key page without unreadable_key_ids should deserialize");
        assert!(legacy_page.unreadable_key_ids.is_empty());
        let encoded_page = serde_json::to_value(&legacy_page).expect("page should serialize");
        assert!(encoded_page.get("unreadable_key_ids").is_none());
    }

    #[test]
    fn immediate_delete_request_enforces_confirm_key_id_contract() {
        let valid_scheduled = KmsDeleteKeyRequest {
            key_id: "key-a".to_string(),
            pending_window_in_days: Some(7),
            force_immediate: false,
            confirm_key_id: None,
        };
        valid_scheduled
            .validate()
            .expect("scheduled deletion should pass");

        let valid_immediate = KmsDeleteKeyRequest {
            key_id: "key-a".to_string(),
            pending_window_in_days: None,
            force_immediate: true,
            confirm_key_id: Some("key-a".to_string()),
        };
        valid_immediate
            .validate()
            .expect("confirmed immediate deletion should pass");

        for invalid in [
            KmsDeleteKeyRequest {
                key_id: "key-a".to_string(),
                pending_window_in_days: None,
                force_immediate: true,
                confirm_key_id: None,
            },
            KmsDeleteKeyRequest {
                key_id: "key-a".to_string(),
                pending_window_in_days: None,
                force_immediate: true,
                confirm_key_id: Some("key-b".to_string()),
            },
            KmsDeleteKeyRequest {
                key_id: "key-a".to_string(),
                pending_window_in_days: Some(7),
                force_immediate: true,
                confirm_key_id: Some("key-a".to_string()),
            },
            KmsDeleteKeyRequest {
                key_id: "key-a".to_string(),
                pending_window_in_days: Some(7),
                force_immediate: false,
                confirm_key_id: Some("key-a".to_string()),
            },
        ] {
            invalid
                .validate()
                .expect_err("invalid immediate deletion contract should fail");
        }
    }

    #[test]
    fn metadata_tag_and_untag_requests_protect_reserved_name_tag() {
        let mut bad_tags = BTreeMap::new();
        bad_tags.insert("name".to_string(), "renamed".to_string());
        KmsTagKeyRequest {
            key_id: "key-a".to_string(),
            tags: bad_tags,
        }
        .validate()
        .expect_err("reserved name tag update should fail");

        KmsUntagKeyRequest {
            key_id: "key-a".to_string(),
            tag_keys: vec!["name".to_string()],
        }
        .validate()
        .expect_err("reserved name tag removal should fail");

        let mut good_tags = BTreeMap::new();
        good_tags.insert("env".to_string(), "prod".to_string());
        KmsTagKeyRequest {
            key_id: "key-a".to_string(),
            tags: good_tags,
        }
        .validate()
        .expect("normal tag update should pass");
    }

    #[test]
    fn backup_bundle_restore_and_rekey_requests_validate_safety_gates() {
        validate_kms_bundle_name("backup-2026_12.01").expect("valid bundle name");
        for bad in ["", ".", "..", ".hidden", "nested/bundle", "bad space"] {
            validate_kms_bundle_name(bad).expect_err("unsafe bundle name should fail");
        }

        KmsRestoreRequest {
            bundle: "backup-001".to_string(),
            observed_generation: Some(4),
            confirm_backup_id: "backup-001".to_string(),
            confirm_conflict_policy: KmsRestoreConflictPolicy::Fail,
        }
        .validate()
        .expect_err("fail policy cannot authorize a destructive restore");

        KmsRestoreRequest {
            bundle: "backup-001".to_string(),
            observed_generation: Some(4),
            confirm_backup_id: "backup-001".to_string(),
            confirm_conflict_policy: KmsRestoreConflictPolicy::RestoreIntoEmptyTarget,
        }
        .validate()
        .expect("explicit writing conflict policy should pass");

        KmsRestoreAbortRequest {
            confirm_target_key_dir: "   ".to_string(),
        }
        .validate()
        .expect_err("empty target directory confirmation should fail");

        KmsRekeyStartRequest {
            buckets: vec!["bucket/with-slash".to_string()],
            prefix: None,
        }
        .validate()
        .expect_err("bucket with object path separator should fail");
    }

    #[test]
    fn configure_requests_validate_all_native_backend_shapes() {
        let local: KmsConfigureRequest = serde_json::from_value(serde_json::json!({
            "backend_type": "Local",
            "key_dir": std::env::temp_dir(),
            "master_key": "local-secret",
            "file_permissions": 384
        }))
        .expect("valid Local KMS configuration shape");
        local
            .validate(false)
            .expect("secure Local KMS configuration");

        for raw in [
            r#"{"backend_type":"VaultKV2","address":"https://vault.example","auth_method":{"Token":{"token":"vault-secret"}},"mount_path":"transit","kv_mount":"secret","key_path_prefix":"rustfs/kms/keys"}"#,
            r#"{"backend_type":"VaultTransit","address":"https://vault.example","auth_method":{"AppRole":{"role_id":"role","secret_id":"secret"}},"mount_path":"transit"}"#,
        ] {
            let request: KmsConfigureRequest =
                serde_json::from_str(raw).expect("valid KMS configuration shape");
            request.validate(false).expect("secure KMS configuration");
        }
    }

    #[test]
    fn configure_requests_reject_unknown_insecure_and_missing_fields() {
        for raw in [
            r#"{"backend_type":"Local","key_dir":"relative","master_key":"secret"}"#,
            r#"{"backend_type":"VaultKV2","address":"http://vault.example","auth_method":{"Token":{"token":"secret"}}}"#,
            r#"{"backend_type":"VaultTransit","address":"https://vault.example","auth_method":{"Token":{"token":""}}}"#,
            r#"{"backend_type":"VaultTransit","address":"https://vault.example","auth_method":{"Token":{"token":"dev-token"}}}"#,
        ] {
            let request: KmsConfigureRequest =
                serde_json::from_str(raw).expect("request shape should deserialize");
            request
                .validate(false)
                .expect_err("request should be rejected");
        }
        let unknown = r#"{"backend_type":"Local","key_dir":"/var/lib/kms","master_key":"secret","unknown":"secret-value"}"#;
        assert!(
            serde_json::from_str::<KmsConfigureRequest>(unknown).is_err(),
            "unknown configuration fields should fail"
        );
    }

    #[test]
    fn configure_requests_reject_vault_address_credential_channels() {
        for address in [
            "https://user@vault.example",
            "https://user:password@vault.example",
            "https://vault.example?token=hidden",
            "https://vault.example#hidden",
        ] {
            let raw = serde_json::json!({
                "backend_type": "VaultTransit",
                "address": address,
                "auth_method": {"Token": {"token": "vault-secret"}}
            });
            let request: KmsConfigureRequest =
                serde_json::from_value(raw).expect("request shape should deserialize");
            let error = request
                .validate(false)
                .expect_err("address credential channel should be rejected");
            let message = error.to_string();
            assert!(!message.contains("user"));
            assert!(!message.contains("password"));
            assert!(!message.contains("hidden"));
        }
    }

    #[test]
    fn reconfigure_only_allows_an_empty_token_to_reuse_credentials() {
        let empty_token: KmsConfigureRequest = serde_json::from_str(
            r#"{"backend_type":"VaultTransit","address":"https://vault.example","auth_method":{"Token":{"token":""}}}"#,
        )
        .expect("empty token request should deserialize");
        empty_token
            .validate(true)
            .expect("reconfigure may reuse the stored token");

        for raw in [
            r#"{"backend_type":"VaultTransit","address":"https://vault.example","auth_method":{"AppRole":{"role_id":"","secret_id":"secret"}}}"#,
            r#"{"backend_type":"VaultTransit","address":"https://vault.example","auth_method":{"AppRole":{"role_id":"role","secret_id":""}}}"#,
        ] {
            let request: KmsConfigureRequest =
                serde_json::from_str(raw).expect("partial AppRole request should deserialize");
            request
                .validate(true)
                .expect_err("partial AppRole credentials cannot be reused");
        }
    }

    #[test]
    fn configure_request_zeroizes_owned_secret_fields() {
        let mut request: KmsConfigureRequest = serde_json::from_str(
            r#"{"backend_type":"VaultTransit","address":"https://vault.example","auth_method":{"AppRole":{"role_id":"role-id","secret_id":"secret-id"}}}"#,
        )
        .expect("request should deserialize");
        request.zeroize_sensitive();
        let serialized = serde_json::to_string(&request).expect("request should serialize");
        assert!(!serialized.contains("role-id"));
        assert!(!serialized.contains("secret-id"));
    }
}
