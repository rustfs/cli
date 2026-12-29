//! Import downloaded files and signed links using a single authenticated cluster endpoint.

use super::{emit_observability_error, normalize_admin_alias};
use crate::exit_code::ExitCode;
use crate::output::Formatter;
use clap::Subcommand;
use rc_core::admin::license::{LicenseApi, LicenseReport, LicenseStatus, MAX_LICENSE_BYTES};
use rc_core::{AliasManager, Error, Result};
use rc_s3::AdminClient;
use std::io::IsTerminal;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use zeroize::Zeroizing;

const OUTPUT_TYPE: &str = "server_license";
const CAPABILITY: &str = "admin.server-license";

#[derive(Subcommand)]
pub enum LicenseCommands {
    /// Print the deployment ID for checkout and the installed support period
    Show { alias: String },
    /// Show purchased support in Console without changing storage features or capacity
    Import {
        alias: String,
        /// Local file, signed HTTPS link, or '-' to read a link or file from stdin
        source: String,
    },
}

impl std::fmt::Debug for LicenseCommands {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Show { .. } => "Show",
            Self::Import { .. } => "Import [redacted]",
        })
    }
}

async fn bounded(reader: impl AsyncRead + Unpin) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    reader
        .take(MAX_LICENSE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    checked(bytes)
}

fn checked(bytes: Zeroizing<Vec<u8>>) -> Result<Zeroizing<Vec<u8>>> {
    if bytes.is_empty() || bytes.len() > MAX_LICENSE_BYTES {
        return Err(Error::InvalidPath(
            "Expected a non-empty license up to 64 KiB".into(),
        ));
    }
    Ok(bytes)
}

async fn import(api: &dyn LicenseApi, source: &str) -> Result<LicenseReport> {
    let bytes = if source == "-" {
        let stdin = tokio::io::stdin().take(MAX_LICENSE_BYTES as u64 + 1);
        if std::io::stdin().is_terminal() {
            let mut line = Zeroizing::new(Vec::new());
            BufReader::new(stdin).read_until(b'\n', &mut line).await?;
            checked(line)?
        } else {
            bounded(stdin).await?
        }
    } else if source.contains("://") {
        checked(Zeroizing::new(source.as_bytes().to_vec()))?
    } else {
        let meta = tokio::fs::metadata(source).await?;
        if !meta.is_file() || meta.len() > MAX_LICENSE_BYTES as u64 {
            return Err(Error::InvalidPath(
                "Expected a regular license file up to 64 KiB".into(),
            ));
        }
        bounded(tokio::fs::File::open(source).await?).await?
    };
    let content = bytes.trim_ascii();
    if (source == "-" || source.contains("://")) && content.windows(3).any(|w| w == b"://") {
        let url = std::str::from_utf8(content)
            .map_err(|_| Error::InvalidPath("Invalid license link".into()))?;
        let token = Zeroizing::new(rc_s3::admin::license::download_license(url).await?);
        api.import_license(token.trim_ascii()).await
    } else {
        api.import_license(content).await
    }
}

fn admin_client(alias_name: &str) -> Result<AdminClient> {
    let alias_manager = AliasManager::new()?;
    let alias = alias_manager.get(normalize_admin_alias(alias_name))?;
    AdminClient::new(&alias)
}

pub async fn execute(command: LicenseCommands, formatter: &Formatter) -> ExitCode {
    let (alias, source, error_context) = match command {
        LicenseCommands::Show { alias } => (alias, None, "Failed to show support status"),
        LicenseCommands::Import { alias, source } => (
            alias,
            Some(Zeroizing::new(source)),
            "Failed to import support credential",
        ),
    };
    let client = match admin_client(&alias) {
        Ok(client) => client,
        Err(error) => {
            return emit_observability_error(
                OUTPUT_TYPE,
                CAPABILITY,
                error_context,
                &error,
                formatter,
            );
        }
    };
    let result = match source {
        Some(source) => import(&client, &source).await,
        None => client.show_license().await,
    };
    match result {
        Ok(report) => {
            if formatter.is_json() {
                formatter.json(&serde_json::json!({
                    "schema_version": 3,
                    "type": OUTPUT_TYPE,
                    "status": "success",
                    "data": report,
                }));
            } else {
                let status = match report.status {
                    LicenseStatus::Unconfigured => {
                        "UNCONFIGURED (no trusted service verification key)"
                    }
                    LicenseStatus::Missing => "MISSING (no support credential installed)",
                    LicenseStatus::Active => "ACTIVE",
                    LicenseStatus::Expired => "EXPIRED",
                    LicenseStatus::NotYetValid => "NOT_YET_VALID",
                };
                formatter.println(&format!(
                    "Deployment ID: {}\nLicense: {status}",
                    formatter.sanitize_text(&report.deployment_id)
                ));
                if let Some(id) = report.license_id {
                    formatter.println(&format!("License ID: {}", formatter.sanitize_text(&id)));
                }
                if let Some(plan) = report.plan_code {
                    formatter.println(&format!("Support plan: {}", formatter.sanitize_text(&plan)));
                }
                if let Some(start) = report.starts_at {
                    formatter.println(&format!("Starts: {}", formatter.sanitize_text(&start)));
                }
                if let Some(expiry) = report.expires_at {
                    formatter.println(&format!("Expires: {}", formatter.sanitize_text(&expiry)));
                }
                if let Some(id) = report.key_id {
                    formatter.println(&format!("Trusted key ID: {}", formatter.sanitize_text(&id)));
                }
            }
            ExitCode::Success
        }
        Err(error) => {
            emit_observability_error(OUTPUT_TYPE, CAPABILITY, error_context, &error, formatter)
        }
    }
}
