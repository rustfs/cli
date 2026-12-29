//! Output and durable local receipts shared by recovery commands.

use std::io::{Read, Write};
use std::path::Path;

use rc_core::{Error, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::exit_code::ExitCode;
use crate::output::Formatter;

#[derive(Serialize)]
pub(super) struct Output<'a, T: Serialize> {
    schema_version: u8,
    #[serde(rename = "type")]
    output_type: &'a str,
    status: &'a str,
    message: &'a str,
    data: &'a T,
}

pub(super) fn output<T: Serialize>(
    kind: &str,
    status: &str,
    message: &str,
    data: &T,
    formatter: &Formatter,
) {
    if formatter.is_json() {
        formatter.json(&Output {
            schema_version: 3,
            output_type: kind,
            status,
            message,
            data,
        });
    } else {
        formatter.println(message);
    }
}

pub(super) fn error(kind: &str, error: &Error, unknown: bool, formatter: &Formatter) -> ExitCode {
    error_with_message(kind, error, unknown, &error.to_string(), formatter)
}

pub(super) fn error_with_message(
    kind: &str,
    error: &Error,
    unknown: bool,
    message: &str,
    formatter: &Formatter,
) -> ExitCode {
    let code = ExitCode::from_i32(error.exit_code()).unwrap_or(ExitCode::GeneralError);
    if formatter.is_json() {
        let status = if unknown {
            "unknown"
        } else if kind == "mrf_observation" && matches!(error, Error::UnsupportedFeature(_)) {
            "unsupported"
        } else {
            "error"
        };
        formatter.json_error(&serde_json::json!({
            "schema_version": 3, "type": kind, "status": status,
            "error": { "message": message, "exit_code": code.as_i32(), "automatic_retry": false }
        }));
    } else {
        formatter.error_with_code(code, message);
    }
    code
}

/// Addresses resolved once from the alias. Never construct a client from receipt contents.
#[derive(Clone, Copy)]
pub(super) struct Endpoints<'a> {
    pub data: &'a str,
    pub admin: &'a str,
}

impl Endpoints<'_> {
    pub fn matches(
        self,
        version: u32,
        data: &str,
        admin: Option<&str>,
        deployment: Option<&str>,
    ) -> Result<bool> {
        if !matches_endpoint(data, self.data)? {
            return Ok(false);
        }
        match (version, admin, deployment) {
            // Historical receipts identified only the data endpoint. AdminClient
            // requires an explicit mapping even for a single-address deployment.
            (1, None, None) => Ok(true),
            (2, Some(admin), Some(id)) => Ok(matches_endpoint(admin, self.admin)?
                && rc_core::admin::recovery::validate_recovery_uuid(id).is_ok()),
            _ => Ok(false),
        }
    }
}

pub(super) fn confirm_deployment(expected: Option<&str>, observed: Option<&str>) -> Result<()> {
    if expected.is_some() && expected != observed {
        return Err(Error::Conflict(
            "the management deployment differs from the saved receipt".into(),
        ));
    }
    Ok(())
}

pub(super) fn require_deployment(observed: Option<&str>) -> Result<&str> {
    observed.ok_or_else(|| Error::UnsupportedFeature(
        "Management endpoint did not confirm its deployment. Only read-only receipt checks are available.".into()
    ))
}

pub(super) fn safe_endpoint(endpoint: &str) -> Result<String> {
    let mut url = url::Url::parse(endpoint)?;
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string())
}

pub(super) fn matches_endpoint(saved: &str, configured: &str) -> Result<bool> {
    let saved_url = url::Url::parse(saved)
        .map_err(|_| Error::InvalidPath("invalid recovery receipt endpoint".into()))?;
    let configured = safe_endpoint(configured)?;
    let normalized = saved_url.as_str();
    Ok(matches!(saved_url.scheme(), "http" | "https")
        && saved_url.host_str().is_some()
        && saved_url.username().is_empty()
        && saved_url.password().is_none()
        && saved_url.query().is_none()
        && saved_url.fragment().is_none()
        && normalized.strip_suffix('/').unwrap_or(normalized)
            == configured.strip_suffix('/').unwrap_or(&configured))
}

pub(super) fn read_json<T: DeserializeOwned>(path: &Path, limit: u64) -> Result<T> {
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(Error::InvalidPath("expected a regular JSON file".into()));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::InvalidPath(
            "JSON file exceeds the command's size limit".into(),
        ));
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| Error::InvalidPath("invalid recovery JSON file".into()))
}

/// Reserve staging space before creating a remote job. Never clobber an existing receipt.
pub(super) fn prepare_receipt(path: &Path) -> Result<tempfile::NamedTempFile> {
    match path.symlink_metadata() {
        Ok(_) => {
            return Err(Error::Conflict(
                "receipt already exists; select a new path".into(),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(tempfile::NamedTempFile::new_in(parent(path))?)
}

pub(super) fn save_receipt<T: Serialize>(
    mut file: tempfile::NamedTempFile,
    path: &Path,
    value: &T,
) -> Result<()> {
    serde_json::to_writer_pretty(&mut file, value)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    std::fs::File::open(parent(path))?.sync_all()?;
    Ok(())
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

#[cfg(test)]
pub(super) mod test_support;
