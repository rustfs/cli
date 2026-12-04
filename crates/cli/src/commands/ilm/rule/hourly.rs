//! RustFS hourly expiration uses its own revisioned configuration.

use clap::{Args, ValueEnum};
use comfy_table::{ContentArrangement, Table};
use rc_core::lifecycle::{
    HOURLY_LIFECYCLE_VERSION, HourlyLifecycleConfiguration, HourlyLifecycleExport,
    HourlyLifecycleFilter, HourlyLifecycleRule,
};
use rc_core::{AliasManager, Error, LifecycleRuleStatus, Result, validate_alias_endpoint};
use rc_s3::AdminClient;
use std::num::NonZeroU32;

use super::{
    AddRuleArgs, BucketArg, EditRuleArgs, ImportRuleArgs, RemoveRuleArgs, RuleOperationOutput,
    generate_rule_id, parse_bucket_path,
};
use crate::exit_code::ExitCode;
use crate::output::Formatter;

#[derive(Args, Debug, Default)]
pub struct LifecycleArgs {
    /// Select standard S3 rules (default) or RustFS hourly rules.
    #[arg(long, value_enum)]
    scope: Option<Scope>,

    /// RustFS admin endpoint for hourly rules (defaults to the alias endpoint).
    #[arg(long)]
    admin_endpoint: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Scope {
    Standard,
    Hourly,
}

impl LifecycleArgs {
    pub(super) fn is_hourly(&self) -> bool {
        self.scope == Some(Scope::Hourly)
    }
}

pub(super) fn parse_hours(value: &str) -> std::result::Result<NonZeroU32, &'static str> {
    value
        .parse::<NonZeroU32>()
        .ok()
        .filter(|hours| i32::try_from(hours.get()).is_ok())
        .ok_or("hours must be a positive 32-bit integer")
}

pub(super) async fn read(
    path: &str,
    options: &LifecycleArgs,
) -> Result<(AdminClient, String, HourlyLifecycleConfiguration)> {
    let (alias_name, bucket) = parse_bucket_path(path).map_err(Error::InvalidPath)?;
    let mut alias = AliasManager::new()?.get(&alias_name)?;
    if let Some(endpoint) = &options.admin_endpoint {
        validate_alias_endpoint(endpoint)?;
        alias.endpoint.clone_from(endpoint);
    }
    let client = AdminClient::new(&alias)?;
    let config = client.get_hourly_lifecycle(&bucket).await?;
    Ok((client, bucket, config))
}

pub(super) fn report_error(formatter: &Formatter, error: Error) -> ExitCode {
    formatter.error(&error.to_string());
    ExitCode::from_i32(error.exit_code()).unwrap_or(ExitCode::GeneralError)
}

async fn change(
    path: &str,
    options: &LifecycleArgs,
    modify: impl FnOnce(&mut Vec<HourlyLifecycleRule>) -> Result<String>,
) -> Result<(String, String)> {
    let (client, bucket, mut config) = read(path, options).await?;
    let id = modify(&mut config.rules)?;
    client
        .put_hourly_lifecycle(&bucket, &config.revision, &config.rules)
        .await?;
    Ok((bucket, id))
}

fn report_change(
    formatter: &Formatter,
    result: Result<(String, String)>,
    action: &str,
) -> ExitCode {
    let (bucket, id) = match result {
        Ok(result) => result,
        Err(error) => return report_error(formatter, error),
    };
    if formatter.is_json() {
        formatter.json(&RuleOperationOutput {
            bucket,
            rule_id: id,
            action: action.to_string(),
        });
    } else {
        match action {
            "removed_all" => formatter.success("All hourly lifecycle rules removed."),
            "imported" => formatter.success(&format!(
                "Imported {id} hourly lifecycle rule(s) to bucket '{bucket}'."
            )),
            _ => formatter.success(&format!("Hourly lifecycle rule '{id}' {action}.")),
        }
    }
    ExitCode::Success
}

fn validate_actions(options: &LifecycleArgs, standard_action_set: bool) -> Result<()> {
    if options.scope == Some(Scope::Standard) || standard_action_set {
        return Err(Error::InvalidPath(
            "Hourly expiration is a current-version action and cannot be combined with standard lifecycle actions".into(),
        ));
    }
    Ok(())
}

pub(super) async fn add(args: AddRuleArgs, formatter: &Formatter) -> ExitCode {
    let Some(hours) = args.expiry_hours else {
        return report_error(
            formatter,
            Error::InvalidPath("--expiry-hours is required".into()),
        );
    };
    if let Err(error) = validate_actions(
        &args.lifecycle,
        args.expiry_days.is_some()
            || args.expiry_date.is_some()
            || args.expired_object_delete_marker
            || args.transition_days.is_some()
            || args.transition_date.is_some()
            || args.storage_class.is_some()
            || args.noncurrent_expiry_days.is_some()
            || args.noncurrent_transition_days.is_some()
            || args.noncurrent_transition_storage_class.is_some()
            || args.newer_noncurrent_versions.is_some(),
    ) {
        return report_error(formatter, error);
    }
    let result = change(&args.path, &args.lifecycle, |rules| {
        let id = generate_rule_id();
        rules.push(HourlyLifecycleRule {
            id: id.clone(),
            status: rule_status(args.disable),
            hours,
            filter: HourlyLifecycleFilter {
                prefix: args.prefix,
                ..Default::default()
            },
        });
        Ok(id)
    })
    .await;
    report_change(formatter, result, "added")
}

pub(super) async fn edit(args: EditRuleArgs, formatter: &Formatter) -> ExitCode {
    if let Err(error) = validate_actions(
        &args.lifecycle,
        args.expiry_days.is_some()
            || args.expiry_date.is_some()
            || args.expired_object_delete_marker.is_some()
            || args.transition_days.is_some()
            || args.transition_date.is_some()
            || args.storage_class.is_some()
            || args.noncurrent_expiry_days.is_some()
            || args.noncurrent_transition_days.is_some()
            || args.noncurrent_transition_storage_class.is_some()
            || args.newer_noncurrent_versions.is_some(),
    ) {
        return report_error(formatter, error);
    }
    let result = change(&args.path, &args.lifecycle, |rules| {
        let rule = rules
            .iter_mut()
            .find(|rule| rule.id == args.id)
            .ok_or_else(|| Error::NotFound(format!("Hourly rule '{}'", args.id)))?;
        if let Some(hours) = args.expiry_hours {
            rule.hours = hours;
        }
        if let Some(disable) = args.disable {
            rule.status = rule_status(disable);
        }
        if args.prefix.is_some() {
            rule.filter.prefix = args.prefix;
        }
        Ok(args.id)
    })
    .await;
    report_change(formatter, result, "updated")
}

pub(super) async fn remove(args: RemoveRuleArgs, formatter: &Formatter) -> ExitCode {
    let result = change(&args.path, &args.lifecycle, |rules| {
        if args.all {
            rules.clear();
            return Ok("*".into());
        }
        let id = args
            .id
            .ok_or_else(|| Error::InvalidPath("Either --id or --all is required".into()))?;
        let index = rules
            .iter()
            .position(|rule| rule.id == id)
            .ok_or_else(|| Error::NotFound(format!("Hourly rule '{id}'")))?;
        rules.remove(index);
        Ok(id)
    })
    .await;
    report_change(
        formatter,
        result,
        if args.all { "removed_all" } else { "removed" },
    )
}

pub(super) async fn list(args: &BucketArg, formatter: &Formatter) -> ExitCode {
    let (_, bucket, config) = match read(&args.path, &args.lifecycle).await {
        Ok(result) => result,
        Err(error) => return report_error(formatter, error),
    };
    if formatter.is_json() {
        formatter.json(&serde_json::json!({"bucket": bucket, "hourlyRules": config.rules}));
    } else if config.rules.is_empty() {
        formatter.println("No hourly lifecycle rules found.");
    } else {
        let mut table = Table::new();
        table.set_content_arrangement(ContentArrangement::Dynamic);
        table.set_header([
            "ID",
            "Status",
            "Prefix",
            "Expiry",
            "Transition",
            "Storage Class",
        ]);
        for rule in &config.rules {
            table.add_row(list_row(rule));
        }
        formatter.println(&table.to_string());
    }
    ExitCode::Success
}

pub(super) fn list_row(rule: &HourlyLifecycleRule) -> [String; 6] {
    [
        rule.id.clone(),
        rule.status.to_string(),
        rule.filter.prefix.as_deref().unwrap_or("-").to_string(),
        format!("{} hour(s)", rule.hours),
        "-".into(),
        "-".into(),
    ]
}

pub(super) async fn export(args: &BucketArg, formatter: &Formatter) -> ExitCode {
    match read(&args.path, &args.lifecycle).await {
        Ok((_, _, config)) => {
            formatter.json(&HourlyLifecycleExport {
                version: config.version,
                hourly_rules: config.rules,
            });
            ExitCode::Success
        }
        Err(error) => report_error(formatter, error),
    }
}

fn read_export(path: &str) -> Result<HourlyLifecycleExport> {
    let file = std::fs::File::open(path)?;
    let config: HourlyLifecycleExport = serde_json::from_reader(std::io::BufReader::new(file))
        .map_err(|error| Error::InvalidPath(format!("Invalid hourly lifecycle file: {error}")))?;
    if config.version != HOURLY_LIFECYCLE_VERSION {
        return Err(Error::UnsupportedFeature(format!(
            "Hourly lifecycle format version {}",
            config.version
        )));
    }
    Ok(config)
}

pub(super) async fn import(args: ImportRuleArgs, formatter: &Formatter) -> ExitCode {
    let config = match read_export(&args.file) {
        Ok(config) => config,
        Err(error) => return report_error(formatter, error),
    };
    let count = config.hourly_rules.len();
    let result = change(&args.path, &args.lifecycle, |rules| {
        *rules = config.hourly_rules;
        Ok(count.to_string())
    })
    .await;
    match result {
        Ok((bucket, _)) if formatter.is_json() => {
            formatter.json(&serde_json::json!({"bucket": bucket, "rulesImported": count, "action": "imported", "scope": "hourly"}));
            ExitCode::Success
        }
        other => report_change(formatter, other, "imported"),
    }
}

fn rule_status(disabled: bool) -> LifecycleRuleStatus {
    if disabled {
        LifecycleRuleStatus::Disabled
    } else {
        LifecycleRuleStatus::Enabled
    }
}
