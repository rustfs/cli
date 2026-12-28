//! RustFS KMS inspection, key lifecycle, backup/restore, metadata, and rekey commands.

#[cfg(test)]
mod render;
#[cfg(test)]
mod tests;

use clap::{Args, Subcommand};
#[cfg(test)]
use rc_core::admin::{
    KmsApi, KmsBackupCreateResult, KmsBackupStatus, KmsCancelKeyDeletionResult,
    KmsClearCacheResult, KmsCreateKeyResult, KmsDeleteKeyResult, KmsDescribeKeyResult, KmsKey,
    KmsKeyImpact, KmsKeyMutationResult, KmsRekeyStatus, KmsRestoreAbortResult,
    KmsRestoreDryRunResult, KmsRestoreResult, KmsStatus,
};
use rc_core::admin::{
    KmsBackupCreateRequest, KmsConfigureRequest, KmsCreateKeyRequest, KmsDeleteKeyRequest,
    KmsDiagnosticStore, KmsRekeyStartRequest, KmsRestoreAbortRequest, KmsRestoreConflictPolicy,
    KmsRestoreDryRunRequest, KmsRestoreRequest, KmsRoundTripReport, KmsServiceState,
    KmsTagKeyRequest, KmsUntagKeyRequest, KmsUpdateKeyDescriptionRequest, run_kms_round_trip,
    validate_kms_bundle_name,
};
use rc_core::{Error, Result};
use rc_s3::{AdminClient, S3Client};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, stdin};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

use super::{emit_observability_error, get_admin_alias, get_admin_client};
use crate::exit_code::ExitCode;
use crate::output::Formatter;
fn service_state_label(state: &KmsServiceState) -> &'static str {
    match state {
        KmsServiceState::NotConfigured => "not-configured",
        KmsServiceState::Configured => "configured",
        KmsServiceState::Running => "running",
        KmsServiceState::Error => "error",
        KmsServiceState::Unknown => "unknown",
    }
}

#[cfg(test)]
use render::{
    print_backup_created, print_backup_status, print_key_describe, print_key_impact,
    print_key_page, print_rekey_status, print_restore_abort_result, print_restore_dry_run,
    print_restore_result, print_status,
};

#[derive(Subcommand, Debug)]
pub enum KmsCommands {
    /// Display KMS service health, backend capabilities, and non-secret configuration summary
    Status(KmsStatusArgs),

    /// Inspect and manage KMS keys
    #[command(subcommand)]
    Key(KmsKeyCommands),

    /// Configure KMS from a protected JSON file or standard input
    Configure(KmsConfigureArgs),

    /// Replace KMS configuration from a protected JSON file or standard input
    Reconfigure(KmsConfigureArgs),

    /// Reload persisted cluster KMS configuration without resubmitting secrets
    Reload(KmsAliasArgs),

    /// Clear the KMS metadata cache on the server
    ClearCache(KmsAliasArgs),

    /// Start the configured KMS service
    Start(KmsStartArgs),

    /// Restart the KMS service after explicit confirmation
    Restart(KmsDisruptiveActionArgs),

    /// Stop the KMS service after explicit confirmation
    Stop(KmsDisruptiveActionArgs),

    /// Inspect backup readiness or create a KMS backup bundle
    #[command(subcommand)]
    Backup(KmsBackupCommands),

    /// Run a zero-write KMS restore preflight, execute a confirmed restore, or abort an interrupted restore
    Restore(KmsRestoreArgs),

    /// Manage bulk DEK envelope rekey sweeps
    #[command(subcommand)]
    Rekey(KmsRekeyCommands),

    /// Verify SSE-KMS write and read behavior with a temporary object
    Roundtrip(KmsRoundtripArgs),
}

#[derive(Args, Debug)]
pub struct KmsStatusArgs {
    /// Alias name of the server
    pub alias: String,
}

#[derive(Args, Debug)]
pub struct KmsAliasArgs {
    /// Alias name of the server
    pub alias: String,
}

#[derive(Args, Debug)]
pub struct KmsConfigureArgs {
    /// Alias name of the server
    pub alias: String,

    /// Read the configuration from this protected regular file
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with = "stdin",
        required_unless_present = "stdin"
    )]
    pub config_file: Option<PathBuf>,

    /// Read the configuration from standard input
    #[arg(
        long,
        conflicts_with = "config_file",
        required_unless_present = "config_file"
    )]
    pub stdin: bool,
}

#[derive(Args, Debug)]
pub struct KmsStartArgs {
    /// Alias name of the server
    pub alias: String,
}

#[derive(Args, Debug)]
pub struct KmsDisruptiveActionArgs {
    /// Alias name of the server
    pub alias: String,

    /// Confirm the disruptive service operation
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct KmsRoundtripArgs {
    /// Alias name of the server
    pub alias: String,

    /// Existing bucket used for the temporary diagnostic object
    pub bucket: String,

    /// KMS key identifier; when omitted, use the configured default key
    #[arg(long)]
    pub key_id: Option<String>,

    /// Confirm the temporary encrypted object mutation
    #[arg(long)]
    pub yes: bool,
}

#[derive(Subcommand, Debug)]
pub enum KmsKeyCommands {
    /// List KMS keys
    List(KmsKeyListArgs),

    /// Display key lifecycle status; defaults to the configured KMS key
    Status(KmsKeyStatusArgs),

    /// Create a KMS key without exporting key material
    Create(KmsKeyCreateArgs),

    /// Schedule or immediately delete a KMS key
    Delete(KmsKeyDeleteArgs),

    /// Cancel a scheduled KMS key deletion
    CancelDeletion(KmsKeyCancelDeletionArgs),

    /// Rotate a KMS key while retaining prior versions for decryption
    Rotate(KmsKeyTargetArgs),

    /// Enable a disabled KMS key
    Enable(KmsKeyTargetArgs),

    /// Disable an active KMS key
    Disable(KmsKeyTargetArgs),

    /// Update or clear a KMS key description
    SetDescription(KmsKeySetDescriptionArgs),

    /// Add or overwrite metadata tags on a KMS key
    Tag(KmsKeyTagArgs),

    /// Remove metadata tag keys from a KMS key
    Untag(KmsKeyUntagArgs),
}

#[derive(Args, Debug)]
pub struct KmsKeyListArgs {
    /// Alias name of the server
    pub alias: String,

    /// Maximum number of keys to return
    #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..=1000))]
    pub limit: u32,

    /// Pagination marker returned by a previous request
    #[arg(long)]
    pub marker: Option<String>,
}

#[derive(Args, Debug)]
pub struct KmsKeyStatusArgs {
    /// Alias name of the server
    pub alias: String,

    /// Key identifier; when omitted, use the configured default KMS key
    pub key_id: Option<String>,

    /// Request the configuration reference impact report (?impact=true)
    #[arg(long)]
    pub impact: bool,
}

#[derive(Args, Debug)]
pub struct KmsKeyCreateArgs {
    /// Alias name of the server
    pub alias: String,

    /// Optional friendly key name stored in the reserved name tag
    #[arg(long)]
    pub name: Option<String>,

    /// Optional key description
    #[arg(long)]
    pub description: Option<String>,

    /// Key metadata tag in KEY=VALUE form; may be repeated
    #[arg(long = "tag", value_name = "KEY=VALUE")]
    pub tags: Vec<String>,
}

#[derive(Args, Debug)]
pub struct KmsKeyDeleteArgs {
    /// Alias name of the server
    pub alias: String,

    /// Key identifier
    pub key_id: String,

    /// Number of days before deletion; defaults to 7
    #[arg(
        long,
        value_parser = clap::value_parser!(u32).range(7..=30),
        conflicts_with = "immediate"
    )]
    pub pending_window_days: Option<u32>,

    /// Delete immediately instead of scheduling deletion
    #[arg(long)]
    pub immediate: bool,

    /// Confirm deletion without an interactive prompt
    #[arg(long)]
    pub yes: bool,

    /// Confirm immediate deletion by repeating the exact key identifier
    #[arg(long, requires = "immediate", value_name = "KEY_ID")]
    pub confirm_key_id: Option<String>,

    /// Acknowledge that immediate deletion cannot be cancelled
    #[arg(long, requires = "immediate")]
    pub confirm_immediate: bool,
}

#[derive(Args, Debug)]
pub struct KmsKeyCancelDeletionArgs {
    /// Alias name of the server
    pub alias: String,

    /// Key identifier
    pub key_id: String,
}

#[derive(Args, Debug)]
pub struct KmsKeyTargetArgs {
    /// Alias name of the server
    pub alias: String,

    /// Key identifier
    pub key_id: String,
}

#[derive(Args, Debug)]
pub struct KmsKeySetDescriptionArgs {
    /// Alias name of the server
    pub alias: String,

    /// Key identifier
    pub key_id: String,

    /// Replacement key description (positional shorthand for --description)
    #[arg(conflicts_with_all = ["description_flag", "clear"])]
    pub description: Option<String>,

    /// Replacement key description
    #[arg(
        long = "description",
        id = "description_flag",
        value_name = "TEXT",
        conflicts_with = "clear"
    )]
    pub description_flag: Option<String>,

    /// Clear the stored key description
    #[arg(long)]
    pub clear: bool,
}

#[derive(Args, Debug)]
pub struct KmsKeyTagArgs {
    /// Alias name of the server
    pub alias: String,

    /// Key identifier
    pub key_id: String,

    /// Key metadata tag in KEY=VALUE form; may be repeated
    #[arg(long = "tag", value_name = "KEY=VALUE")]
    pub tag_flags: Vec<String>,

    /// Key metadata tag in KEY=VALUE form
    #[arg(value_name = "KEY=VALUE")]
    pub tags: Vec<String>,
}

#[derive(Args, Debug)]
pub struct KmsKeyUntagArgs {
    /// Alias name of the server
    pub alias: String,

    /// Key identifier
    pub key_id: String,

    /// Metadata tag key to remove; may be repeated
    #[arg(long = "tag-key", alias = "key", value_name = "KEY")]
    pub tag_key_flags: Vec<String>,

    /// Metadata tag key to remove
    #[arg(value_name = "KEY")]
    pub tag_keys: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum KmsBackupCommands {
    /// Display non-secret KMS backup readiness and status
    Status(KmsBackupStatusArgs),

    /// Export a KMS backup bundle on the server
    Create(KmsBackupCreateArgs),
}

#[derive(Args, Debug)]
pub struct KmsBackupStatusArgs {
    /// Alias name of the server
    pub alias: String,

    /// Show downloadable archive readiness instead of local backup readiness
    #[arg(long)]
    pub artifact: bool,
}

#[derive(Args, Debug)]
pub struct KmsBackupCreateArgs {
    /// Lowercase UUIDv4 to identify this local backup across manual retries
    #[arg(long, conflicts_with = "artifact")]
    pub request_id: Option<String>,

    /// Create a downloadable archive instead of a bundle in the server backup root
    #[arg(long)]
    pub artifact: bool,

    /// Alias name of the server
    pub alias: String,

    /// Optional bundle identifier under the server backup root
    #[arg(long, value_name = "BACKUP_ID")]
    pub backup_id: Option<String>,
}

#[derive(Args, Debug)]
#[command(subcommand_negates_reqs = true, args_conflicts_with_subcommands = true)]
pub struct KmsRestoreArgs {
    #[command(subcommand)]
    pub command: Option<KmsRestoreCommands>,

    /// Alias name of the server
    #[arg(required = true)]
    pub alias: Option<String>,

    /// Server-side bundle name, backup operation ID, or kms-restore upload ID
    #[arg(required = true)]
    pub bundle: Option<String>,

    /// Treat the identifier as a local bundle even if it resembles an operation or upload ID
    #[arg(long)]
    pub local: bool,

    /// Lowercase UUIDv4 to identify this local restore across manual retries
    #[arg(long, conflicts_with = "dry_run")]
    pub request_id: Option<String>,

    /// Original local plan for replaying the same confirmed restore after a lost response
    #[arg(long, requires = "request_id")]
    pub plan_id: Option<String>,

    /// Highest snapshot generation already observed by the target
    #[arg(long)]
    pub observed_generation: Option<u64>,

    /// Explicitly run the zero-write preflight (default when confirmation flags are omitted)
    #[arg(
        long,
        conflicts_with_all = ["execute", "confirm_backup_id", "confirm_conflict_policy"]
    )]
    pub dry_run: bool,

    /// Execute the destructive restore (requires --confirm-backup-id and --confirm-conflict-policy)
    #[arg(long)]
    pub execute: bool,

    /// Confirm the backup identifier sealed in the bundle manifest
    #[arg(long, value_name = "BACKUP_ID")]
    pub confirm_backup_id: Option<String>,

    /// Confirm the writing conflict policy (restore-into-empty-target)
    #[arg(long, value_name = "POLICY")]
    pub confirm_conflict_policy: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum KmsRestoreCommands {
    /// Abort an interrupted KMS restore after explicit target key directory confirmation
    Abort(KmsRestoreAbortArgs),
}

#[derive(Args, Debug)]
pub struct KmsRestoreAbortArgs {
    /// Lowercase UUIDv4 to identify this local abort across manual retries
    #[arg(long, conflicts_with = "operation")]
    pub request_id: Option<String>,

    /// Operation name for an interrupted archive restore. Omit for a local restore.
    #[arg(long)]
    pub operation: Option<String>,

    /// Alias name of the server
    pub alias: String,

    /// Confirm the exact configured Local KMS key directory whose interrupted restore should be aborted
    #[arg(long, required = true, value_name = "PATH")]
    pub confirm_target_key_dir: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum KmsRekeyCommands {
    /// Start a bulk DEK envelope rekey sweep
    Start(KmsRekeyStartArgs),

    /// Show progress of the current or most recent bulk DEK rekey sweep
    Status(KmsAliasArgs),

    /// Request cooperative cancellation of a running bulk DEK rekey sweep
    Cancel(KmsAliasArgs),
}

#[derive(Args, Debug)]
pub struct KmsRekeyStartArgs {
    /// Alias name of the server
    pub alias: String,

    /// Restrict the sweep to one or more buckets; sweeps all buckets when omitted
    #[arg(long = "bucket", value_name = "BUCKET")]
    pub buckets: Vec<String>,

    /// Restrict the sweep to object keys matching this prefix
    #[arg(long)]
    pub prefix: Option<String>,
}

#[derive(Debug, Serialize)]
struct KmsSuccessOutput<T> {
    schema_version: u8,
    #[serde(rename = "type")]
    output_type: &'static str,
    status: &'static str,
    data: T,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsStatusData<'a> {
    operation: &'static str,
    #[serde(flatten)]
    service: &'a KmsStatus,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsKeyListData<'a> {
    operation: &'static str,
    keys: &'a [KmsKey],
    pagination: KmsPagination<'a>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    unreadable_key_ids: &'a [String],
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsPagination<'a> {
    truncated: bool,
    continuation_token: Option<&'a str>,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsKeyStatusData<'a> {
    operation: &'static str,
    key: &'a KmsKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    impact: Option<&'a KmsKeyImpact>,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsKeyDeleteData<'a> {
    operation: &'static str,
    key_id: &'a str,
    deletion_date: Option<&'a str>,
    immediate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    impact: Option<&'a KmsKeyImpact>,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsKeyMutationData<'a> {
    operation: &'static str,
    key_id: &'a str,
    key: Option<&'a KmsKey>,
}

#[derive(Debug, Serialize)]
struct KmsLifecycleData<'a> {
    operation: &'a str,
    state: &'a KmsServiceState,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsClearCacheData<'a> {
    operation: &'static str,
    status: &'a str,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsBackupStatusData<'a> {
    operation: &'static str,
    #[serde(flatten)]
    status: &'a KmsBackupStatus,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsBackupCreateData<'a> {
    operation: &'static str,
    #[serde(flatten)]
    backup: &'a KmsBackupCreateResult,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsRestoreDryRunData<'a> {
    operation: &'static str,
    bundle: &'a str,
    restore_permitted: bool,
    #[serde(flatten)]
    result: &'a KmsRestoreDryRunResult,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsRestoreData<'a> {
    operation: &'static str,
    bundle: &'a str,
    #[serde(flatten)]
    result: &'a KmsRestoreResult,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsRestoreAbortData<'a> {
    operation: &'static str,
    #[serde(flatten)]
    result: &'a KmsRestoreAbortResult,
}

#[cfg(test)]
#[derive(Debug, Serialize)]
struct KmsRekeyData<'a> {
    operation: &'static str,
    #[serde(flatten)]
    job: &'a KmsRekeyStatus,
}

#[derive(Debug, Serialize)]
struct KmsRoundTripData<'a> {
    operation: &'static str,
    #[serde(flatten)]
    report: &'a KmsRoundTripReport,
}

#[derive(Debug, PartialEq, Eq)]
enum KmsRestorePlan {
    DryRun(KmsRestoreDryRunRequest),
    Execute(KmsRestoreRequest),
}

const MAX_KMS_CONFIG_BYTES: u64 = 1024 * 1024;

pub async fn execute(command: KmsCommands, formatter: &Formatter) -> ExitCode {
    match command {
        KmsCommands::Status(args) => execute_status(args, formatter).await,
        KmsCommands::Configure(args) => execute_configure(args, false, formatter).await,
        KmsCommands::Reconfigure(args) => execute_configure(args, true, formatter).await,
        KmsCommands::Reload(args) => execute_reload(args, formatter).await,
        KmsCommands::ClearCache(args) => execute_clear_cache(args, formatter).await,
        KmsCommands::Start(args) => execute_start(args, formatter).await,
        KmsCommands::Restart(args) => execute_disruptive_control(args, true, formatter).await,
        KmsCommands::Stop(args) => execute_disruptive_control(args, false, formatter).await,
        KmsCommands::Backup(command) => match command {
            KmsBackupCommands::Status(args) => execute_backup_status(args, formatter).await,
            KmsBackupCommands::Create(args) => execute_backup_create(args, formatter).await,
        },
        KmsCommands::Restore(args) => execute_restore(args, formatter).await,
        KmsCommands::Rekey(command) => match command {
            KmsRekeyCommands::Start(args) => execute_rekey_start(args, formatter).await,
            KmsRekeyCommands::Status(args) => execute_rekey_status(args, formatter).await,
            KmsRekeyCommands::Cancel(args) => execute_rekey_cancel(args, formatter).await,
        },
        KmsCommands::Roundtrip(args) => execute_roundtrip(args, formatter).await,
        KmsCommands::Key(command) => match command {
            KmsKeyCommands::List(args) => execute_key_list(args, formatter).await,
            KmsKeyCommands::Status(args) => execute_key_status(args, formatter).await,
            KmsKeyCommands::Create(args) => execute_key_create(args, formatter).await,
            KmsKeyCommands::Delete(args) => execute_key_delete(args, formatter).await,
            KmsKeyCommands::CancelDeletion(args) => {
                execute_key_cancel_deletion(args, formatter).await
            }
            KmsKeyCommands::Rotate(args) => {
                execute_key_lifecycle_mutation(
                    args,
                    "key_rotate",
                    "Failed to rotate KMS key",
                    formatter,
                )
                .await
            }
            KmsKeyCommands::Enable(args) => {
                execute_key_lifecycle_mutation(
                    args,
                    "key_enable",
                    "Failed to enable KMS key",
                    formatter,
                )
                .await
            }
            KmsKeyCommands::Disable(args) => {
                execute_key_lifecycle_mutation(
                    args,
                    "key_disable",
                    "Failed to disable KMS key",
                    formatter,
                )
                .await
            }
            KmsKeyCommands::SetDescription(args) => {
                execute_key_set_description(args, formatter).await
            }
            KmsKeyCommands::Tag(args) => execute_key_tag(args, formatter).await,
            KmsKeyCommands::Untag(args) => execute_key_untag(args, formatter).await,
        },
    }
}

async fn execute_roundtrip(args: KmsRoundtripArgs, formatter: &Formatter) -> ExitCode {
    let (bucket, explicit_key_id) = match validate_roundtrip_args(&args) {
        Ok(validated) => validated,
        Err(error) => {
            return emit_kms_error(
                "Refused to run KMS round-trip diagnostic",
                &error,
                false,
                formatter,
            );
        }
    };
    let alias = match get_admin_alias(&args.alias, formatter) {
        Ok(alias) => alias,
        Err(code) => return code,
    };
    let key_id = match explicit_key_id {
        Some(key_id) => key_id,
        None => {
            let admin = match AdminClient::new(&alias) {
                Ok(client) => client,
                Err(_) => {
                    return emit_kms_error(
                        "Failed to resolve the default KMS key",
                        &Error::General("Failed to create KMS administration client".to_string()),
                        false,
                        formatter,
                    );
                }
            };
            match admin.v5_kms_default_key().await {
                Ok(key) => key,
                Err(error) => {
                    return emit_kms_error(
                        "Failed to resolve the default KMS key",
                        &error,
                        false,
                        formatter,
                    );
                }
            }
        }
    };
    let store = match S3Client::new(alias).await {
        Ok(client) => client,
        Err(_) => {
            return emit_kms_error(
                "Failed to run KMS round-trip diagnostic",
                &Error::General("Failed to create KMS diagnostic storage client".to_string()),
                false,
                formatter,
            );
        }
    };
    execute_roundtrip_with_store(&bucket, &key_id, &store, formatter).await
}

async fn execute_roundtrip_with_store(
    bucket: &str,
    key_id: &str,
    store: &dyn KmsDiagnosticStore,
    formatter: &Formatter,
) -> ExitCode {
    match run_kms_round_trip(store, bucket, key_id).await {
        Ok(report) => {
            if formatter.is_json() {
                formatter.json(&KmsSuccessOutput {
                    schema_version: 3,
                    output_type: "kms",
                    status: "success",
                    data: KmsRoundTripData {
                        operation: "roundtrip",
                        report: &report,
                    },
                });
            } else {
                formatter.println(&format!(
                    "KMS round-trip passed for bucket {} with key {} in {} ms; cleanup passed",
                    formatter.sanitize_text(&report.bucket),
                    formatter.sanitize_text(&report.key_id),
                    report.timings.total_ms
                ));
            }
            ExitCode::Success
        }
        Err(error) => emit_kms_error(
            "KMS round-trip diagnostic failed",
            &error.into_core_error(),
            false,
            formatter,
        ),
    }
}

fn validate_roundtrip_args(args: &KmsRoundtripArgs) -> Result<(String, Option<String>)> {
    if !args.yes {
        return Err(Error::InvalidPath(
            "KMS round-trip diagnostic requires --yes".to_string(),
        ));
    }
    let bucket = validated_nonempty("KMS diagnostic bucket", &args.bucket)?;
    if bucket.contains('/') {
        return Err(Error::InvalidPath(
            "KMS diagnostic target must be a bucket, not an object path".to_string(),
        ));
    }
    let key_id = args
        .key_id
        .as_deref()
        .map(|value| validated_nonempty("KMS key id", value).map(str::to_string))
        .transpose()?;
    Ok((bucket.to_string(), key_id))
}

#[cfg(test)]
fn resolve_roundtrip_key_id(explicit_key_id: Option<String>, status: &KmsStatus) -> Result<String> {
    let key_id = explicit_key_id
        .or_else(|| {
            status
                .config
                .as_ref()
                .and_then(|config| config.default_key_id.clone())
        })
        .ok_or_else(|| {
            Error::NotFound(
                "No key id was provided and KMS has no configured default key".to_string(),
            )
        })?;
    Ok(validated_nonempty("KMS key id", &key_id)?.to_string())
}

async fn execute_status(args: KmsStatusArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_control("status").await, formatter)
}

#[cfg(test)]
async fn execute_status_with_api(api: &dyn KmsApi, formatter: &Formatter) -> ExitCode {
    match api.kms_status().await {
        Ok(status) => {
            if formatter.is_json() {
                formatter.json(&KmsSuccessOutput {
                    schema_version: 3,
                    output_type: "kms",
                    status: "success",
                    data: KmsStatusData {
                        operation: "status",
                        service: &status,
                    },
                });
            } else {
                print_status(&status, formatter);
            }
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to get KMS status", &error, true, formatter),
    }
}

async fn execute_configure(
    args: KmsConfigureArgs,
    reconfigure: bool,
    formatter: &Formatter,
) -> ExitCode {
    let request = match load_configuration(&args, reconfigure) {
        Ok(request) => request,
        Err(error) => {
            return emit_kms_error(
                if reconfigure {
                    "Failed to validate KMS reconfiguration"
                } else {
                    "Failed to validate KMS configuration"
                },
                &error,
                false,
                formatter,
            );
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let result = if reconfigure {
        client.kms_reconfigure(&request).await
    } else {
        client.kms_configure(&request).await
    };
    match result {
        Ok(state) => {
            emit_lifecycle_result(
                if reconfigure {
                    "reconfigure"
                } else {
                    "configure"
                },
                &state,
                formatter,
            );
            ExitCode::Success
        }
        Err(error) => emit_kms_error(
            if reconfigure {
                "Failed to reconfigure KMS"
            } else {
                "Failed to configure KMS"
            },
            &error,
            false,
            formatter,
        ),
    }
}

async fn execute_reload(args: KmsAliasArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let result = client.v5_kms_control("reload").await;
    if let Ok(receipt) = &result
        && receipt["done"] == true
        && receipt["metadata"]["state"] == "PARTIAL"
    {
        formatter.warning("KMS reloaded locally. Some nodes have not confirmed the reload.");
        if formatter.is_json() {
            formatter.json(receipt);
        } else {
            formatter.println(&format!("{receipt:#}"));
        }
        return ExitCode::Success;
    }
    super::emit_v5(result, formatter)
}

#[cfg(test)]
async fn execute_reload_with_api(api: &dyn KmsApi, formatter: &Formatter) -> ExitCode {
    match api.kms_reload().await {
        Ok(state) => {
            emit_lifecycle_result("reload", &state, formatter);
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to reload KMS", &error, false, formatter),
    }
}

async fn execute_clear_cache(args: KmsAliasArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_control("clearCache").await, formatter)
}

#[cfg(test)]
async fn execute_clear_cache_with_api(api: &dyn KmsApi, formatter: &Formatter) -> ExitCode {
    match api.kms_clear_cache().await {
        Ok(KmsClearCacheResult { status }) => {
            if formatter.is_json() {
                formatter.json(&KmsSuccessOutput {
                    schema_version: 3,
                    output_type: "kms",
                    status: "success",
                    data: KmsClearCacheData {
                        operation: "clear_cache",
                        status: &status,
                    },
                });
            } else {
                formatter.println("Cleared KMS cache");
            }
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to clear KMS cache", &error, false, formatter),
    }
}

async fn execute_start(args: KmsStartArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_control("start").await, formatter)
}

async fn execute_disruptive_control(
    args: KmsDisruptiveActionArgs,
    restart: bool,
    formatter: &Formatter,
) -> ExitCode {
    let operation = if restart { "restart" } else { "stop" };
    if !args.yes {
        return emit_kms_error(
            &format!("Refused to {operation} KMS"),
            &Error::InvalidPath(format!("KMS {operation} requires --yes")),
            false,
            formatter,
        );
    }
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_control(operation).await, formatter)
}

fn load_configuration(args: &KmsConfigureArgs, reconfigure: bool) -> Result<KmsConfigureRequest> {
    let bytes = if args.stdin {
        read_bounded_configuration(stdin().lock())?
    } else {
        let path = args.config_file.as_deref().ok_or_else(|| {
            Error::InvalidPath("Use --config-file or --stdin for KMS configuration".to_string())
        })?;
        open_protected_config(path).and_then(read_bounded_configuration)?
    };
    if bytes.is_empty() {
        return Err(Error::InvalidPath(
            "KMS configuration input cannot be empty".to_string(),
        ));
    }
    let request: KmsConfigureRequest = serde_json::from_slice(bytes.as_slice()).map_err(|_| {
        Error::InvalidPath(
            "KMS configuration must match a strict Local, VaultKV2, or VaultTransit JSON shape"
                .to_string(),
        )
    })?;
    request.validate(reconfigure)?;
    Ok(request)
}

fn open_protected_config(path: &Path) -> Result<File> {
    let path_metadata = std::fs::symlink_metadata(path)
        .map_err(|_| Error::InvalidPath("Failed to inspect KMS configuration file".to_string()))?;
    if path_metadata.file_type().is_symlink() || !path_metadata.is_file() {
        return Err(Error::InvalidPath(
            "KMS configuration input must be a regular file, not a symlink".to_string(),
        ));
    }
    let file = File::open(path)
        .map_err(|_| Error::InvalidPath("Failed to open KMS configuration file".to_string()))?;
    let file_metadata = file.metadata().map_err(|_| {
        Error::InvalidPath("Failed to inspect opened KMS configuration file".to_string())
    })?;
    if !file_metadata.is_file() {
        return Err(Error::InvalidPath(
            "KMS configuration input must remain a regular file while opening".to_string(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if path_metadata.dev() != file_metadata.dev() || path_metadata.ino() != file_metadata.ino()
        {
            return Err(Error::InvalidPath(
                "KMS configuration file changed while being opened".to_string(),
            ));
        }
        if file_metadata.permissions().mode() & 0o077 != 0 {
            return Err(Error::InvalidPath(
                "KMS configuration file cannot grant group or other permissions".to_string(),
            ));
        }
    }
    Ok(file)
}

fn read_bounded_configuration(reader: impl Read) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    reader
        .take(MAX_KMS_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::InvalidPath("Failed to read KMS configuration input".to_string()))?;
    if bytes.len() as u64 > MAX_KMS_CONFIG_BYTES {
        return Err(Error::InvalidPath(format!(
            "KMS configuration input exceeds the {} byte limit",
            MAX_KMS_CONFIG_BYTES
        )));
    }
    Ok(bytes)
}

fn emit_lifecycle_result(operation: &str, state: &KmsServiceState, formatter: &Formatter) {
    if formatter.is_json() {
        formatter.json(&KmsSuccessOutput {
            schema_version: 3,
            output_type: "kms",
            status: "success",
            data: KmsLifecycleData { operation, state },
        });
    } else {
        formatter.println(&format!(
            "KMS {operation} completed; state: {}",
            service_state_label(state)
        ));
    }
}

async fn execute_key_list(args: KmsKeyListArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(
        client.v5_kms_keys(args.limit, args.marker.as_deref()).await,
        formatter,
    )
}

#[cfg(test)]
async fn execute_key_list_with_api(
    limit: u32,
    marker: Option<&str>,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match api.kms_list_keys(limit, marker).await {
        Ok(page) => {
            if formatter.is_json() {
                formatter.json(&KmsSuccessOutput {
                    schema_version: 3,
                    output_type: "kms",
                    status: "success",
                    data: KmsKeyListData {
                        operation: "key_list",
                        keys: &page.keys,
                        pagination: KmsPagination {
                            truncated: page.truncated,
                            continuation_token: page.next_marker.as_deref(),
                        },
                        unreadable_key_ids: &page.unreadable_key_ids,
                    },
                });
            } else {
                print_key_page(&page, formatter);
            }
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to list KMS keys", &error, true, formatter),
    }
}

async fn execute_key_status(args: KmsKeyStatusArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(
        client.v5_kms_key(args.key_id.as_deref(), args.impact).await,
        formatter,
    )
}

#[cfg(test)]
async fn execute_key_status_with_api(
    key_id: Option<&str>,
    include_impact: bool,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match resolve_and_describe_key(key_id, include_impact, api).await {
        Ok(result) => {
            if formatter.is_json() {
                formatter.json(&KmsSuccessOutput {
                    schema_version: 3,
                    output_type: "kms",
                    status: "success",
                    data: KmsKeyStatusData {
                        operation: "key_status",
                        key: &result.key,
                        impact: result.impact.as_ref(),
                    },
                });
            } else {
                print_key_describe(&result, formatter);
            }
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to get KMS key status", &error, false, formatter),
    }
}

async fn execute_key_create(args: KmsKeyCreateArgs, formatter: &Formatter) -> ExitCode {
    let request = match build_create_request(&args) {
        Ok(request) => request,
        Err(error) => {
            return emit_kms_error("Failed to create KMS key", &error, false, formatter);
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_create(&request).await, formatter)
}

async fn execute_key_delete(args: KmsKeyDeleteArgs, formatter: &Formatter) -> ExitCode {
    let request = match build_delete_request(&args) {
        Ok(request) => request,
        Err(error) => {
            return emit_kms_error("Refused to delete KMS key", &error, false, formatter);
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_delete(&request).await, formatter)
}

#[cfg(test)]
async fn execute_key_delete_with_api(
    request: &KmsDeleteKeyRequest,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match api.kms_delete_key(request).await {
        Ok(result) => {
            emit_key_delete_result(&result, formatter);
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to delete KMS key", &error, false, formatter),
    }
}

async fn execute_key_cancel_deletion(
    args: KmsKeyCancelDeletionArgs,
    formatter: &Formatter,
) -> ExitCode {
    let key_id = match validated_nonempty("KMS key id", &args.key_id) {
        Ok(key_id) => key_id,
        Err(error) => {
            return emit_kms_error(
                "Failed to cancel KMS key deletion",
                &error,
                false,
                formatter,
            );
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(
        client
            .v5_kms_key_action(key_id, "cancelDeletion", serde_json::json!({}))
            .await,
        formatter,
    )
}

async fn execute_key_lifecycle_mutation(
    args: KmsKeyTargetArgs,
    operation: &'static str,

    error_context: &str,
    formatter: &Formatter,
) -> ExitCode {
    let key_id = match validated_nonempty("KMS key id", &args.key_id) {
        Ok(key_id) => key_id,
        Err(error) => return emit_kms_error(error_context, &error, false, formatter),
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(
        client
            .v5_kms_key_action(key_id, operation, serde_json::json!({}))
            .await,
        formatter,
    )
}

#[cfg(test)]
async fn execute_key_lifecycle_mutation_with_api(
    key_id: &str,
    operation: &'static str,
    human_prefix: &str,
    error_context: &str,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    let result = match operation {
        "key_rotate" => api.kms_rotate_key(key_id).await,
        "key_enable" => api.kms_enable_key(key_id).await,
        "key_disable" => api.kms_disable_key(key_id).await,
        _ => Err(Error::General("Unsupported KMS key operation".to_string())),
    };
    match result {
        Ok(mutation) => {
            emit_key_mutation_result(operation, human_prefix, &mutation, formatter);
            ExitCode::Success
        }
        Err(error) => emit_kms_error(error_context, &error, false, formatter),
    }
}

async fn execute_key_set_description(
    args: KmsKeySetDescriptionArgs,
    formatter: &Formatter,
) -> ExitCode {
    let request = match build_set_description_request(&args) {
        Ok(request) => request,
        Err(error) => {
            return emit_kms_error(
                "Failed to update KMS key description",
                &error,
                false,
                formatter,
            );
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(
        client
            .v5_kms_key_action(
                &request.key_id,
                "description",
                serde_json::json!({"description":request.description}),
            )
            .await,
        formatter,
    )
}

#[cfg(test)]
async fn execute_key_set_description_with_api(
    request: &KmsUpdateKeyDescriptionRequest,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match api.kms_update_key_description(request).await {
        Ok(mutation) => {
            let prefix = if request.description.is_empty() {
                "Cleared description for KMS key"
            } else {
                "Updated description for KMS key"
            };
            emit_key_mutation_result("key_set_description", prefix, &mutation, formatter);
            ExitCode::Success
        }
        Err(error) => emit_kms_error(
            "Failed to update KMS key description",
            &error,
            false,
            formatter,
        ),
    }
}

async fn execute_key_tag(args: KmsKeyTagArgs, formatter: &Formatter) -> ExitCode {
    let request = match build_tag_request(&args) {
        Ok(request) => request,
        Err(error) => {
            return emit_kms_error("Failed to tag KMS key", &error, false, formatter);
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_tag(&request).await, formatter)
}

#[cfg(test)]
async fn execute_key_tag_with_api(
    request: &KmsTagKeyRequest,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match api.kms_tag_key(request).await {
        Ok(mutation) => {
            emit_key_mutation_result("key_tag", "Updated tags for KMS key", &mutation, formatter);
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to tag KMS key", &error, false, formatter),
    }
}

async fn execute_key_untag(args: KmsKeyUntagArgs, formatter: &Formatter) -> ExitCode {
    let request = match build_untag_request(&args) {
        Ok(request) => request,
        Err(error) => {
            return emit_kms_error("Failed to untag KMS key", &error, false, formatter);
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(
        client
            .v5_kms_key_action(
                &request.key_id,
                "removeTags",
                serde_json::json!({"tagKeys":request.tag_keys}),
            )
            .await,
        formatter,
    )
}

#[cfg(test)]
async fn execute_key_untag_with_api(
    request: &KmsUntagKeyRequest,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match api.kms_untag_key(request).await {
        Ok(mutation) => {
            emit_key_mutation_result(
                "key_untag",
                "Removed tags from KMS key",
                &mutation,
                formatter,
            );
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to untag KMS key", &error, false, formatter),
    }
}

async fn execute_backup_status(args: KmsBackupStatusArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let result = if args.artifact {
        client.v5_kms_control("backupStatus").await
    } else {
        client.v5_kms_local_backup_status().await
    };
    super::emit_v5(result, formatter)
}

#[cfg(test)]
async fn execute_backup_status_with_api(api: &dyn KmsApi, formatter: &Formatter) -> ExitCode {
    match api.kms_backup_status().await {
        Ok(status) => {
            if formatter.is_json() {
                formatter.json(&KmsSuccessOutput {
                    schema_version: 3,
                    output_type: "kms",
                    status: "success",
                    data: KmsBackupStatusData {
                        operation: "backup_status",
                        status: &status,
                    },
                });
            } else {
                print_backup_status(&status, formatter);
            }
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to get KMS backup status", &error, false, formatter),
    }
}

async fn execute_backup_create(args: KmsBackupCreateArgs, formatter: &Formatter) -> ExitCode {
    let request = match build_backup_create_request(&args) {
        Ok(request) => request,
        Err(error) => {
            return emit_kms_error("Failed to create KMS backup", &error, false, formatter);
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let result = if args.artifact {
        client.v5_kms_backup(&request).await
    } else {
        client
            .v5_kms_local_backup(&request, args.request_id.as_deref())
            .await
    };
    super::emit_v5(result, formatter)
}

#[cfg(test)]
async fn execute_backup_create_with_api(
    request: &KmsBackupCreateRequest,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match api.kms_backup_create(request).await {
        Ok(backup) => {
            if formatter.is_json() {
                formatter.json(&KmsSuccessOutput {
                    schema_version: 3,
                    output_type: "kms",
                    status: "success",
                    data: KmsBackupCreateData {
                        operation: "backup_create",
                        backup: &backup,
                    },
                });
            } else {
                print_backup_created(&backup, formatter);
            }
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to create KMS backup", &error, false, formatter),
    }
}

async fn execute_restore(args: KmsRestoreArgs, formatter: &Formatter) -> ExitCode {
    if let Some(KmsRestoreCommands::Abort(abort_args)) = args.command {
        return execute_restore_abort(abort_args, formatter).await;
    }
    let alias = match args
        .alias
        .as_deref()
        .ok_or_else(|| Error::InvalidPath("KMS restore requires a server alias".to_string()))
        .and_then(|value| validated_nonempty("KMS server alias", value))
    {
        Ok(alias) => alias.to_string(),
        Err(error) => {
            return emit_kms_error("Refused to run KMS restore", &error, false, formatter);
        }
    };
    let plan = match build_restore_plan(&args) {
        Ok(plan) => plan,
        Err(error) => {
            return emit_kms_error("Refused to run KMS restore", &error, false, formatter);
        }
    };
    let client = match get_admin_client(&alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };

    let (bundle, generation, apply) = match &plan {
        KmsRestorePlan::DryRun(r) => (r.bundle.as_str(), r.observed_generation, None),
        KmsRestorePlan::Execute(r) => (r.bundle.as_str(), r.observed_generation, Some(r)),
    };
    let result = client
        .v5_kms_restore_with_ids(
            bundle,
            generation,
            apply,
            args.local,
            args.request_id.as_deref(),
            args.plan_id.as_deref(),
        )
        .await;
    super::emit_v5(result, formatter)
}

#[cfg(test)]
async fn execute_restore_plan_with_api(
    plan: &KmsRestorePlan,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match plan {
        KmsRestorePlan::DryRun(request) => match api.kms_restore_dry_run(request).await {
            Ok(result) => {
                if formatter.is_json() {
                    formatter.json(&KmsSuccessOutput {
                        schema_version: 3,
                        output_type: "kms",
                        status: "success",
                        data: KmsRestoreDryRunData {
                            operation: "restore_dry_run",
                            bundle: &request.bundle,
                            restore_permitted: result.report.restore_permitted(),
                            result: &result,
                        },
                    });
                } else {
                    print_restore_dry_run(&request.bundle, &result, formatter);
                }
                ExitCode::Success
            }
            Err(error) => emit_kms_error(
                "Failed to run KMS restore dry-run",
                &error,
                false,
                formatter,
            ),
        },
        KmsRestorePlan::Execute(request) => match api.kms_restore(request).await {
            Ok(result) => {
                if formatter.is_json() {
                    formatter.json(&KmsSuccessOutput {
                        schema_version: 3,
                        output_type: "kms",
                        status: "success",
                        data: KmsRestoreData {
                            operation: "restore",
                            bundle: &request.bundle,
                            result: &result,
                        },
                    });
                } else {
                    print_restore_result(&result, formatter);
                }
                ExitCode::Success
            }
            Err(error) => emit_kms_error("Failed to restore KMS backup", &error, false, formatter),
        },
    }
}

async fn execute_restore_abort(args: KmsRestoreAbortArgs, formatter: &Formatter) -> ExitCode {
    let request = match build_restore_abort_request(&args) {
        Ok(request) => request,
        Err(error) => {
            return emit_kms_error("Refused to abort KMS restore", &error, false, formatter);
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let result = match args.operation.as_deref() {
        Some(operation) => client.v5_kms_abort(operation, &request).await,
        None => {
            client
                .v5_kms_local_abort(&request, args.request_id.as_deref())
                .await
        }
    };
    super::emit_v5(result, formatter)
}

#[cfg(test)]
async fn execute_restore_abort_with_api(
    request: &KmsRestoreAbortRequest,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match api.kms_restore_abort(request).await {
        Ok(result) => {
            if formatter.is_json() {
                formatter.json(&KmsSuccessOutput {
                    schema_version: 3,
                    output_type: "kms",
                    status: "success",
                    data: KmsRestoreAbortData {
                        operation: "restore_abort",
                        result: &result,
                    },
                });
            } else {
                print_restore_abort_result(&result, formatter);
            }
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to abort KMS restore", &error, false, formatter),
    }
}

async fn execute_rekey_start(args: KmsRekeyStartArgs, formatter: &Formatter) -> ExitCode {
    let request = match build_rekey_start_request(&args) {
        Ok(request) => request,
        Err(error) => {
            return emit_kms_error("Failed to start KMS rekey sweep", &error, false, formatter);
        }
    };
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_rekey(&request).await, formatter)
}

#[cfg(test)]
async fn execute_rekey_start_with_api(
    request: &KmsRekeyStartRequest,
    api: &dyn KmsApi,
    formatter: &Formatter,
) -> ExitCode {
    match api.kms_rekey_start(request).await {
        Ok(job) => {
            emit_rekey_result("rekey_start", "start", &job, formatter);
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to start KMS rekey sweep", &error, false, formatter),
    }
}

async fn execute_rekey_status(args: KmsAliasArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_control("rekeyStatus").await, formatter)
}

#[cfg(test)]
async fn execute_rekey_status_with_api(api: &dyn KmsApi, formatter: &Formatter) -> ExitCode {
    match api.kms_rekey_status().await {
        Ok(job) => {
            emit_rekey_result("rekey_status", "status", &job, formatter);
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to get KMS rekey status", &error, false, formatter),
    }
}

async fn execute_rekey_cancel(args: KmsAliasArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_kms_control("rekeyCancel").await, formatter)
}

#[cfg(test)]
async fn execute_rekey_cancel_with_api(api: &dyn KmsApi, formatter: &Formatter) -> ExitCode {
    match api.kms_rekey_cancel().await {
        Ok(job) => {
            emit_rekey_result("rekey_cancel", "cancel", &job, formatter);
            ExitCode::Success
        }
        Err(error) => emit_kms_error("Failed to cancel KMS rekey sweep", &error, false, formatter),
    }
}

fn build_create_request(args: &KmsKeyCreateArgs) -> Result<KmsCreateKeyRequest> {
    let name = args
        .name
        .as_deref()
        .map(|name| validated_nonempty("KMS key name", name).map(str::to_string))
        .transpose()?;
    let description = args
        .description
        .as_deref()
        .map(|description| validated_text("KMS key description", description).map(str::to_string))
        .transpose()?;
    let tags = parse_tag_entries(args.tags.iter().map(String::as_str), false)?;
    Ok(KmsCreateKeyRequest {
        name,
        description,
        tags,
    })
}

fn parse_tag_entries<'a>(
    entries: impl Iterator<Item = &'a str>,
    require_nonempty: bool,
) -> Result<BTreeMap<String, String>> {
    let mut tags = BTreeMap::new();
    for tag in entries {
        let (key, value) = tag
            .split_once('=')
            .ok_or_else(|| Error::InvalidPath("KMS tags must use KEY=VALUE syntax".to_string()))?;
        let key = validated_nonempty("KMS tag key", key)?;
        let value = validated_text("KMS tag value", value)?;
        if key == "name" {
            return Err(Error::InvalidPath(
                "The KMS tag key 'name' is reserved and cannot be set as a metadata tag"
                    .to_string(),
            ));
        }
        if tags.insert(key.to_string(), value.to_string()).is_some() {
            return Err(Error::InvalidPath(format!("Duplicate KMS tag key: {key}")));
        }
    }
    if require_nonempty && tags.is_empty() {
        return Err(Error::InvalidPath(
            "At least one KEY=VALUE tag is required".to_string(),
        ));
    }
    Ok(tags)
}

fn build_set_description_request(
    args: &KmsKeySetDescriptionArgs,
) -> Result<KmsUpdateKeyDescriptionRequest> {
    let key_id = validated_nonempty("KMS key id", &args.key_id)?;
    let description = if args.clear {
        String::new()
    } else if let Some(text) = args
        .description_flag
        .as_deref()
        .or(args.description.as_deref())
    {
        validated_text("KMS key description", text)?.to_string()
    } else {
        return Err(Error::InvalidPath(
            "KMS key set-description requires a description (--description TEXT) or --clear"
                .to_string(),
        ));
    };
    let request = KmsUpdateKeyDescriptionRequest {
        key_id: key_id.to_string(),
        description,
    };
    request.validate()?;
    Ok(request)
}

fn build_tag_request(args: &KmsKeyTagArgs) -> Result<KmsTagKeyRequest> {
    let key_id = validated_nonempty("KMS key id", &args.key_id)?;
    let tags = parse_tag_entries(
        args.tag_flags
            .iter()
            .chain(args.tags.iter())
            .map(String::as_str),
        true,
    )?;
    let request = KmsTagKeyRequest {
        key_id: key_id.to_string(),
        tags,
    };
    request.validate()?;
    Ok(request)
}

fn build_untag_request(args: &KmsKeyUntagArgs) -> Result<KmsUntagKeyRequest> {
    let key_id = validated_nonempty("KMS key id", &args.key_id)?;
    let mut tag_keys = Vec::new();
    for raw_key in args.tag_key_flags.iter().chain(args.tag_keys.iter()) {
        let key = validated_nonempty("KMS tag key", raw_key)?;
        if key == "name" {
            return Err(Error::InvalidPath(
                "The KMS tag key 'name' identifies the key and cannot be removed".to_string(),
            ));
        }
        if tag_keys.iter().any(|existing| existing == key) {
            return Err(Error::InvalidPath(format!("Duplicate KMS tag key: {key}")));
        }
        tag_keys.push(key.to_string());
    }
    if tag_keys.is_empty() {
        return Err(Error::InvalidPath(
            "At least one KMS tag key is required".to_string(),
        ));
    }
    let request = KmsUntagKeyRequest {
        key_id: key_id.to_string(),
        tag_keys,
    };
    request.validate()?;
    Ok(request)
}

fn build_delete_request(args: &KmsKeyDeleteArgs) -> Result<KmsDeleteKeyRequest> {
    let key_id = validated_nonempty("KMS key id", &args.key_id)?;
    if !args.yes {
        return Err(Error::InvalidPath(
            "KMS key deletion requires --yes".to_string(),
        ));
    }
    let confirm_key_id = if args.immediate {
        if let Some(confirmed) = args.confirm_key_id.as_deref() {
            let confirmed = validated_nonempty("Confirmed KMS key id", confirmed)?;
            if confirmed != key_id {
                return Err(Error::InvalidPath(
                    "Immediate KMS key deletion requires --confirm-key-id to match the target key id"
                        .to_string(),
                ));
            }
            Some(confirmed.to_string())
        } else if args.confirm_immediate {
            Some(key_id.to_string())
        } else {
            return Err(Error::InvalidPath(
                "Immediate KMS key deletion requires --confirm-key-id <KEY_ID> or --confirm-immediate"
                    .to_string(),
            ));
        }
    } else {
        None
    };
    let request = KmsDeleteKeyRequest {
        key_id: key_id.to_string(),
        pending_window_in_days: (!args.immediate).then_some(args.pending_window_days.unwrap_or(7)),
        force_immediate: args.immediate,
        confirm_key_id,
    };
    request.validate()?;
    Ok(request)
}

fn build_backup_create_request(args: &KmsBackupCreateArgs) -> Result<KmsBackupCreateRequest> {
    let backup_id = args
        .backup_id
        .as_deref()
        .map(|id| validate_kms_bundle_name(id.trim()).map(str::to_string))
        .transpose()?;
    let request = KmsBackupCreateRequest { backup_id };
    request.validate()?;
    Ok(request)
}

fn build_restore_plan(args: &KmsRestoreArgs) -> Result<KmsRestorePlan> {
    let raw_bundle = args
        .bundle
        .as_deref()
        .ok_or_else(|| Error::InvalidPath("KMS restore requires a bundle name".to_string()))?;
    let bundle = validate_kms_bundle_name(raw_bundle.trim())?.to_string();

    let wants_execution =
        args.execute || args.confirm_backup_id.is_some() || args.confirm_conflict_policy.is_some();
    if args.dry_run && wants_execution {
        return Err(Error::InvalidPath(
            "--dry-run cannot be combined with destructive KMS restore confirmation flags"
                .to_string(),
        ));
    }
    if !wants_execution {
        let request = KmsRestoreDryRunRequest {
            bundle,
            observed_generation: args.observed_generation,
        };
        request.validate()?;
        return Ok(KmsRestorePlan::DryRun(request));
    }

    let confirm_backup_id = args
        .confirm_backup_id
        .as_deref()
        .ok_or_else(|| {
            Error::InvalidPath(
                "Destructive KMS restore requires both --confirm-backup-id and --confirm-conflict-policy"
                    .to_string(),
            )
        })
        .and_then(|value| validated_text("Confirmed backup id", value))?
        .to_string();
    let policy_raw = args.confirm_conflict_policy.as_deref().ok_or_else(|| {
        Error::InvalidPath(
            "Destructive KMS restore requires both --confirm-backup-id and --confirm-conflict-policy"
                .to_string(),
        )
    })?;
    let confirm_conflict_policy = parse_restore_conflict_policy(policy_raw)?;

    let request = KmsRestoreRequest {
        bundle,
        observed_generation: args.observed_generation,
        confirm_backup_id,
        confirm_conflict_policy,
    };
    request.validate()?;
    Ok(KmsRestorePlan::Execute(request))
}

fn parse_restore_conflict_policy(raw: &str) -> Result<KmsRestoreConflictPolicy> {
    match raw.trim() {
        "restore-into-empty-target" => Ok(KmsRestoreConflictPolicy::RestoreIntoEmptyTarget),
        "fail" => Err(Error::InvalidPath(
            "Destructive KMS restore requires a writing conflict policy (restore-into-empty-target); omit confirmation flags for a dry-run"
                .to_string(),
        )),
        _ => Err(Error::InvalidPath(
            "Invalid --confirm-conflict-policy; expected restore-into-empty-target".to_string(),
        )),
    }
}

fn build_restore_abort_request(args: &KmsRestoreAbortArgs) -> Result<KmsRestoreAbortRequest> {
    let confirm_target_key_dir = args
        .confirm_target_key_dir
        .as_deref()
        .ok_or_else(|| {
            Error::InvalidPath("KMS restore abort requires --confirm-target-key-dir".to_string())
        })
        .and_then(|value| validated_text("Confirmed target key directory", value))?
        .to_string();
    let request = KmsRestoreAbortRequest {
        confirm_target_key_dir,
    };
    request.validate()?;
    Ok(request)
}

fn build_rekey_start_request(args: &KmsRekeyStartArgs) -> Result<KmsRekeyStartRequest> {
    let mut buckets = Vec::new();
    for raw_bucket in &args.buckets {
        let bucket = validated_nonempty("KMS rekey bucket", raw_bucket)?;
        if bucket.contains('/') {
            return Err(Error::InvalidPath(
                "KMS rekey bucket must be a bucket name, not an object path".to_string(),
            ));
        }
        if !buckets.iter().any(|existing| existing == bucket) {
            buckets.push(bucket.to_string());
        }
    }
    let prefix = args
        .prefix
        .as_deref()
        .map(|value| validated_text("KMS rekey prefix", value).map(str::to_string))
        .transpose()?;
    let request = KmsRekeyStartRequest { buckets, prefix };
    request.validate()?;
    Ok(request)
}

fn validated_nonempty<'a>(label: &str, value: &'a str) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() {
        return Err(Error::InvalidPath(format!("{label} cannot be empty")));
    }
    validated_text(label, value)
}

fn validated_text<'a>(label: &str, value: &'a str) -> Result<&'a str> {
    if value.chars().any(char::is_control) {
        return Err(Error::InvalidPath(format!(
            "{label} cannot contain control characters"
        )));
    }
    Ok(value)
}

#[cfg(test)]
fn emit_key_delete_result(result: &KmsDeleteKeyResult, formatter: &Formatter) {
    if formatter.is_json() {
        formatter.json(&KmsSuccessOutput {
            schema_version: 3,
            output_type: "kms",
            status: "success",
            data: KmsKeyDeleteData {
                operation: "key_delete",
                key_id: &result.key_id,
                deletion_date: result.deletion_date.as_deref(),
                immediate: result.immediate,
                impact: result.impact.as_ref(),
            },
        });
    } else {
        if result.immediate {
            formatter.println(&format!(
                "Deleted KMS key {} immediately",
                formatter.sanitize_text(&result.key_id)
            ));
        } else {
            formatter.println(&format!(
                "Scheduled deletion for KMS key {} at {}",
                formatter.sanitize_text(&result.key_id),
                formatter
                    .sanitize_text(result.deletion_date.as_deref().unwrap_or("server default"))
            ));
        }
        if let Some(impact) = &result.impact
            && !impact.references.is_empty()
        {
            print_key_impact(impact, formatter);
        }
    }
}

#[cfg(test)]
fn emit_key_mutation_result(
    operation: &'static str,
    human_prefix: &str,
    result: &KmsKeyMutationResult,
    formatter: &Formatter,
) {
    if formatter.is_json() {
        formatter.json(&KmsSuccessOutput {
            schema_version: 3,
            output_type: "kms",
            status: "success",
            data: KmsKeyMutationData {
                operation,
                key_id: &result.key_id,
                key: result.key.as_ref(),
            },
        });
    } else {
        formatter.println(&format!(
            "{human_prefix} {}",
            formatter.sanitize_text(&result.key_id)
        ));
    }
}

#[cfg(test)]
fn emit_rekey_result(
    operation: &'static str,
    human_operation: &str,
    job: &KmsRekeyStatus,
    formatter: &Formatter,
) {
    if formatter.is_json() {
        formatter.json(&KmsSuccessOutput {
            schema_version: 3,
            output_type: "kms",
            status: "success",
            data: KmsRekeyData { operation, job },
        });
    } else {
        print_rekey_status(human_operation, job, formatter);
    }
}

#[cfg(test)]
async fn resolve_and_describe_key(
    key_id: Option<&str>,
    include_impact: bool,
    api: &dyn KmsApi,
) -> Result<KmsDescribeKeyResult> {
    let resolved = match key_id.map(str::trim).filter(|key_id| !key_id.is_empty()) {
        Some(key_id) => validated_nonempty("KMS key id", key_id)?.to_string(),
        None => api
            .kms_service_status()
            .await?
            .config
            .and_then(|config| config.default_key_id)
            .filter(|key_id| !key_id.trim().is_empty())
            .ok_or_else(|| {
                Error::NotFound(
                    "No key id was provided and KMS has no configured default key".to_string(),
                )
            })?,
    };
    api.kms_describe_key_with_impact(&resolved, include_impact)
        .await
}

fn emit_kms_error(
    context: &str,
    error: &Error,
    missing_route_is_unsupported: bool,
    formatter: &Formatter,
) -> ExitCode {
    if missing_route_is_unsupported && matches!(error, Error::NotFound(_)) {
        return emit_observability_error(
            "kms",
            "admin.kms",
            context,
            &Error::UnsupportedFeature(
                "The RustFS KMS administration route is unavailable".to_string(),
            ),
            formatter,
        );
    }
    emit_observability_error("kms", "admin.kms", context, error, formatter)
}
