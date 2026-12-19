use rc_core::admin::{
    KmsBackendKind, KmsBackupCreateResult, KmsBackupResponsibility, KmsBackupStatus,
    KmsDescribeKeyResult, KmsKey, KmsKeyImpact, KmsKeyPage, KmsKeyReferenceKind, KmsKeyState,
    KmsKeyUsage, KmsReferenceCompleteness, KmsReferenceScope, KmsRekeyJobState, KmsRekeyStatus,
    KmsRestoreAbortResult, KmsRestoreBlockerCode, KmsRestoreConflictKind, KmsRestoreDryRunResult,
    KmsRestoreResult, KmsServiceState, KmsStatus,
};

use crate::output::Formatter;

pub(super) fn print_status(status: &KmsStatus, formatter: &Formatter) {
    formatter.println(&formatter.style_name("KMS Status"));
    formatter.println("");
    formatter.println(&format!(
        "State:          {}",
        service_state_label(&status.state)
    ));
    formatter.println(&format!(
        "Backend:        {}",
        status
            .backend
            .as_ref()
            .map(backend_label)
            .unwrap_or_else(|| "not configured".to_string())
    ));
    formatter.println(&format!(
        "Healthy:        {}",
        status
            .healthy
            .map(|healthy| healthy.to_string())
            .unwrap_or_else(|| "unknown".to_string())
    ));
    if let Some(config) = &status.config {
        formatter.println(&format!(
            "Default key:    {}",
            formatter.sanitize_text(config.default_key_id.as_deref().unwrap_or("not configured"))
        ));
        formatter.println(&format!("Cache enabled:  {}", config.cache.enabled));
    }
    if let Some(capabilities) = &status.capabilities {
        formatter.println("Capabilities:");
        formatter.println(&format!("  Encrypt:            {}", capabilities.encrypt));
        formatter.println(&format!("  Decrypt:            {}", capabilities.decrypt));
        formatter.println(&format!(
            "  Generate data key:  {}",
            capabilities.generate_data_key
        ));
        formatter.println(&format!("  Rotate:             {}", capabilities.rotate));
        formatter.println(&format!(
            "  Enable / Disable:   {}",
            capabilities.enable_disable
        ));
        formatter.println(&format!(
            "  Schedule deletion:  {}",
            capabilities.schedule_deletion
        ));
        formatter.println(&format!(
            "  Versioning:         {}",
            capabilities.versioning
        ));
        formatter.println(&format!(
            "  Physical delete:    {}",
            capabilities.physical_delete
        ));
        formatter.println(&format!(
            "  Update metadata:    {}",
            capabilities.update_key_metadata
        ));
        formatter.println(&format!("  Rewrap:             {}", capabilities.rewrap));
        formatter.println(&format!(
            "  Production ready:   {}",
            capabilities.production_supported
        ));
    }
    if let Some(message) = status.error_message.as_deref() {
        formatter.println(&format!(
            "Error:          {}",
            formatter.sanitize_text(message)
        ));
    }
}

pub(super) fn print_key_page(page: &KmsKeyPage, formatter: &Formatter) {
    if page.keys.is_empty() && page.unreadable_key_ids.is_empty() {
        formatter.println("No KMS keys found");
        if page.truncated {
            formatter.println(&format!(
                "Next marker: {}",
                formatter.sanitize_text(page.next_marker.as_deref().unwrap_or("unknown"))
            ));
        }
        return;
    }
    formatter.println("KEY ID                           STATE              USAGE");
    for key in &page.keys {
        formatter.println(&format!(
            "{:<32} {:<18} {}",
            formatter.sanitize_text(&key.key_id),
            key_state_label(&key.state),
            key_usage_label(&key.usage)
        ));
    }
    for key_id in &page.unreadable_key_ids {
        formatter.println(&format!(
            "{:<32} {:<18} {}",
            formatter.sanitize_text(key_id),
            "unreadable",
            "unknown"
        ));
    }
    if !page.unreadable_key_ids.is_empty() {
        let joined = page
            .unreadable_key_ids
            .iter()
            .map(|id| formatter.sanitize_text(id))
            .collect::<Vec<_>>()
            .join(", ");
        formatter.println(&format!(
            "Unreadable keys ({}): {joined}",
            page.unreadable_key_ids.len()
        ));
    }
    if page.truncated {
        formatter.println(&format!(
            "Next marker: {}",
            formatter.sanitize_text(page.next_marker.as_deref().unwrap_or("unknown"))
        ));
    }
}

pub(super) fn print_key_describe(result: &KmsDescribeKeyResult, formatter: &Formatter) {
    print_key(&result.key, formatter);
    if let Some(impact) = &result.impact {
        formatter.println("");
        print_key_impact(impact, formatter);
    }
}

pub(super) fn print_key(key: &KmsKey, formatter: &Formatter) {
    formatter.println(&formatter.style_name("KMS Key"));
    formatter.println("");
    formatter.println(&format!(
        "Key ID:         {}",
        formatter.sanitize_text(&key.key_id)
    ));
    formatter.println(&format!("State:          {}", key_state_label(&key.state)));
    formatter.println(&format!("Usage:          {}", key_usage_label(&key.usage)));
    formatter.println(&format!(
        "Algorithm:      {}",
        formatter.sanitize_text(key.algorithm.as_deref().unwrap_or("unknown"))
    ));
    formatter.println(&format!(
        "Created at:     {}",
        formatter.sanitize_text(key.created_at.as_deref().unwrap_or("unknown"))
    ));
}

pub(super) fn print_key_impact(impact: &KmsKeyImpact, formatter: &Formatter) {
    formatter.println(&format!(
        "Impact completeness: {}",
        completeness_label(impact.completeness)
    ));
    formatter.println(&format!(
        "Scanned scopes:      {}",
        format_scopes(&impact.coverage.scanned)
    ));
    formatter.println(&format!(
        "Not scanned scopes:  {}",
        format_scopes(&impact.coverage.not_scanned)
    ));
    if impact.references.is_empty() {
        formatter.println("References:          none in scanned scopes");
    } else {
        formatter.println("References:");
        for reference in &impact.references {
            formatter.println(&format!(
                "  - [{}] {}: {}",
                reference_kind_label(reference.kind),
                formatter.sanitize_text(&reference.id),
                formatter.sanitize_text(&reference.detail)
            ));
        }
    }
}

pub(super) fn print_backup_status(status: &KmsBackupStatus, formatter: &Formatter) {
    formatter.println(&formatter.style_name("KMS Backup Status"));
    formatter.println("");
    formatter.println(&format!(
        "Service state:      {}",
        service_state_label(&status.service_state)
    ));
    formatter.println(&format!(
        "Backend:            {}",
        status
            .backend
            .as_ref()
            .map(backend_label)
            .unwrap_or_else(|| "not configured".to_string())
    ));
    formatter.println(&format!(
        "Responsibility:     {}",
        status
            .responsibility
            .map(responsibility_label)
            .unwrap_or("none")
    ));
    formatter.println(&format!("Export supported:   {}", status.export_supported));
    formatter.println(&format!(
        "Deployment ID:      {}",
        formatter.sanitize_text(status.deployment_identity.as_deref().unwrap_or("unknown"))
    ));
    formatter.println(&format!(
        "Backup root:        {}",
        formatter.sanitize_text(status.backup_root.as_deref().unwrap_or("not configured"))
    ));
    formatter.println(&format!(
        "Backup KEK ready:   {}",
        status.backup_kek_configured
    ));
    if let Some(kek_id) = status.backup_kek_id.as_deref() {
        formatter.println(&format!(
            "Backup KEK ID:      {} (v{})",
            formatter.sanitize_text(kek_id),
            status.backup_kek_version.unwrap_or(1)
        ));
    }
    if let Some(target_dir) = status.target_key_dir.as_deref() {
        formatter.println(&format!(
            "Target key dir:     {}",
            formatter.sanitize_text(target_dir)
        ));
    }
    if let Some(reason) = status.unavailable_reason.as_deref() {
        formatter.println(&format!(
            "Unavailable reason: {}",
            formatter.sanitize_text(reason)
        ));
    }
}

pub(super) fn print_backup_created(result: &KmsBackupCreateResult, formatter: &Formatter) {
    formatter.println(&format!(
        "Created KMS backup {} (generation {}, artifacts: {}, manifest: {})",
        formatter.sanitize_text(&result.backup_id),
        result.snapshot_generation,
        result.artifact_count,
        formatter.sanitize_text(&result.manifest_digest)
    ));
}

pub(super) fn print_restore_dry_run(
    bundle: &str,
    result: &KmsRestoreDryRunResult,
    formatter: &Formatter,
) {
    formatter.println(&formatter.style_name("KMS Restore Dry-Run"));
    formatter.println("");
    formatter.println(&format!(
        "Bundle:             {}",
        formatter.sanitize_text(bundle)
    ));
    formatter.println(&format!(
        "Backup ID:          {}",
        formatter.sanitize_text(&result.report.backup_id)
    ));
    formatter.println(&format!(
        "Target deployment:  {}",
        formatter.sanitize_text(&result.report.target_deployment_identity)
    ));
    formatter.println(&format!(
        "Restore permitted:  {}",
        result.report.restore_permitted()
    ));
    if !result.report.blockers.is_empty() {
        formatter.println("Blockers:");
        for blocker in &result.report.blockers {
            formatter.println(&format!(
                "  - [{}] {}",
                blocker_code_label(blocker.code),
                formatter.sanitize_text(&blocker.detail)
            ));
        }
    }
    if !result.report.conflicts.is_empty() {
        formatter.println("Conflicts:");
        for conflict in &result.report.conflicts {
            formatter.println(&format!(
                "  - [{}] {}: {}",
                conflict_kind_label(conflict.kind),
                formatter.sanitize_text(&conflict.key_id),
                formatter.sanitize_text(&conflict.detail)
            ));
        }
    }
    if !result.report.external_mismatches.is_empty() {
        formatter.println("External mismatches:");
        for mismatch in &result.report.external_mismatches {
            formatter.println(&format!(
                "  - {}: expected {}, observed {}",
                formatter.sanitize_text(&mismatch.dependency),
                formatter.sanitize_text(&mismatch.expected),
                formatter.sanitize_text(&mismatch.observed)
            ));
        }
    }
    if let Some(comparison) = &result.config_comparison {
        formatter.println(&format!("Config identical:   {}", comparison.identical));
    }
}

pub(super) fn print_restore_result(result: &KmsRestoreResult, formatter: &Formatter) {
    formatter.println(&format!(
        "Restored KMS backup {} at generation {} ({} key(s), salt restored: {}, resumed: {})",
        formatter.sanitize_text(&result.backup_id),
        result.snapshot_generation,
        result.restored_key_ids.len(),
        result.salt_restored,
        result.resumed
    ));
}

pub(super) fn print_restore_abort_result(result: &KmsRestoreAbortResult, formatter: &Formatter) {
    formatter.println(&format!(
        "Aborted KMS restore for target key directory {}",
        formatter.sanitize_text(&result.target_key_dir)
    ));
}

pub(super) fn print_rekey_status(operation: &str, status: &KmsRekeyStatus, formatter: &Formatter) {
    formatter.println(&formatter.style_name(&format!("KMS Rekey ({operation})")));
    formatter.println("");
    formatter.println(&format!(
        "Job ID:          {}",
        formatter.sanitize_text(&status.job_id)
    ));
    formatter.println(&format!(
        "State:           {}",
        rekey_state_label(status.state)
    ));
    let buckets = if status.buckets.is_empty() {
        "none".to_string()
    } else {
        status
            .buckets
            .iter()
            .map(|bucket| formatter.sanitize_text(bucket))
            .collect::<Vec<_>>()
            .join(", ")
    };
    formatter.println(&format!("Buckets:         {buckets}"));
    if let Some(current) = status.current_bucket.as_deref() {
        formatter.println(&format!(
            "Current bucket:  {}",
            formatter.sanitize_text(current)
        ));
    }
    formatter.println(&format!("Scanned:         {}", status.scanned));
    formatter.println(&format!("Rewrapped:       {}", status.rewrapped));
    formatter.println(&format!("Already current: {}", status.already_current));
    formatter.println(&format!("Not applicable:  {}", status.not_applicable));
    formatter.println(&format!("Failed:          {}", status.failed));
}

pub(super) fn service_state_label(state: &KmsServiceState) -> &'static str {
    match state {
        KmsServiceState::NotConfigured => "not-configured",
        KmsServiceState::Configured => "configured",
        KmsServiceState::Running => "running",
        KmsServiceState::Error => "error",
        KmsServiceState::Unknown => "unknown",
    }
}

pub(super) fn backend_label(backend: &KmsBackendKind) -> String {
    match backend {
        KmsBackendKind::Local => "local",
        KmsBackendKind::VaultKv2 => "vault-kv2",
        KmsBackendKind::VaultTransit => "vault-transit",
        KmsBackendKind::Static => "static",
        KmsBackendKind::Aws => "aws",
        KmsBackendKind::Unknown => "unknown",
    }
    .to_string()
}

fn key_state_label(state: &KmsKeyState) -> &'static str {
    match state {
        KmsKeyState::Enabled => "enabled",
        KmsKeyState::Active => "active",
        KmsKeyState::Disabled => "disabled",
        KmsKeyState::PendingDeletion => "pending-deletion",
        KmsKeyState::PendingImport => "pending-import",
        KmsKeyState::Unavailable => "unavailable",
        KmsKeyState::Deleted => "deleted",
        KmsKeyState::Unknown => "unknown",
    }
}

fn key_usage_label(usage: &KmsKeyUsage) -> &'static str {
    match usage {
        KmsKeyUsage::EncryptDecrypt => "encrypt-decrypt",
        KmsKeyUsage::SignVerify => "sign-verify",
        KmsKeyUsage::Unknown => "unknown",
    }
}

fn completeness_label(completeness: KmsReferenceCompleteness) -> &'static str {
    match completeness {
        KmsReferenceCompleteness::Exact => "exact",
        KmsReferenceCompleteness::ObservedOnly => "observed-only",
        KmsReferenceCompleteness::Unavailable => "unavailable",
        KmsReferenceCompleteness::Unknown => "unknown",
    }
}

fn scope_label(scope: KmsReferenceScope) -> &'static str {
    match scope {
        KmsReferenceScope::BucketDefaultEncryption => "bucket-default-encryption",
        KmsReferenceScope::ServiceDefaultKey => "service-default-key",
        KmsReferenceScope::ObjectEnvelopes => "object-envelopes",
        KmsReferenceScope::InProgressMultipartUploads => "in-progress-multipart-uploads",
        KmsReferenceScope::Unknown => "unknown",
    }
}

fn format_scopes(scopes: &[KmsReferenceScope]) -> String {
    if scopes.is_empty() {
        "none".to_string()
    } else {
        scopes
            .iter()
            .copied()
            .map(scope_label)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn reference_kind_label(kind: KmsKeyReferenceKind) -> &'static str {
    match kind {
        KmsKeyReferenceKind::BucketDefaultEncryption => "bucket-default-encryption",
        KmsKeyReferenceKind::ServiceDefaultKey => "service-default-key",
        KmsKeyReferenceKind::UnreadableSource => "unreadable-source",
        KmsKeyReferenceKind::UnreadableResource => "unreadable-resource",
        KmsKeyReferenceKind::Unknown => "unknown",
    }
}

fn responsibility_label(responsibility: KmsBackupResponsibility) -> &'static str {
    match responsibility {
        KmsBackupResponsibility::FullMaterial => "full-material",
        KmsBackupResponsibility::ReferenceOnly => "reference-only",
        KmsBackupResponsibility::MetadataPlusExternalRoot => "metadata-plus-external-root",
        KmsBackupResponsibility::Unknown => "unknown",
    }
}

fn blocker_code_label(code: KmsRestoreBlockerCode) -> &'static str {
    match code {
        KmsRestoreBlockerCode::BundleCorrupted => "bundle-corrupted",
        KmsRestoreBlockerCode::BundleTruncated => "bundle-truncated",
        KmsRestoreBlockerCode::UnknownFormatVersion => "unknown-format-version",
        KmsRestoreBlockerCode::WrongBackupKek => "wrong-backup-kek",
        KmsRestoreBlockerCode::MissingArtifact => "missing-artifact",
        KmsRestoreBlockerCode::IncompleteBundle => "incomplete-bundle",
        KmsRestoreBlockerCode::UnsupportedBackend => "unsupported-backend",
        KmsRestoreBlockerCode::DeploymentMismatch => "deployment-mismatch",
        KmsRestoreBlockerCode::ExternalDependencyUnavailable => "external-dependency-unavailable",
        KmsRestoreBlockerCode::Unknown => "unknown",
    }
}

fn conflict_kind_label(kind: KmsRestoreConflictKind) -> &'static str {
    match kind {
        KmsRestoreConflictKind::KeyAlreadyExists => "key-already-exists",
        KmsRestoreConflictKind::VersionRegression => "version-regression",
        KmsRestoreConflictKind::GenerationRegression => "generation-regression",
        KmsRestoreConflictKind::StateRegression => "state-regression",
        KmsRestoreConflictKind::Unknown => "unknown",
    }
}

fn rekey_state_label(state: KmsRekeyJobState) -> &'static str {
    match state {
        KmsRekeyJobState::Running => "running",
        KmsRekeyJobState::Completed => "completed",
        KmsRekeyJobState::Cancelled => "cancelled",
        KmsRekeyJobState::Unknown => "unknown",
    }
}
