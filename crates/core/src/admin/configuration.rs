//! Safe contracts and planning helpers for RustFS server configuration.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::error::{Error, Result};

/// A server configuration document. Its contents are intentionally omitted from debug output.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct ConfigDocument {
    pub etag: String,
    pub content: String,
}

impl ConfigDocument {
    /// Render a config query with server-reported environment overrides above their scopes.
    pub fn redacted_with_env_overrides(&self) -> String {
        self.content
            .lines()
            .filter_map(|line| match line.trim_start().strip_prefix('#') {
                Some(comment) => redact_env_override(comment.trim_start()),
                None => redact_config_line(line),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl std::fmt::Debug for ConfigDocument {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ConfigDocument")
            .field("content", &"<redacted>")
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct ConfigHistoryEntry {
    #[serde(rename = "RestoreID")]
    pub restore_id: String,
    #[serde(rename = "CreateTime")]
    pub create_time: String,
    #[serde(rename = "Data", default)]
    pub data: Option<String>,
}

impl std::fmt::Debug for ConfigHistoryEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ConfigHistoryEntry")
            .field("restore_id", &self.restore_id)
            .field("create_time", &self.create_time)
            .field("data", &self.data.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigHelp {
    #[serde(rename = "subSys")]
    pub subsystem: String,
    pub description: String,
    #[serde(rename = "multipleTargets")]
    pub multiple_targets: bool,
    #[serde(rename = "keysHelp")]
    pub keys: Vec<ConfigHelpEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigHelpEntry {
    pub key: String,
    #[serde(rename = "type")]
    pub value_type: String,
    pub description: String,
    pub optional: bool,
    #[serde(rename = "multipleTargets")]
    pub multiple_targets: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigMutationResult {
    pub applied_dynamically: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleSwitches {
    pub notify_enabled: bool,
    pub audit_enabled: bool,
    pub persisted_notify_enabled: bool,
    pub persisted_audit_enabled: bool,
    pub notify_source: String,
    pub audit_source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigChange {
    pub scope: String,
    pub key: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigDiff {
    pub changes: Vec<ConfigChange>,
    pub replaces_full_config: bool,
}

/// RustFS Admin API configuration operations.
#[async_trait]
pub trait ConfigApi: Send + Sync {
    async fn get_config(&self, selector: &str) -> Result<ConfigDocument>;
    async fn get_full_config(&self) -> Result<ConfigDocument>;
    async fn set_config(&self, directive: &str, etag: &str) -> Result<ConfigMutationResult>;
    async fn delete_config(&self, directive: &str, etag: &str) -> Result<ConfigMutationResult>;
    async fn config_help(
        &self,
        subsystem: Option<&str>,
        key: Option<&str>,
        env_only: bool,
    ) -> Result<ConfigHelp>;
    async fn config_history(&self, count: usize) -> Result<Vec<ConfigHistoryEntry>>;
    async fn restore_config(&self, restore_id: &str) -> Result<()>;
    async fn import_config(&self, document: &ConfigDocument) -> Result<()>;
    async fn get_module_switches(&self) -> Result<ModuleSwitches>;
    async fn set_module_switches(&self, switches: &ModuleSwitches) -> Result<ModuleSwitches>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedDirective {
    scope: String,
    entries: Vec<(String, Option<String>)>,
}

fn tokenize(line: &str) -> Result<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    let mut escaped = false;

    for character in line.chars() {
        if escaped {
            current.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if let Some(active_quote) = quote {
            if character == active_quote {
                quote = None;
            } else {
                current.push(character);
            }
        } else {
            match character {
                '\'' | '"' => quote = Some(character),
                value if value.is_whitespace() => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                _ => current.push(character),
            }
        }
    }

    if quote.is_some() {
        return Err(Error::Config(
            "Configuration contains an unterminated quoted value".to_string(),
        ));
    }
    if escaped {
        current.push('\\');
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_-.:".contains(character))
}

fn parse_directives(input: &str, allow_bare_keys: bool) -> Result<Vec<ParsedDirective>> {
    let mut directives = Vec::new();
    for line in input.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tokens = tokenize(line)?;
        let Some(scope) = tokens.first() else {
            continue;
        };
        if !valid_name(scope) || scope.starts_with(':') || scope.ends_with(':') {
            return Err(Error::Config("Invalid configuration scope".to_string()));
        }

        let mut entries = Vec::new();
        for token in tokens.iter().skip(1) {
            let (key, value) = match token.split_once('=') {
                Some((key, value)) => (key, Some(value.to_string())),
                None if allow_bare_keys => (token.as_str(), None),
                None => {
                    return Err(Error::Config(
                        "Configuration assignments must use key=value syntax".to_string(),
                    ));
                }
            };
            if !valid_name(key) || key.contains(':') {
                return Err(Error::Config("Invalid configuration key".to_string()));
            }
            entries.push((key.to_string(), value));
        }
        directives.push(ParsedDirective {
            scope: scope.to_string(),
            entries,
        });
    }
    if directives.is_empty() {
        return Err(Error::Config(
            "Configuration document must include at least one directive".to_string(),
        ));
    }
    Ok(directives)
}

const SENSITIVE_FIELD_NAMES: &[&str] = &[
    "access_key",
    "account_key",
    "api_key",
    "client_key",
    "private_key",
    "master_key",
    "signing_key",
    "encryption_key",
    "session_key",
    "connection_string",
    "conn_string",
    "dsn",
    "authorization",
    "auth_header",
    "cookie",
];

fn has_sensitive_keyword(key: &str) -> bool {
    key.contains("secret")
        || key.contains("password")
        || key.contains("passphrase")
        || key.split('_').any(|part| part == "token")
        || key.split('_').any(|part| part == "credential")
}

/// Apply the same local redaction rules to structured and text configuration.
pub fn is_sensitive_key(key: &str) -> bool {
    let key = key.trim().to_ascii_lowercase().replace(['-', '.'], "_");
    has_sensitive_keyword(&key) || SENSITIVE_FIELD_NAMES.contains(&key.as_str())
}

fn redact_env_override(assignment: &str) -> Option<String> {
    let (name, value) = assignment.split_once('=')?;
    let field = name.strip_prefix("RUSTFS_")?;
    if field.is_empty()
        || !field.bytes().all(|b| {
            b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
    {
        return None;
    }

    // A sensitive field can sit between a subsystem prefix and a named target suffix.
    let field = format!("_{}_", field.to_ascii_lowercase().replace(['-', '.'], "_"));
    let sensitive = has_sensitive_keyword(&field)
        || SENSITIVE_FIELD_NAMES
            .iter()
            .any(|key| field.contains(&format!("_{key}_")));
    let value = if sensitive && !value.is_empty() {
        "*redacted*"
    } else {
        value
    };
    Some(format!("# {name}={value}"))
}

fn redacted_value(key: &str, value: &str) -> String {
    if is_sensitive_key(key) && !value.is_empty() {
        "*redacted*".to_string()
    } else {
        value.to_string()
    }
}

fn document_map(
    directives: impl IntoIterator<Item = ParsedDirective>,
) -> BTreeMap<(String, String), String> {
    let mut values = BTreeMap::new();
    for directive in directives {
        for (key, value) in directive.entries {
            if let Some(value) = value {
                values.insert((directive.scope.clone(), key), value);
            }
        }
    }
    values
}

/// Validate the syntax accepted by the RustFS config mutation endpoints.
pub fn validate_config_directive(input: &str, allow_bare_keys: bool) -> Result<()> {
    parse_directives(input, allow_bare_keys).map(|_| ())
}

/// Return subsystem/key pairs without exposing configuration values.
pub fn config_document_fields(input: &str) -> Result<Vec<(String, String)>> {
    let mut fields = Vec::new();
    for directive in parse_directives(input, false)? {
        let subsystem = directive
            .scope
            .split_once(':')
            .map_or(directive.scope.as_str(), |(value, _)| value)
            .to_string();
        for (key, _) in directive.entries {
            fields.push((subsystem.clone(), key));
        }
    }
    Ok(fields)
}

/// Subsystems available to both V5 configuration sections and directive writes.
pub const EDITABLE_CONFIG_SUBSYSTEMS: &[&str] = &[
    "scanner",
    "heal",
    "storage_class",
    "s3vectors_maintenance",
    "identity_openid",
];

fn editable_directive(row: &ParsedDirective) -> bool {
    let subsystem = row
        .scope
        .split_once(':')
        .map_or(row.scope.as_str(), |(name, _)| name);
    EDITABLE_CONFIG_SUBSYSTEMS.contains(&subsystem)
}

fn parse_import(input: &str) -> Result<Vec<ParsedDirective>> {
    let directives = parse_directives(input, false)?;
    for directive in &directives {
        if !editable_directive(directive) {
            return Err(Error::Config(format!(
                "Only these configuration sections are editable through Admin V5: {}.",
                EDITABLE_CONFIG_SUBSYSTEMS.join(", ")
            )));
        }
        for (_, value) in &directive.entries {
            if value.as_deref() == Some("*redacted*") {
                return Err(Error::Config(
                    "Redacted secret placeholders cannot be imported".to_string(),
                ));
            }
        }
    }
    Ok(directives)
}

/// Reject non-editable sections and redaction markers before contacting the server.
pub fn validate_config_import(input: &str) -> Result<()> {
    parse_import(input).map(|_| ())
}

/// Redact secret-bearing fields in a RustFS line-oriented configuration document.
pub fn redact_config_document(input: &str) -> String {
    input
        .lines()
        .filter_map(redact_config_line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact_config_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    match parse_directives(trimmed, true) {
        Ok(mut directives) if directives.len() == 1 => {
            let directive = directives
                .pop()
                .expect("one parsed directive was checked above");
            let entries = directive
                .entries
                .into_iter()
                .map(|(key, value)| match value {
                    Some(value) => format!(
                        "{key}=\"{}\"",
                        escape_config_value(&redacted_value(&key, &value))
                    ),
                    None => key,
                })
                .collect::<Vec<_>>();
            Some(if entries.is_empty() {
                directive.scope
            } else {
                format!("{} {}", directive.scope, entries.join(" "))
            })
        }
        _ => Some(redact_unparseable_line(trimmed)),
    }
}

fn redact_unparseable_line(line: &str) -> String {
    for (delimiter_index, _) in line.match_indices('=') {
        let prefix = &line[..delimiter_index];
        let end = prefix.trim_end().len();
        let start = prefix[..end]
            .rfind(|character: char| {
                !(character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.'))
            })
            .map_or(0, |index| index + 1);
        if is_sensitive_key(&prefix[start..end]) {
            return format!("{}=\"*redacted*\"", &line[..delimiter_index]);
        }
    }
    line.to_string()
}

fn escape_config_value(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn change(
    scope: String,
    key: String,
    before: Option<String>,
    after: Option<String>,
) -> ConfigChange {
    let sensitive = is_sensitive_key(&key);
    let before = before.map(|value| redacted_value(&key, &value));
    let after = after.map(|value| redacted_value(&key, &value));
    ConfigChange {
        scope,
        key,
        before,
        after,
        sensitive,
    }
}

/// Build a client-side preflight diff for a set or delete mutation.
pub fn config_mutation_diff(current: &str, directive: &str, delete: bool) -> Result<ConfigDiff> {
    let current_values = document_map(parse_directives(current, false)?);
    let directives = parse_directives(directive, delete)?;
    let mut changes = Vec::new();

    for directive in directives {
        if delete && directive.entries.is_empty() {
            for ((scope, key), before) in current_values
                .iter()
                .filter(|((scope, _), _)| scope == &directive.scope)
            {
                changes.push(change(
                    scope.clone(),
                    key.clone(),
                    Some(before.clone()),
                    None,
                ));
            }
            continue;
        }

        for (key, after) in directive.entries {
            let before = current_values
                .get(&(directive.scope.clone(), key.clone()))
                .cloned();
            if delete {
                if before.is_some() {
                    changes.push(change(directive.scope.clone(), key, before, None));
                }
            } else if before != after {
                changes.push(change(directive.scope.clone(), key, before, after));
            }
        }
    }

    Ok(ConfigDiff {
        changes,
        replaces_full_config: false,
    })
}

/// V5 REPLACE resets only the editable sections. All other sections are preserved.
pub fn config_import_diff(current: &str, replacement: &str) -> Result<ConfigDiff> {
    let mut current = if current.trim().is_empty() {
        Vec::new()
    } else {
        parse_directives(current, false)?
    };
    current.retain(editable_directive);
    Ok(replacement_diff(current, parse_import(replacement)?))
}

/// Preview the full revision when a history entry includes its configuration.
pub fn config_restore_diff(current: &str, revision: &str) -> Result<ConfigDiff> {
    Ok(replacement_diff(
        parse_directives(current, false)?,
        parse_directives(revision, false)?,
    ))
}

fn replacement_diff(
    current: Vec<ParsedDirective>,
    replacement: Vec<ParsedDirective>,
) -> ConfigDiff {
    let current_values = document_map(current);
    let replacement_values = document_map(replacement);
    let keys = current_values
        .keys()
        .chain(replacement_values.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut changes = Vec::new();
    for (scope, key) in keys {
        let before = current_values.get(&(scope.clone(), key.clone())).cloned();
        let after = replacement_values
            .get(&(scope.clone(), key.clone()))
            .cloned();
        if before != after {
            changes.push(change(scope, key, before, after));
        }
    }
    ConfigDiff {
        changes,
        replaces_full_config: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_import_rejects_protected_rows_even_when_unchanged() {
        let target = "notify_webhook:primary enable=on queue_limit=10";
        let current = format!("scanner cycle=60\n{target}");
        for rows in [
            target.to_owned(),
            format!("{target}\n{target}"),
            "notify_webhook:primary enable=on\nnotify_webhook:primary queue_limit=10".into(),
            "notify_webhook:primary queue_limit=10 enable=on".into(),
            "notify_webhook:primary enable=on enable=on queue_limit=10".into(),
            "identity_ldap".into(),
            "notify_webhook:primary".into(),
            "audit_webhook:logs enable=on".into(),
            "identity_ldap server_addr=ldaps://example.invalid:636".into(),
            "other_subsystem example=value".into(),
        ] {
            let input = format!("scanner cycle=61\n{rows}");
            assert!(config_import_diff(&current, &input).is_err(), "{rows}");
            assert!(validate_config_import(&input).is_err(), "{rows}");
        }
        assert!(config_import_diff(&current, target).is_err());
        let restored = config_restore_diff(&current, "scanner cycle=60").unwrap();
        assert_eq!(restored.changes.len(), 2);
    }

    #[test]
    fn config_import_only_resets_omitted_editable_subsystems() {
        let editable = concat!(
            "scanner cycle=60\nheal bitrot_cycle=86400\nstorage_class standard=EC:2\n",
            "s3vectors_maintenance enable=on\nidentity_openid:work config_url=https://issuer.invalid/discovery"
        );
        let current = format!(
            "{editable}\nnotify_webhook:primary enable=on\naudit_webhook:logs enable=on\nidentity_ldap enable=on\nother_subsystem example=value"
        );
        assert!(validate_config_import(editable).is_ok());
        assert!(
            config_import_diff(&current, editable)
                .unwrap()
                .changes
                .is_empty()
        );
        let diff = config_import_diff(&current, "scanner cycle=61").unwrap();
        assert!(diff.replaces_full_config);
        assert_eq!(diff.changes.len(), 5);
        assert_eq!(diff.changes.iter().filter(|c| c.after.is_none()).count(), 4);
        assert!(
            diff.changes
                .iter()
                .any(|c| c.scope == "scanner" && c.after.as_deref() == Some("61"))
        );
    }

    #[test]
    fn config_import_can_populate_an_empty_export_but_not_import_empty_input() {
        let diff = config_import_diff("", "scanner cycle=61").unwrap();
        assert_eq!(diff.changes.len(), 1);
        assert!(diff.changes[0].before.is_none());
        assert!(config_import_diff("scanner cycle=60", "  ").is_err());
    }

    #[test]
    fn validates_assignments_without_echoing_secret_values() {
        assert!(validate_config_directive("scanner speed=fast", false).is_ok());
        let error = validate_config_directive("identity_openid client_secret", false)
            .expect_err("missing assignment must fail");
        assert!(!error.to_string().contains("super-secret"));
    }

    #[test]
    fn redacts_secret_fields_and_preserves_non_secret_values() {
        let redacted = redact_config_document(
            "identity_openid client_id=console client_secret=super-secret\nscanner speed=fast",
        );
        assert!(redacted.contains("client_id=\"console\""));
        assert!(redacted.contains("client_secret=\"*redacted*\""));
        assert!(redacted.contains("speed=\"fast\""));
        assert!(!redacted.contains("super-secret"));
    }

    #[test]
    fn config_get_preserves_only_env_assignments_and_redacts_named_target_secrets() {
        let document = ConfigDocument {
            etag: String::new(),
            content: concat!(
                "# no assignment\n",
                "# RUSTFS_SCANNER_SPEED\n",
                "# RUSTFS_SCANNER_SPEED extra=discard\n",
                "# OTHER_VARIABLE=discard\n",
                "# RUSTFS_SCANNER_SPEED=slow\n",
                "scanner speed=default\n",
                "#RUSTFS_NOTIFY_WEBHOOK_COMMENT_PRIMARY= a=b  \n",
                "# RUSTFS_NOTIFY_WEBHOOK_TLS_CLIENT_KEY_PRIMARY=named-secret\n",
                "# RUSTFS_NOTIFY_WEBHOOK_AUTH_TOKEN_PRIMARY=token-secret\n",
                "notify_webhook:primary queue_limit=100",
            )
            .into(),
        };
        assert_eq!(
            document.redacted_with_env_overrides(),
            concat!(
                "# RUSTFS_SCANNER_SPEED=slow\n",
                "scanner speed=\"default\"\n",
                "# RUSTFS_NOTIFY_WEBHOOK_COMMENT_PRIMARY= a=b  \n",
                "# RUSTFS_NOTIFY_WEBHOOK_TLS_CLIENT_KEY_PRIMARY=*redacted*\n",
                "# RUSTFS_NOTIFY_WEBHOOK_AUTH_TOKEN_PRIMARY=*redacted*\n",
                "notify_webhook:primary queue_limit=\"100\"",
            )
        );
        assert_eq!(
            redact_config_document(&document.content),
            "scanner speed=\"default\"\nnotify_webhook:primary queue_limit=\"100\""
        );
    }

    #[test]
    fn redacts_connection_and_key_credentials_conservatively() {
        let redacted = redact_config_document(
            "notify_postgres connection_string=postgres://user:pass@db dsn=postgres://db \
             api_key=api-secret account_key=account-secret access_key=access-secret",
        );

        for secret in [
            "postgres://user:pass@db",
            "postgres://db",
            "api-secret",
            "account-secret",
            "access-secret",
        ] {
            assert!(!redacted.contains(secret));
        }
        assert_eq!(redacted.matches("*redacted*").count(), 5);
    }

    #[test]
    fn malformed_lines_are_preserved_unless_they_contain_secrets() {
        let redacted = redact_config_document(
            "scanner speed=\"unfinished\nidentity_openid client_secret=must-not-leak \"unterminated",
        );

        assert!(redacted.contains("scanner speed=\"unfinished"));
        assert!(redacted.contains("client_secret=\"*redacted*\""));
        assert!(!redacted.contains("must-not-leak"));
        assert!(!redacted.contains("unterminated"));
        assert!(!redacted.contains("<redacted invalid configuration>"));
    }

    #[test]
    fn set_diff_redacts_both_secret_sides() {
        let diff = config_mutation_diff(
            "identity_openid client_secret=old client_id=console",
            "identity_openid client_secret=new",
            false,
        )
        .expect("build set diff");
        assert_eq!(diff.changes.len(), 1);
        assert_eq!(diff.changes[0].before.as_deref(), Some("*redacted*"));
        assert_eq!(diff.changes[0].after.as_deref(), Some("*redacted*"));
    }

    #[test]
    fn delete_diff_reports_only_present_keys() {
        let diff =
            config_mutation_diff("scanner speed=fast cycle=10", "scanner speed missing", true)
                .expect("build delete diff");
        assert_eq!(diff.changes.len(), 1);
        assert_eq!(diff.changes[0].key, "speed");
        assert_eq!(diff.changes[0].after, None);
    }

    #[test]
    fn full_target_delete_reports_every_present_key() {
        let diff = config_mutation_diff("scanner speed=fast cycle=10", "scanner", true)
            .expect("build full target delete diff");

        assert_eq!(diff.changes.len(), 2);
        assert!(diff.changes.iter().all(|change| change.after.is_none()));
    }

    #[test]
    fn import_diff_reports_additions_changes_and_removals() {
        let diff = config_import_diff("scanner speed=fast cycle=10", "scanner speed=slow delay=1")
            .expect("build import diff");
        assert!(diff.replaces_full_config);
        assert_eq!(diff.changes.len(), 3);
    }

    #[test]
    fn redaction_preserves_quoted_value_semantics() {
        let redacted = redact_config_document(
            r#"identity_openid client_id="console app" client_secret="s3cr\"et""#,
        );
        assert!(redacted.contains(r#"client_id="console app""#));
        assert!(redacted.contains(r#"client_secret="*redacted*""#));
        assert!(validate_config_directive(&redacted, false).is_ok());
    }

    #[test]
    fn import_rejects_redacted_secret_placeholders() {
        assert!(validate_config_import("scanner speed=*redacted*").is_err());
        assert!(validate_config_import("scanner speed=normal").is_ok());
        let error = validate_config_import(
            r#"identity_openid client_id="console" client_secret="*redacted*""#,
        )
        .expect_err("redacted secrets must not be imported");
        assert_eq!(error.exit_code(), 2);
    }
}
