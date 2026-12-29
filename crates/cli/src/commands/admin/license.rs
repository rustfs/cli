//! Import downloaded files and signed links using a single authenticated cluster endpoint.

use super::get_admin_client;
use crate::exit_code::ExitCode;
use crate::output::Formatter;
use clap::Subcommand;
use rc_core::admin::license::{LicenseApi, LicenseReport, LicenseStatus, MAX_LICENSE_BYTES};
use rc_core::{Error, Result};
use std::io::IsTerminal;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use zeroize::Zeroizing;

#[derive(Subcommand)]
pub enum LicenseCommands {
    /// Print the deployment ID to use at checkout and the installed license status
    Show { alias: String },
    /// Verify and install a server license across the deployment
    Import {
        alias: String,
        /// Local file, signed HTTPS link, or '-' to read a link or license from stdin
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

pub async fn execute(command: LicenseCommands, formatter: &Formatter) -> ExitCode {
    let (alias, source) = match command {
        LicenseCommands::Show { alias } => (alias, None),
        LicenseCommands::Import { alias, source } => (alias, Some(Zeroizing::new(source))),
    };
    let client = match get_admin_client(&alias, formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let result = match source {
        Some(source) => import(&client, &source).await,
        None => client.show_license().await,
    };
    match result {
        Ok(report) => {
            if formatter.is_json() {
                formatter.json(&serde_json::json!({"schema_version": 3, "type": "server_license", "status":"success", "data":report}));
            } else {
                let status = match report.status {
                    LicenseStatus::Unconfigured => "UNCONFIGURED (no trusted server license key)",
                    LicenseStatus::Missing => "MISSING (no paid license installed)",
                    LicenseStatus::Active => "ACTIVE",
                    LicenseStatus::Expired => "EXPIRED",
                    LicenseStatus::NotYetValid => "NOT_YET_VALID",
                };
                formatter.println(&format!(
                    "Deployment ID: {}\nLicense: {status}",
                    report.deployment_id
                ));
                if let Some(id) = report.license_id {
                    formatter.println(&format!("License ID: {id}"));
                }
                if let Some(expiry) = report.expires_at {
                    formatter.println(&format!("Expires: {expiry}"));
                }
                if let Some(id) = report.key_id {
                    formatter.println(&format!("Trusted key ID: {id}"));
                }
            }
            ExitCode::Success
        }
        Err(error) => {
            let code = ExitCode::from_i32(error.exit_code()).unwrap_or(ExitCode::GeneralError);
            formatter.error_with_code(code, &error.to_string());
            code
        }
    }
}
