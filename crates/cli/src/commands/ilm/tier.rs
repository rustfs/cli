//! ilm tier command - Manage remote storage tiers
//!
//! Add, edit, list, inspect, and remove remote storage tiers used by lifecycle transition rules.

use clap::{Args, Subcommand};
use comfy_table::{ContentArrangement, Table};
use rc_core::admin::recovery::validate_recovery_uuid;
use rc_core::admin::{AdminApi, TierConfig, TierCreds, TierType};
use serde::{Deserialize, Serialize};

use crate::exit_code::ExitCode;
use crate::output::{Formatter, OutputConfig};

use super::super::admin::get_admin_client;

#[derive(Subcommand, Debug)]
pub enum TierCommands {
    /// Add a new remote storage tier
    Add(AddTierArgs),

    /// Edit tier credentials
    Edit(EditTierArgs),

    /// List configured storage tiers
    List(AliasArg),

    /// Show tier statistics
    Info(TierNameArg),

    /// Remove a storage tier
    Remove(RemoveTierArgs),

    /// Inspect the active tier mutation or a specific mutation
    Status(TierStatusArgs),

    /// Request cancellation of a specific tier mutation
    Cancel(CancelTierMutationArgs),
}

#[derive(Args, Debug)]
pub struct AliasArg {
    /// Alias name
    pub alias: String,
}

#[derive(Args, Debug)]
pub struct AddTierArgs {
    /// Tier type (s3, rustfs, minio, aliyun, tencent, huaweicloud, azure, gcs, r2)
    pub tier_type: String,

    /// Tier name (uppercase identifier, e.g. WARM, COLD)
    pub tier_name: String,

    /// Alias name
    pub alias: String,

    /// Remote endpoint URL
    #[arg(long)]
    pub endpoint: String,

    /// Access key for the remote backend
    #[arg(long)]
    pub access_key: String,

    /// Secret key for the remote backend
    #[arg(long)]
    pub secret_key: String,

    /// Target bucket on the remote backend
    #[arg(long)]
    pub bucket: String,

    /// Object key prefix on the remote bucket
    #[arg(long, default_value = "")]
    pub prefix: String,

    /// Region of the remote backend
    #[arg(long, default_value = "")]
    pub region: String,

    /// Storage class on the remote backend (for S3/Azure/GCS tiers)
    #[arg(long, default_value = "")]
    pub storage_class: String,
}

#[derive(Args, Debug)]
pub struct EditTierArgs {
    /// Tier name to update
    pub tier_name: String,

    /// Alias name
    pub alias: String,

    /// New access key
    #[arg(long)]
    pub access_key: String,

    /// New secret key
    #[arg(long)]
    pub secret_key: String,
}

#[derive(Args, Debug)]
pub struct TierNameArg {
    /// Tier name to inspect
    pub tier_name: String,

    /// Alias name
    pub alias: String,
}

#[derive(Args, Debug)]
pub struct RemoveTierArgs {
    /// Tier name to remove
    pub tier_name: String,

    /// Alias name
    pub alias: String,

    /// Allow a lifecycle rule to reference the removed tier. Stored versions still block deletion.
    #[arg(long)]
    pub force: bool,
}

#[derive(Args, Debug)]
pub struct TierStatusArgs {
    #[command(flatten)]
    pub target: TierNameArg,

    /// Inspect this mutation UUID instead of the active mutation
    #[arg(long, value_parser = parse_tier_mutation_id)]
    pub mutation_id: Option<String>,
}

#[derive(Args, Debug)]
pub struct CancelTierMutationArgs {
    #[command(flatten)]
    pub target: TierNameArg,

    /// Cancel this exact mutation UUID
    #[arg(long, value_parser = parse_tier_mutation_id)]
    pub mutation_id: String,
}

fn parse_tier_mutation_id(value: &str) -> Result<String, String> {
    validate_recovery_uuid(value).map_err(|error| error.to_string())?;
    Ok(value.to_string())
}

#[derive(Debug, Serialize)]
struct TierListOutput {
    tiers: Vec<TierConfig>,
}

#[derive(Debug, Serialize)]
struct TierOperationOutput {
    tier_name: String,
    action: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TierStatsCounters {
    #[serde(alias = "total_size")]
    total_size: u64,
    #[serde(alias = "num_objects")]
    num_objects: u64,
    #[serde(alias = "num_versions", skip_serializing_if = "Option::is_none")]
    num_versions: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TierInventoryStatus {
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TierActivityStatus {
    status: String,
    nodes_reporting: usize,
    nodes_expected: usize,
    #[serde(default)]
    unavailable_nodes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TierInfoV2Entry {
    name: String,
    #[serde(default)]
    inventory: Option<TierStatsCounters>,
    transitions_last24h: TierStatsCounters,
    #[serde(default)]
    transitions_updated_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TierStatsV2Payload {
    contract_version: u32,
    inventory: TierInventoryStatus,
    activity: TierActivityStatus,
    tiers: Vec<TierInfoV2Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TierInfoStats {
    contract_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    inventory_status: Option<TierInventoryStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    inventory: Option<TierStatsCounters>,
    #[serde(skip_serializing_if = "Option::is_none")]
    activity_status: Option<TierActivityStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transitions_last24h: Option<TierStatsCounters>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transitions_updated_at: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TierInfoOutput {
    tier_name: String,
    config: TierConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    stats: Option<TierInfoStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stats_error: Option<String>,
}

/// Execute a tier subcommand
pub async fn execute(cmd: TierCommands, output_config: OutputConfig) -> ExitCode {
    match cmd {
        TierCommands::Add(args) => execute_add(args, output_config).await,
        TierCommands::Edit(args) => execute_edit(args, output_config).await,
        TierCommands::List(args) => execute_list(args, output_config).await,
        TierCommands::Info(args) => execute_info(args, output_config).await,
        TierCommands::Remove(args) => execute_remove(args, output_config).await,
        TierCommands::Status(args) => execute_tier_status(args, output_config).await,
        TierCommands::Cancel(args) => execute_tier_cancel(args, output_config).await,
    }
}

async fn execute_add(args: AddTierArgs, output_config: OutputConfig) -> ExitCode {
    let formatter = Formatter::new(output_config);

    if args.tier_name != args.tier_name.to_uppercase() {
        formatter.error("Tier names must be uppercase");
        return ExitCode::UsageError;
    }
    if matches!(args.tier_name.as_str(), "STANDARD" | "REDUCED_REDUNDANCY") {
        formatter.error("This tier name is reserved for a storage class");
        return ExitCode::UsageError;
    }

    let tier_type: TierType = match args.tier_type.parse() {
        Ok(tt) => tt,
        Err(error) => {
            formatter.error(&error);
            return ExitCode::UsageError;
        }
    };

    let client = match get_admin_client(&args.alias, &formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };

    let config = build_tier_config(&TierConfigParams {
        tier_type,
        name: &args.tier_name,
        endpoint: &args.endpoint,
        access_key: &args.access_key,
        secret_key: &args.secret_key,
        bucket: &args.bucket,
        prefix: &args.prefix,
        region: &args.region,
        storage_class: &args.storage_class,
    });

    match client.add_tier(config).await {
        Ok(()) => {
            if formatter.is_json() {
                formatter.json(&TierOperationOutput {
                    tier_name: args.tier_name,
                    action: "added".to_string(),
                });
            } else {
                formatter.success(&format!(
                    "Tier '{}' ({}) added successfully.",
                    args.tier_name, tier_type
                ));
            }
            ExitCode::Success
        }
        Err(error) => {
            formatter.error(&format!("Failed to add tier: {error}"));
            ExitCode::GeneralError
        }
    }
}

async fn execute_edit(args: EditTierArgs, output_config: OutputConfig) -> ExitCode {
    let formatter = Formatter::new(output_config);

    let client = match get_admin_client(&args.alias, &formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };

    let creds = TierCreds {
        access_key: args.access_key,
        secret_key: args.secret_key,
    };

    match client.edit_tier(&args.tier_name, creds).await {
        Ok(()) => {
            if formatter.is_json() {
                formatter.json(&TierOperationOutput {
                    tier_name: args.tier_name,
                    action: "edited".to_string(),
                });
            } else {
                formatter.success(&format!(
                    "Tier '{}' credentials updated successfully.",
                    args.tier_name
                ));
            }
            ExitCode::Success
        }
        Err(error) => {
            formatter.error(&format!("Failed to edit tier: {error}"));
            ExitCode::GeneralError
        }
    }
}

async fn execute_list(args: AliasArg, output_config: OutputConfig) -> ExitCode {
    let formatter = Formatter::new(output_config);

    let client = match get_admin_client(&args.alias, &formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };

    let tiers = match client.list_tiers().await {
        Ok(tiers) => tiers,
        Err(error) => {
            formatter.error(&format!("Failed to list tiers: {error}"));
            return ExitCode::GeneralError;
        }
    };

    if formatter.is_json() {
        formatter.json(&TierListOutput { tiers });
        return ExitCode::Success;
    }

    if tiers.is_empty() {
        formatter.println("No storage tiers configured.");
        return ExitCode::Success;
    }

    let mut table = Table::new();
    table.set_content_arrangement(ContentArrangement::Dynamic);
    table.set_header(vec![
        "Name", "Type", "Endpoint", "Bucket", "Prefix", "Region",
    ]);

    for tier in &tiers {
        table.add_row(vec![
            tier.tier_name(),
            &tier.tier_type.to_string(),
            tier.endpoint(),
            tier.bucket(),
            tier.prefix(),
            tier.region(),
        ]);
    }

    formatter.println(&table.to_string());
    ExitCode::Success
}

async fn execute_info(args: TierNameArg, output_config: OutputConfig) -> ExitCode {
    let formatter = Formatter::new(output_config);

    let client = match get_admin_client(&args.alias, &formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };

    let tiers = match client.list_tiers().await {
        Ok(tiers) => tiers,
        Err(error) => {
            formatter.error(&format!("Failed to list tiers: {error}"));
            return ExitCode::GeneralError;
        }
    };

    let Some(config) = find_tier_config(&tiers, &args.tier_name).cloned() else {
        formatter.error(&format!("Tier '{}' not found", args.tier_name));
        return ExitCode::NotFound;
    };

    let tier_name = config.tier_name().to_string();
    let (stats, stats_error) = match client.tier_stats(Some(&tier_name)).await {
        Ok(raw) => match extract_tier_stats(&raw, &tier_name) {
            Ok(stats) => (stats, None),
            Err(error) => (None, Some(error)),
        },
        Err(error) => (None, Some(error.to_string())),
    };

    if formatter.is_json() {
        formatter.json(&TierInfoOutput {
            tier_name,
            config,
            stats,
            stats_error,
        });
    } else {
        for line in format_tier_info_lines(&config, stats.as_ref(), stats_error.as_deref()) {
            formatter.println(&line);
        }
    }

    ExitCode::Success
}

fn extract_tier_stats(
    raw: &serde_json::Value,
    tier_name: &str,
) -> std::result::Result<Option<TierInfoStats>, String> {
    let Some(obj) = raw.as_object() else {
        return Err("unexpected tier-stats response format".to_string());
    };

    if obj.contains_key("entries") || obj.get("name").is_some_and(|v| v == "tierStats") {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Inventory {
            name: String,
            entries: Vec<Entry>,
            sample_time: Option<String>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Entry {
            prefix: String,
            size_bytes: String,
            objects: String,
        }
        let malformed = || "Invalid V5 tier inventory".to_string();
        let data: Inventory = serde_json::from_value(raw.clone()).map_err(|_| malformed())?;
        if data.name != "tierStats" || data.entries.len() > 1 {
            return Err(malformed());
        }
        let inventory = if let Some(row) = data.entries.first() {
            if !row.prefix.eq_ignore_ascii_case(tier_name) {
                return Err(malformed());
            }
            Some(TierStatsCounters {
                total_size: row.size_bytes.parse().map_err(|_| malformed())?,
                num_objects: row.objects.parse().map_err(|_| malformed())?,
                num_versions: None,
            })
        } else {
            None
        };
        return Ok(Some(TierInfoStats {
            contract_version: 5,
            inventory_status: Some(TierInventoryStatus {
                status: if inventory.is_some() {
                    "accounted"
                } else {
                    "unavailable"
                }
                .into(),
                updated_at: data.sample_time,
                detail: None,
            }),
            inventory,
            activity_status: None,
            transitions_last24h: None,
            transitions_updated_at: None,
        }));
    }
    if obj.contains_key("contractVersion") || obj.contains_key("tiers") {
        let payload: TierStatsV2Payload = serde_json::from_value(raw.clone())
            .map_err(|error| format!("failed to parse tier-stats v2 response: {error}"))?;
        let matched = payload
            .tiers
            .into_iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(tier_name));

        let inventory = if payload.inventory.status == "accounted" {
            matched.as_ref().and_then(|entry| entry.inventory.clone())
        } else {
            None
        };
        let (transitions_last24h, transitions_updated_at) = match matched {
            Some(entry) => (
                Some(entry.transitions_last24h),
                entry.transitions_updated_at,
            ),
            None => (None, None),
        };

        return Ok(Some(TierInfoStats {
            contract_version: payload.contract_version,
            inventory_status: Some(payload.inventory),
            inventory,
            activity_status: Some(payload.activity),
            transitions_last24h,
            transitions_updated_at,
        }));
    }

    // Backward-compatible V1 fallback: top-level map of tier name -> rolling 24h counters.
    let Some((_, value)) = obj
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(tier_name))
    else {
        return Ok(None);
    };

    let counters: TierStatsCounters = serde_json::from_value(value.clone())
        .map_err(|error| format!("failed to parse legacy tier-stats response: {error}"))?;
    Ok(Some(TierInfoStats {
        contract_version: 1,
        inventory_status: None,
        inventory: None,
        activity_status: None,
        transitions_last24h: Some(counters),
        transitions_updated_at: None,
    }))
}

fn format_tier_info_lines(
    config: &TierConfig,
    stats: Option<&TierInfoStats>,
    stats_error: Option<&str>,
) -> Vec<String> {
    let mut lines = vec![
        format!("Tier: {}", config.tier_name()),
        format!("Type: {}", config.tier_type),
        format!("Endpoint: {}", config.endpoint()),
        format!("Bucket: {}", config.bucket()),
        format!("Prefix: {}", display_or_dash(config.prefix())),
        format!("Region: {}", display_or_dash(config.region())),
    ];

    if let Some(error) = stats_error {
        lines.push(String::new());
        lines.push(format!("Stats: unavailable ({error})"));
        return lines;
    }

    let Some(stats) = stats else {
        return lines;
    };

    if let Some(status) = &stats.inventory_status {
        lines.push(String::new());
        lines.push("Inventory (cluster-wide):".to_string());
        lines.push(format!("  Status: {}", format_inventory_status(status)));
        if let Some(inv) = &stats.inventory {
            lines.push(format!(
                "  Size: {} ({} B)",
                humansize::format_size(inv.total_size, humansize::BINARY),
                inv.total_size
            ));
            lines.push(format!("  Objects: {}", inv.num_objects));
            if let Some(versions) = inv.num_versions {
                lines.push(format!("  Versions: {versions}"));
            }
        } else if status.status == "accounted" {
            lines.push("  Usage: no inventory recorded for this tier yet".to_string());
        }
    }

    if let Some(transitions) = &stats.transitions_last24h {
        lines.push(String::new());
        lines.push("Transitions (last 24h):".to_string());
        if let Some(activity) = &stats.activity_status {
            lines.push(format!(
                "  Status: {}",
                format_activity_status(activity, stats.transitions_updated_at.as_deref())
            ));
        }
        lines.push(format!(
            "  Size: {} ({} B)",
            humansize::format_size(transitions.total_size, humansize::BINARY),
            transitions.total_size
        ));
        lines.push(format!("  Objects: {}", transitions.num_objects));
        if let Some(versions) = transitions.num_versions {
            lines.push(format!("  Versions: {versions}"));
        }
    }

    lines
}

fn format_inventory_status(status: &TierInventoryStatus) -> String {
    let mut details = Vec::new();
    if let Some(updated_at) = &status.updated_at {
        details.push(format!("updated: {updated_at}"));
    }
    if let Some(detail) = &status.detail {
        details.push(detail.clone());
    }
    if details.is_empty() {
        status.status.clone()
    } else {
        format!("{} ({})", status.status, details.join("; "))
    }
}

fn format_activity_status(activity: &TierActivityStatus, updated_at: Option<&str>) -> String {
    let mut details = vec![format!(
        "{}/{} nodes",
        activity.nodes_reporting, activity.nodes_expected
    )];
    if !activity.unavailable_nodes.is_empty() {
        details.push(format!(
            "unavailable: {}",
            activity.unavailable_nodes.join(", ")
        ));
    }
    if let Some(updated_at) = updated_at {
        details.push(format!("updated: {updated_at}"));
    }
    format!("{} ({})", activity.status, details.join("; "))
}

fn find_tier_config<'a>(tiers: &'a [TierConfig], tier_name: &str) -> Option<&'a TierConfig> {
    tiers
        .iter()
        .find(|tier| tier.tier_name().eq_ignore_ascii_case(tier_name))
}

fn display_or_dash(value: &str) -> &str {
    if value.is_empty() { "-" } else { value }
}

async fn execute_remove(args: RemoveTierArgs, output_config: OutputConfig) -> ExitCode {
    let formatter = Formatter::new(output_config);

    let client = match get_admin_client(&args.alias, &formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };

    crate::commands::admin::emit_v5(
        client.v5_remove_tier(&args.tier_name, args.force).await,
        &formatter,
    )
}

async fn execute_tier_status(args: TierStatusArgs, output_config: OutputConfig) -> ExitCode {
    let formatter = Formatter::new(output_config);
    let client = match get_admin_client(&args.target.alias, &formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };

    crate::commands::admin::emit_v5(
        client
            .v5_tier_mutation(&args.target.tier_name, args.mutation_id.as_deref(), false)
            .await,
        &formatter,
    )
}

async fn execute_tier_cancel(
    args: CancelTierMutationArgs,
    output_config: OutputConfig,
) -> ExitCode {
    let formatter = Formatter::new(output_config);
    let client = match get_admin_client(&args.target.alias, &formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };

    crate::commands::admin::emit_v5(
        client
            .v5_tier_mutation(&args.target.tier_name, Some(&args.mutation_id), true)
            .await,
        &formatter,
    )
}

// ==================== Helpers ====================

struct TierConfigParams<'a> {
    tier_type: TierType,
    name: &'a str,
    endpoint: &'a str,
    access_key: &'a str,
    secret_key: &'a str,
    bucket: &'a str,
    prefix: &'a str,
    region: &'a str,
    storage_class: &'a str,
}

fn build_tier_config(params: &TierConfigParams<'_>) -> TierConfig {
    let mut config = TierConfig {
        tier_type: params.tier_type,
        name: params.name.to_string(),
        ..Default::default()
    };

    match params.tier_type {
        TierType::S3 => {
            config.s3 = Some(rc_core::admin::TierS3 {
                name: params.name.to_string(),
                endpoint: params.endpoint.to_string(),
                access_key: params.access_key.to_string(),
                secret_key: params.secret_key.to_string(),
                bucket: params.bucket.to_string(),
                prefix: params.prefix.to_string(),
                region: params.region.to_string(),
                storage_class: params.storage_class.to_string(),
            });
        }
        TierType::RustFS => {
            config.rustfs = Some(rc_core::admin::TierRustFS {
                name: params.name.to_string(),
                endpoint: params.endpoint.to_string(),
                access_key: params.access_key.to_string(),
                secret_key: params.secret_key.to_string(),
                bucket: params.bucket.to_string(),
                prefix: params.prefix.to_string(),
                region: params.region.to_string(),
                storage_class: params.storage_class.to_string(),
            });
        }
        TierType::MinIO => {
            config.minio = Some(rc_core::admin::TierMinIO {
                name: params.name.to_string(),
                endpoint: params.endpoint.to_string(),
                access_key: params.access_key.to_string(),
                secret_key: params.secret_key.to_string(),
                bucket: params.bucket.to_string(),
                prefix: params.prefix.to_string(),
                region: params.region.to_string(),
            });
        }
        TierType::Aliyun => {
            config.aliyun = Some(rc_core::admin::TierAliyun {
                name: params.name.to_string(),
                endpoint: params.endpoint.to_string(),
                access_key: params.access_key.to_string(),
                secret_key: params.secret_key.to_string(),
                bucket: params.bucket.to_string(),
                prefix: params.prefix.to_string(),
                region: params.region.to_string(),
            });
        }
        TierType::Tencent => {
            config.tencent = Some(rc_core::admin::TierTencent {
                name: params.name.to_string(),
                endpoint: params.endpoint.to_string(),
                access_key: params.access_key.to_string(),
                secret_key: params.secret_key.to_string(),
                bucket: params.bucket.to_string(),
                prefix: params.prefix.to_string(),
                region: params.region.to_string(),
            });
        }
        TierType::Huaweicloud => {
            config.huaweicloud = Some(rc_core::admin::TierHuaweicloud {
                name: params.name.to_string(),
                endpoint: params.endpoint.to_string(),
                access_key: params.access_key.to_string(),
                secret_key: params.secret_key.to_string(),
                bucket: params.bucket.to_string(),
                prefix: params.prefix.to_string(),
                region: params.region.to_string(),
            });
        }
        TierType::Azure => {
            config.azure = Some(rc_core::admin::TierAzure {
                name: params.name.to_string(),
                endpoint: params.endpoint.to_string(),
                access_key: params.access_key.to_string(),
                secret_key: params.secret_key.to_string(),
                bucket: params.bucket.to_string(),
                prefix: params.prefix.to_string(),
                region: params.region.to_string(),
                storage_class: params.storage_class.to_string(),
            });
        }
        TierType::GCS => {
            config.gcs = Some(rc_core::admin::TierGCS {
                name: params.name.to_string(),
                endpoint: params.endpoint.to_string(),
                creds: String::new(),
                bucket: params.bucket.to_string(),
                prefix: params.prefix.to_string(),
                region: params.region.to_string(),
                storage_class: params.storage_class.to_string(),
            });
        }
        TierType::R2 => {
            config.r2 = Some(rc_core::admin::TierR2 {
                name: params.name.to_string(),
                endpoint: params.endpoint.to_string(),
                access_key: params.access_key.to_string(),
                secret_key: params.secret_key.to_string(),
                bucket: params.bucket.to_string(),
                prefix: params.prefix.to_string(),
                region: params.region.to_string(),
            });
        }
    }

    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tier_type_parsing() {
        assert_eq!("s3".parse::<TierType>().unwrap(), TierType::S3);
        assert_eq!("rustfs".parse::<TierType>().unwrap(), TierType::RustFS);
        assert_eq!("minio".parse::<TierType>().unwrap(), TierType::MinIO);
        assert_eq!("azure".parse::<TierType>().unwrap(), TierType::Azure);
        assert_eq!("gcs".parse::<TierType>().unwrap(), TierType::GCS);
        assert_eq!("r2".parse::<TierType>().unwrap(), TierType::R2);
        assert!("invalid".parse::<TierType>().is_err());
    }

    #[test]
    fn test_build_tier_config_s3() {
        let config = build_tier_config(&TierConfigParams {
            tier_type: TierType::S3,
            name: "WARM",
            endpoint: "https://s3.amazonaws.com",
            access_key: "AKID",
            secret_key: "SECRET",
            bucket: "warm-bucket",
            prefix: "tier/",
            region: "us-east-1",
            storage_class: "STANDARD_IA",
        });

        assert_eq!(config.tier_type, TierType::S3);
        assert_eq!(config.tier_name(), "WARM");
        assert!(config.s3.is_some());
        let s3 = config.s3.as_ref().unwrap();
        assert_eq!(s3.endpoint, "https://s3.amazonaws.com");
        assert_eq!(s3.bucket, "warm-bucket");
        assert_eq!(s3.prefix, "tier/");
        assert_eq!(s3.region, "us-east-1");
        assert_eq!(s3.storage_class, "STANDARD_IA");
    }

    #[test]
    fn test_build_tier_config_rustfs() {
        let config = build_tier_config(&TierConfigParams {
            tier_type: TierType::RustFS,
            name: "ARCHIVE",
            endpoint: "http://remote:9000",
            access_key: "admin",
            secret_key: "password",
            bucket: "archive-bucket",
            prefix: "",
            region: "",
            storage_class: "",
        });

        assert_eq!(config.tier_type, TierType::RustFS);
        assert_eq!(config.tier_name(), "ARCHIVE");
        assert!(config.rustfs.is_some());
    }

    #[test]
    fn test_build_tier_config_minio() {
        let config = build_tier_config(&TierConfigParams {
            tier_type: TierType::MinIO,
            name: "COLD",
            endpoint: "http://minio:9000",
            access_key: "key",
            secret_key: "secret",
            bucket: "cold-bucket",
            prefix: "data/",
            region: "us-west-2",
            storage_class: "",
        });

        assert_eq!(config.tier_type, TierType::MinIO);
        assert!(config.minio.is_some());
        assert!(config.s3.is_none());
    }

    #[test]
    fn test_find_tier_config_matches_case_insensitively() {
        let warm = build_tier_config(&TierConfigParams {
            tier_type: TierType::RustFS,
            name: "WARM",
            endpoint: "http://remote:9000",
            access_key: "admin",
            secret_key: "password",
            bucket: "archive-bucket",
            prefix: "",
            region: "",
            storage_class: "",
        });
        let cold = build_tier_config(&TierConfigParams {
            tier_type: TierType::MinIO,
            name: "COLD",
            endpoint: "http://minio:9000",
            access_key: "key",
            secret_key: "secret",
            bucket: "cold-bucket",
            prefix: "data/",
            region: "us-west-2",
            storage_class: "",
        });

        let tiers = vec![warm, cold];
        let matched = find_tier_config(&tiers, "warm").expect("tier should exist");
        assert_eq!(matched.tier_name(), "WARM");
    }

    #[test]
    fn test_find_tier_config_returns_none_when_missing() {
        let tiers = vec![build_tier_config(&TierConfigParams {
            tier_type: TierType::RustFS,
            name: "WARM",
            endpoint: "http://remote:9000",
            access_key: "admin",
            secret_key: "password",
            bucket: "archive-bucket",
            prefix: "",
            region: "",
            storage_class: "",
        })];

        assert!(find_tier_config(&tiers, "COLD").is_none());
    }

    #[tokio::test]
    async fn test_execute_add_invalid_tier_type_returns_usage_error() {
        let args = AddTierArgs {
            tier_type: "invalid".to_string(),
            tier_name: "WARM".to_string(),
            alias: "local".to_string(),
            endpoint: "https://example.com".to_string(),
            access_key: "key".to_string(),
            secret_key: "secret".to_string(),
            bucket: "bucket".to_string(),
            prefix: String::new(),
            region: String::new(),
            storage_class: String::new(),
        };

        let code = execute_add(args, OutputConfig::default()).await;
        assert_eq!(code, ExitCode::UsageError);
    }

    fn sample_s3_tier_config() -> TierConfig {
        build_tier_config(&TierConfigParams {
            tier_type: TierType::S3,
            name: "COLD",
            endpoint: "https://s3.example.com",
            access_key: "AKID",
            secret_key: "SECRET",
            bucket: "cold-archive",
            prefix: "prod/",
            region: "us-ashburn-1",
            storage_class: "",
        })
    }

    #[test]
    fn test_extract_tier_stats_v2_accounted_case_insensitive() {
        let raw = serde_json::json!({
            "contractVersion": 2,
            "inventory": {
                "status": "accounted",
                "updatedAt": "2026-11-30T06:00:00Z"
            },
            "activity": {
                "status": "complete",
                "nodesReporting": 4,
                "nodesExpected": 4,
                "unavailableNodes": []
            },
            "tiers": [
                {
                    "name": "COLD",
                    "type": "s3",
                    "inventory": {
                        "totalSize": 2048,
                        "numObjects": 5,
                        "numVersions": 7
                    },
                    "transitionsLast24h": {
                        "totalSize": 512,
                        "numObjects": 1,
                        "numVersions": 2
                    },
                    "transitionsUpdatedAt": "2026-11-30T06:00:00Z"
                }
            ]
        });

        let stats = extract_tier_stats(&raw, "cold")
            .expect("v2 response should parse")
            .expect("matched tier stats should be present");

        assert_eq!(stats.contract_version, 2);
        assert_eq!(
            stats.inventory,
            Some(TierStatsCounters {
                total_size: 2048,
                num_objects: 5,
                num_versions: Some(7),
            })
        );
        assert_eq!(
            stats.transitions_last24h,
            Some(TierStatsCounters {
                total_size: 512,
                num_objects: 1,
                num_versions: Some(2),
            })
        );

        let lines = format_tier_info_lines(&sample_s3_tier_config(), Some(&stats), None);
        let rendered = lines.join("\n");
        assert!(rendered.contains("Inventory (cluster-wide):"));
        assert!(rendered.contains("Status: accounted (updated: 2026-11-30T06:00:00Z)"));
        assert!(rendered.contains("Size: 2 KiB (2048 B)"));
        assert!(rendered.contains("Objects: 5"));
        assert!(rendered.contains("Versions: 7"));
        assert!(rendered.contains("Transitions (last 24h):"));
        assert!(rendered.contains("Status: complete (4/4 nodes; updated: 2026-11-30T06:00:00Z)"));
        assert!(rendered.contains("Size: 512 B (512 B)"));
    }

    #[test]
    fn test_extract_tier_stats_v2_not_accounted_does_not_fabricate_zero_inventory() {
        let raw = serde_json::json!({
            "contractVersion": 2,
            "inventory": {
                "status": "not-accounted",
                "detail": "the persisted usage snapshot carries no per-tier accounting"
            },
            "activity": {
                "status": "partial",
                "nodesReporting": 2,
                "nodesExpected": 3,
                "unavailableNodes": ["node-3:9000"]
            },
            "tiers": [
                {
                    "name": "COLD",
                    "type": "s3",
                    "transitionsLast24h": {
                        "totalSize": 1024,
                        "numObjects": 2,
                        "numVersions": 2
                    }
                }
            ]
        });

        let stats = extract_tier_stats(&raw, "COLD")
            .expect("v2 not-accounted response should parse")
            .expect("stats wrapper should be returned");

        assert!(stats.inventory.is_none());
        let lines = format_tier_info_lines(&sample_s3_tier_config(), Some(&stats), None);
        let rendered = lines.join("\n");
        assert!(rendered.contains(
            "Status: not-accounted (the persisted usage snapshot carries no per-tier accounting)"
        ));
        assert!(!rendered.contains("Size: 0 B"));
        assert!(rendered.contains("Status: partial (2/3 nodes; unavailable: node-3:9000)"));
        assert!(rendered.contains("Size: 1 KiB (1024 B)"));
    }

    #[test]
    fn test_extract_tier_stats_v2_accounted_without_tier_inventory_entry() {
        let raw = serde_json::json!({
            "contractVersion": 2,
            "inventory": {
                "status": "accounted",
                "updatedAt": "2026-11-30T06:00:00Z"
            },
            "activity": {
                "status": "complete",
                "nodesReporting": 1,
                "nodesExpected": 1,
                "unavailableNodes": []
            },
            "tiers": [
                {
                    "name": "COLD",
                    "type": "s3",
                    "transitionsLast24h": {
                        "totalSize": 0,
                        "numObjects": 0,
                        "numVersions": 0
                    }
                }
            ]
        });

        let stats = extract_tier_stats(&raw, "COLD")
            .expect("v2 response should parse")
            .expect("stats should be present");
        assert!(stats.inventory.is_none());

        let lines = format_tier_info_lines(&sample_s3_tier_config(), Some(&stats), None);
        let rendered = lines.join("\n");
        assert!(rendered.contains("Usage: no inventory recorded for this tier yet"));
    }

    #[test]
    fn test_extract_tier_stats_v1_legacy_fallback() {
        let raw = serde_json::json!({
            "COLD": {
                "total_size": 4096,
                "num_objects": 3,
                "num_versions": 4
            }
        });

        let stats = extract_tier_stats(&raw, "cold")
            .expect("v1 legacy map should parse")
            .expect("tier entry should match case-insensitively");

        assert_eq!(stats.contract_version, 1);
        assert!(stats.inventory.is_none());
        assert_eq!(
            stats.transitions_last24h,
            Some(TierStatsCounters {
                total_size: 4096,
                num_objects: 3,
                num_versions: Some(4),
            })
        );
    }

    #[test]
    fn test_extract_tier_stats_rejects_malformed_payload_and_formats_error() {
        let err = extract_tier_stats(&serde_json::json!(["unexpected"]), "COLD")
            .expect_err("non-object payload must fail loudly");
        let lines = format_tier_info_lines(&sample_s3_tier_config(), None, Some(&err));
        let rendered = lines.join("\n");
        assert!(rendered.contains("Stats: unavailable (unexpected tier-stats response format)"));
    }
}
