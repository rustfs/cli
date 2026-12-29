//! Explicit Admin v5 commands select the protocol once, before preflight.

use super::{
    GetArgs, HelpArgs, HistoryArgs, OperationData, emit_mutation, output, read_protected_value_file,
};
use crate::output::Formatter;
use rc_core::{
    Error, Result,
    admin::{ConfigChange, ConfigDiff, is_sensitive_config_key},
};
use rc_s3::{AdminClient, admin::AdminV5ConfigSection};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

async fn require(client: &AdminClient, names: &[&str]) -> Result<()> {
    let methods = client.get_v5_api_capabilities().await?.methods;
    for name in names {
        if !methods.iter().any(|method| method == name) {
            return Err(Error::UnsupportedFeature(format!(
                "This deployment does not advertise Admin v5 {name}"
            )));
        }
    }
    Ok(())
}

pub(super) async fn get(args: GetArgs, client: &AdminClient, formatter: &Formatter) -> Result<()> {
    require(client, &["GetConfigSection"]).await?;
    let section = client.get_v5_config_section(&args.selector).await?;
    output(
        formatter,
        false,
        OperationData {
            operation: "config.get",
            result: &section,
        },
        || {
            formatter.println(&format!("{} (persisted)", section.name));
            for (key, value) in &section.values {
                formatter.println(&format!("{key}={value:?}"));
            }
            for key in &section.secret_keys {
                formatter.println(&format!("{key}=*redacted*"));
            }
        },
    );
    Ok(())
}

pub(super) async fn help(
    args: HelpArgs,
    client: &AdminClient,
    formatter: &Formatter,
) -> Result<()> {
    let Some(subsystem) = args.subsystem.filter(|_| !args.env) else {
        return Err(Error::UnsupportedFeature(
            "Admin v5 help requires one subsystem without --env.".into(),
        ));
    };
    require(client, &["GetConfigSchema"]).await?;
    let mut schema = client.get_v5_config_schema(&subsystem).await?;
    if let Some(key) = args.key {
        schema.fields.retain(|field| field.key == key);
        if schema.fields.is_empty() {
            return Err(Error::NotFound("Configuration key was not found".into()));
        }
    }
    output(
        formatter,
        false,
        OperationData {
            operation: "config.help",
            result: &schema,
        },
        || {
            formatter.println(&schema.name);
            for field in &schema.fields {
                let choices = field.choices.as_deref().unwrap_or_default().join(", ");
                formatter.println(&format!(
                    "{} ({}): sensitive={}, restartRequired={} {}",
                    field.key, field.kind, field.sensitive, field.restart_required, choices
                ));
            }
        },
    );
    Ok(())
}

pub(super) async fn history(
    args: HistoryArgs,
    client: &AdminClient,
    formatter: &Formatter,
) -> Result<()> {
    require(client, &["ListConfigRevisions"]).await?;
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let mut token = None;
    while rows.len() < args.count {
        let page = client
            .list_v5_config_revisions(None, (args.count - rows.len()).min(500), token.as_deref())
            .await?;
        rows.extend(page.config_revisions);
        let Some(next) = page.next_page_token else {
            break;
        };
        if !seen.insert(next.clone()) {
            return Err(Error::General(
                "Configuration revision cursor repeated".into(),
            ));
        }
        token = Some(next);
    }
    output(
        formatter,
        false,
        OperationData {
            operation: "config.history",
            result: &rows,
        },
        || {
            for row in &rows {
                formatter.println(&format!(
                    "{} {} {}",
                    row.name,
                    row.create_time,
                    row.sections.join(", ")
                ));
            }
        },
    );
    Ok(())
}

pub(super) async fn change(
    client: &AdminClient,
    scope: &str,
    entries: &[String],
    reset: bool,
    dry_run: bool,
    formatter: &Formatter,
) -> Result<()> {
    if reset && entries.is_empty() {
        return Err(Error::UnsupportedFeature(
            "Admin v5 reset requires explicit keys. Omit --api-version to delete a whole target with configuration directives.".into(),
        ));
    }
    AdminV5ConfigSection::validate_write_scope(scope)?;
    let method = if reset {
        "ResetConfigSection"
    } else {
        "UpdateConfigSection"
    };
    require(client, &["GetConfigSchema", "GetConfigSection", method]).await?;
    let subsystem = scope.split_once(':').map_or(scope, |(s, _)| s);
    let schema = client.get_v5_config_schema(subsystem).await?;
    let current = client.get_v5_config_section(scope).await?;
    let mut values = BTreeMap::new();
    let mut secrets = BTreeMap::new();
    let mut keys = BTreeSet::new();
    let mut changes = Vec::new();
    for entry in entries {
        let (key, raw) = if reset {
            (entry.as_str(), "")
        } else {
            entry.split_once('=').ok_or_else(|| {
                Error::Config("Configuration assignments must use key=value syntax".into())
            })?
        };
        if key == "comment" || !keys.insert(key) {
            return Err(Error::Config(
                "Duplicate or unsupported configuration key".into(),
            ));
        }
        let field = schema
            .fields
            .iter()
            .find(|f| f.key == key)
            .ok_or_else(|| Error::Config("Unknown configuration key".into()))?;
        let sensitive = field.sensitive
            || is_sensitive_config_key(key)
            || current.secret_keys.iter().any(|k| k == key);
        let hidden = || "*redacted*".to_owned();
        let before = if sensitive {
            (current.values.contains_key(key) || current.secret_keys.iter().any(|k| k == key))
                .then(hidden)
        } else {
            current.values.get(key).cloned()
        };
        let after = if reset {
            "<server default>".to_owned()
        } else {
            let value = if let Some(path) = raw.strip_prefix('@') {
                read_protected_value_file(Path::new(path))?.to_string()
            } else {
                raw.to_owned()
            };
            field.validate_value(&value)?;
            if field.sensitive {
                secrets.insert(key.to_owned(), value);
                hidden()
            } else {
                let display = if sensitive { hidden() } else { value.clone() };
                values.insert(key.to_owned(), value);
                display
            }
        };
        if reset || sensitive || before.as_ref() != Some(&after) {
            changes.push(ConfigChange {
                scope: scope.to_owned(),
                key: key.to_owned(),
                before,
                after: Some(after),
                sensitive,
            });
        }
    }
    let receipt = if dry_run {
        None
    } else if reset {
        Some(
            client
                .reset_v5_config_section(&current, entries, None)
                .await?,
        )
    } else {
        Some(
            client
                .update_v5_config_section(&current, &values, &secrets, None)
                .await?,
        )
    };
    let changed = receipt
        .as_ref()
        .is_some_and(|r| r.section.etag != current.etag);
    emit_mutation(
        if reset { "config.delete" } else { "config.set" },
        dry_run,
        receipt.map(|r| r.applied_dynamically),
        ConfigDiff {
            changes,
            replaces_full_config: false,
        },
        None,
        Some(changed),
        formatter,
    );
    Ok(())
}
