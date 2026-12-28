//! RustFS identity-provider administration.

use clap::{Args, Subcommand};
use rc_core::admin::OidcValidationRequest;
use rc_core::{Error, Result};

use serde_json::Value;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

use super::get_admin_client;
use crate::confirm::{Confirmation, confirm};
use crate::exit_code::ExitCode;
use crate::output::Formatter;

#[derive(Subcommand, Debug)]
pub enum IdpCommands {
    /// Inspect and validate OpenID Connect providers
    #[command(subcommand)]
    Openid(OpenidCommands),
}

#[derive(Subcommand, Debug)]
pub enum OpenidCommands {
    /// List effective OIDC provider configurations
    List(OidcListArgs),

    /// Display one effective OIDC provider configuration
    Get(OidcGetArgs),

    /// Validate OIDC discovery without saving configuration
    Validate(Box<OidcValidateArgs>),

    /// Create or replace an OIDC provider while preserving omitted fields
    Set(Box<OidcSetArgs>),

    /// Update an existing OIDC provider while preserving omitted fields
    Update(Box<OidcSetArgs>),

    /// Enable an existing OIDC provider
    Enable(OidcToggleArgs),

    /// Disable an existing OIDC provider
    Disable(OidcToggleArgs),

    /// Delete an editable OIDC provider after explicit confirmation
    Delete(OidcDeleteArgs),
}

#[derive(Args, Debug)]
pub struct OidcListArgs {
    /// Alias name of the server
    pub alias: String,
}

#[derive(Args, Debug)]
pub struct OidcGetArgs {
    /// Alias name of the server
    pub alias: String,

    /// Exact OIDC provider ID
    pub provider_id: String,
}

#[derive(Args, Debug)]
pub struct OidcValidateArgs {
    /// Alias name of the server
    pub alias: String,

    /// OIDC provider ID used only for validation
    pub provider_id: String,

    /// Provider issuer or discovery base URL
    #[arg(long)]
    pub config_url: String,

    /// OIDC client identifier
    #[arg(long)]
    pub client_id: String,

    /// Expected issuer URL, when it must differ from the configuration URL
    #[arg(long)]
    pub issuer: Option<String>,

    /// Requested scope; may be repeated and must include openid
    #[arg(long = "scope", default_values_t = [
        "openid".to_string(),
        "profile".to_string(),
        "email".to_string()
    ])]
    pub scopes: Vec<String>,

    /// Additional trusted token audience; may be repeated
    #[arg(long = "other-audience")]
    pub other_audiences: Vec<String>,

    /// Explicit callback URI
    #[arg(long)]
    pub redirect_uri: Option<String>,

    /// Require the explicit callback URI instead of a server-derived URI
    #[arg(long, requires = "redirect_uri")]
    pub static_redirect: bool,

    /// Policy claim name
    #[arg(long, default_value = "policy")]
    pub claim_name: String,

    /// Prefix applied to policy claims
    #[arg(long, default_value = "")]
    pub claim_prefix: String,

    /// Fixed fallback policy
    #[arg(long, default_value = "")]
    pub role_policy: String,

    /// Group claim name
    #[arg(long, default_value = "groups")]
    pub groups_claim: String,

    /// Roles claim name
    #[arg(long, default_value = "roles")]
    pub roles_claim: String,

    /// Email claim name
    #[arg(long, default_value = "email")]
    pub email_claim: String,

    /// Username claim name
    #[arg(long, default_value = "preferred_username")]
    pub username_claim: String,
}

#[derive(Args, Debug)]
pub struct OidcSetArgs {
    /// Alias name of the server
    pub alias: String,

    /// Exact OIDC provider ID
    pub provider_id: String,

    /// Provider issuer or discovery base URL
    #[arg(long)]
    pub config_url: Option<String>,

    /// OIDC client identifier
    #[arg(long)]
    pub client_id: Option<String>,

    /// Human-readable provider name
    #[arg(long)]
    pub display_name: Option<String>,

    /// Expected issuer URL
    #[arg(long, conflicts_with = "clear_issuer")]
    pub issuer: Option<String>,

    /// Remove an existing explicit issuer
    #[arg(long)]
    pub clear_issuer: bool,

    /// Requested scope; may be repeated and must include openid
    #[arg(long = "scope")]
    pub scopes: Vec<String>,

    /// Additional trusted token audience; may be repeated
    #[arg(long = "other-audience")]
    pub other_audiences: Vec<String>,

    /// Replace all additional trusted token audiences, including with an empty list
    #[arg(long)]
    pub replace_other_audiences: bool,

    /// Explicit callback URI
    #[arg(long, conflicts_with = "clear_redirect_uri")]
    pub redirect_uri: Option<String>,

    /// Remove an existing explicit callback URI
    #[arg(long)]
    pub clear_redirect_uri: bool,

    /// Require the explicit callback URI instead of a server-derived URI
    #[arg(long, conflicts_with = "dynamic_redirect")]
    pub static_redirect: bool,

    /// Use a server-derived callback URI
    #[arg(long)]
    pub dynamic_redirect: bool,

    /// Policy claim name
    #[arg(long)]
    pub claim_name: Option<String>,

    /// Prefix applied to policy claims
    #[arg(long)]
    pub claim_prefix: Option<String>,

    /// Fixed fallback policy
    #[arg(long)]
    pub role_policy: Option<String>,

    /// Group claim name
    #[arg(long)]
    pub groups_claim: Option<String>,

    /// Roles claim name
    #[arg(long)]
    pub roles_claim: Option<String>,

    /// Email claim name
    #[arg(long)]
    pub email_claim: Option<String>,

    /// Username claim name
    #[arg(long)]
    pub username_claim: Option<String>,

    /// Hide this provider from the login UI
    #[arg(long, conflicts_with = "show_in_ui")]
    pub hide_from_ui: bool,

    /// Show this provider in the login UI
    #[arg(long)]
    pub show_in_ui: bool,

    /// Read a replacement client secret from standard input
    #[arg(long, conflicts_with = "client_secret_file")]
    pub client_secret_stdin: bool,

    /// Read a replacement client secret from a protected regular file
    #[arg(long, value_name = "PATH")]
    pub client_secret_file: Option<PathBuf>,

    /// Acknowledge that the currently persisted client secret will be replaced
    #[arg(long)]
    pub replace_client_secret: bool,

    /// Validate and display the redacted change plan without saving
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct OidcToggleArgs {
    /// Alias name of the server
    pub alias: String,

    /// Exact OIDC provider ID
    pub provider_id: String,

    /// Validate and display the change without saving
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Args, Debug)]
pub struct OidcDeleteArgs {
    /// Alias name of the server
    pub alias: String,

    /// Exact OIDC provider ID
    pub provider_id: String,

    /// Confirm deletion without an interactive prompt
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Clone, Copy)]
enum MutationMode {
    Set,
    Update,
    Enable,
    Disable,
}

#[derive(Debug)]
enum ClientSecretSource {
    Stdin,
    File(PathBuf),
}

pub async fn execute(command: IdpCommands, formatter: &Formatter) -> ExitCode {
    match command {
        IdpCommands::Openid(command) => match command {
            OpenidCommands::List(args) => execute_list(args, formatter).await,
            OpenidCommands::Get(args) => execute_get(args, formatter).await,
            OpenidCommands::Validate(args) => execute_validate(*args, formatter).await,
            OpenidCommands::Set(args) => {
                execute_mutation(*args, MutationMode::Set, formatter).await
            }
            OpenidCommands::Update(args) => {
                execute_mutation(*args, MutationMode::Update, formatter).await
            }
            OpenidCommands::Enable(args) => {
                execute_toggle(args, MutationMode::Enable, formatter).await
            }
            OpenidCommands::Disable(args) => {
                execute_toggle(args, MutationMode::Disable, formatter).await
            }
            OpenidCommands::Delete(args) => execute_delete(args, formatter).await,
        },
    }
}

async fn execute_list(args: OidcListArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_oidc(None).await, formatter)
}

async fn execute_get(args: OidcGetArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(client.v5_oidc(Some(&args.provider_id)).await, formatter)
}

async fn execute_validate(args: OidcValidateArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let mut request =
        OidcValidationRequest::new(args.provider_id.clone(), args.config_url, args.client_id);
    request.issuer = args.issuer;
    request.scopes = args.scopes;
    request.other_audiences = args.other_audiences;
    request.redirect_uri = args.redirect_uri;
    request.redirect_uri_dynamic = !args.static_redirect;
    request.claim_name = args.claim_name;
    request.claim_prefix = args.claim_prefix;
    request.role_policy = args.role_policy;
    request.groups_claim = args.groups_claim;
    request.roles_claim = args.roles_claim;
    request.email_claim = args.email_claim;
    request.username_claim = args.username_claim;

    super::emit_v5(client.v5_oidc_validate(request).await, formatter)
}

async fn execute_mutation(
    args: OidcSetArgs,
    mode: MutationMode,
    formatter: &Formatter,
) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(v5_mutation(&client, args, mode).await, formatter)
}

async fn execute_toggle(
    args: OidcToggleArgs,
    mode: MutationMode,
    formatter: &Formatter,
) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    super::emit_v5(
        client
            .v5_oidc_change(
                &args.provider_id,
                serde_json::json!({"enabled":matches!(mode,MutationMode::Enable)}),
                false,
                args.dry_run,
            )
            .await,
        formatter,
    )
}

async fn execute_delete(args: OidcDeleteArgs, formatter: &Formatter) -> ExitCode {
    let client = match get_admin_client(&args.alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };

    if let Err(error) = confirm_delete_id(&args.provider_id, args.yes, formatter) {
        return super::emit_v5(Err(error), formatter);
    }
    super::emit_v5(client.v5_oidc_delete(&args.provider_id).await, formatter)
}

fn confirm_delete_id(id: &str, yes: bool, formatter: &Formatter) -> Result<()> {
    let prompt = format!("Delete OIDC provider '{}'? [y/N]", safe(id, formatter));
    confirm(
        &Confirmation {
            prompt: &prompt,
            requires_yes: "OIDC provider deletion requires --yes in non-interactive or JSON mode",
            declined: "OIDC provider deletion was declined",
        },
        yes,
        formatter,
    )
}

async fn v5_mutation(
    client: &rc_s3::AdminClient,
    args: OidcSetArgs,
    mode: MutationMode,
) -> Result<Value> {
    let source = resolve_secret_source(&args)?;
    let mut settings = serde_json::json!({"configUrl":args.config_url,"clientId":args.client_id,"displayName":args.display_name,"issuer":args.issuer,"redirectUri":args.redirect_uri,"claimName":args.claim_name,"claimPrefix":args.claim_prefix,"rolePolicy":args.role_policy,"groupsClaim":args.groups_claim,"rolesClaim":args.roles_claim,"emailClaim":args.email_claim,"usernameClaim":args.username_claim});
    if args.clear_issuer {
        settings["issuer"] = Value::String(String::new())
    }
    if args.clear_redirect_uri {
        settings["redirectUri"] = Value::String(String::new())
    }
    if !args.scopes.is_empty() {
        settings["scopes"] = serde_json::json!(args.scopes)
    }
    if args.replace_other_audiences || !args.other_audiences.is_empty() {
        settings["otherAudiences"] = serde_json::json!(args.other_audiences)
    }
    if args.static_redirect || args.dynamic_redirect {
        settings["redirectUriDynamic"] = Value::Bool(args.dynamic_redirect)
    }
    if args.hide_from_ui || args.show_in_ui {
        settings["hideFromUi"] = Value::Bool(args.hide_from_ui)
    }
    if let Some(values) = settings.as_object_mut() {
        values.retain(|_, v| !v.is_null())
    }
    let mut change = serde_json::json!({});
    if settings != serde_json::json!({}) {
        change["settings"] = settings
    }
    if let Some(source) = source {
        change["credentials"] = if args.dry_run {
            Value::Null
        } else {
            Value::String(read_client_secret(source)?.to_string())
        }
    }
    client
        .v5_oidc_change(
            &args.provider_id,
            change,
            matches!(mode, MutationMode::Set),
            args.dry_run,
        )
        .await
}

fn resolve_secret_source(args: &OidcSetArgs) -> Result<Option<ClientSecretSource>> {
    let source = if args.client_secret_stdin {
        Some(ClientSecretSource::Stdin)
    } else {
        args.client_secret_file
            .clone()
            .map(ClientSecretSource::File)
    };
    match (source.is_some(), args.replace_client_secret) {
        (true, false) => Err(Error::InvalidPath(
            "--replace-client-secret is required with a client secret input".to_string(),
        )),
        (false, true) => Err(Error::InvalidPath(
            "--replace-client-secret requires --client-secret-stdin or --client-secret-file"
                .to_string(),
        )),
        _ => Ok(source),
    }
}

const MAX_OIDC_SECRET_BYTES: u64 = 64 * 1024;

fn read_client_secret(source: ClientSecretSource) -> Result<Zeroizing<String>> {
    match source {
        ClientSecretSource::Stdin => {
            let stdin = std::io::stdin();
            read_secret_text(stdin.lock())
        }
        ClientSecretSource::File(path) => read_protected_secret_file(&path),
    }
}

fn read_protected_secret_file(path: &Path) -> Result<Zeroizing<String>> {
    let path_metadata = std::fs::symlink_metadata(path)
        .map_err(|_| Error::InvalidPath("Failed to inspect OIDC secret file".to_string()))?;
    if path_metadata.file_type().is_symlink() || !path_metadata.is_file() {
        return Err(Error::InvalidPath(
            "OIDC secret input must be a regular file, not a symlink".to_string(),
        ));
    }
    let file = File::open(path)
        .map_err(|_| Error::InvalidPath("Failed to open OIDC secret file".to_string()))?;
    let file_metadata = file
        .metadata()
        .map_err(|_| Error::InvalidPath("Failed to inspect opened OIDC secret file".to_string()))?;
    if !file_metadata.is_file() {
        return Err(Error::InvalidPath(
            "OIDC secret input must remain a regular file while opening".to_string(),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        if path_metadata.dev() != file_metadata.dev() || path_metadata.ino() != file_metadata.ino()
        {
            return Err(Error::InvalidPath(
                "OIDC secret file changed while being opened".to_string(),
            ));
        }
        if file_metadata.permissions().mode() & 0o077 != 0 {
            return Err(Error::InvalidPath(
                "OIDC secret file cannot grant group or other permissions".to_string(),
            ));
        }
    }
    read_secret_text(file)
}

fn read_secret_text(reader: impl Read) -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new(Vec::new());
    reader
        .take(MAX_OIDC_SECRET_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::InvalidPath("Failed to read OIDC client secret".to_string()))?;
    if bytes.len() as u64 > MAX_OIDC_SECRET_BYTES {
        return Err(Error::InvalidPath(format!(
            "OIDC client secret exceeds the {MAX_OIDC_SECRET_BYTES} byte limit"
        )));
    }
    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
        bytes.pop();
    }
    let value = std::str::from_utf8(&bytes)
        .map_err(|_| Error::InvalidPath("OIDC client secret must be UTF-8".to_string()))?;
    if value.is_empty() || value.contains(['\n', '\r', '\0']) {
        return Err(Error::InvalidPath(
            "OIDC client secret must contain one non-empty text line".to_string(),
        ));
    }
    Ok(Zeroizing::new(value.to_string()))
}

fn safe(value: &str, formatter: &Formatter) -> String {
    formatter.sanitize_text(value)
}
