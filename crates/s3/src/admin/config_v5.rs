//! Explicit, signed section operations. No discovery, retry, or legacy fallback here.

use super::{
    AdminClient, MAX_CONFIG_RESPONSE_BYTES, SensitiveRequestBody, config_applied,
    read_bounded_response_body, safe_config_error,
};
use bytes::Bytes;
use rc_core::{
    Error, Result,
    admin::{is_sensitive_config_key, recovery::validate_recovery_uuid},
};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
use urlencoding::encode;
use zeroize::Zeroizing;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminV5ConfigSection {
    pub name: String,
    pub values: BTreeMap<String, String>,
    pub secret_keys: Vec<String>,
    pub etag: String,
}

pub struct AdminV5ConfigWrite {
    pub section: AdminV5ConfigSection,
    pub applied_dynamically: bool,
}

#[derive(Deserialize, Serialize)]
pub struct AdminV5ConfigSchema {
    pub name: String,
    pub fields: Vec<AdminV5ConfigField>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminV5ConfigField {
    pub key: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub sensitive: bool,
    pub restart_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminV5ConfigRevisions {
    pub config_revisions: Vec<AdminV5ConfigRevision>,
    pub next_page_token: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminV5ConfigRevision {
    pub name: String,
    pub create_time: String,
    pub sections: Vec<String>,
}

#[derive(Serialize)]
struct Patch<'a> {
    name: &'a str,
    etag: &'a str,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    values: &'a BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    secrets: &'a BTreeMap<String, String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Reset<'a> {
    etag: &'a str,
    keys: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<&'a str>,
}

fn invalid() -> Error {
    Error::Config("Invalid Admin v5 configuration request".into())
}

fn unexpected() -> Error {
    Error::General("Invalid Admin v5 configuration response".into())
}

fn unknown_write() -> Error {
    Error::General(
        "Configuration change outcome is unknown. Read the section before trying again.".into(),
    )
}

fn member(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && !id.contains(['/', '\\'])
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}
fn field(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

fn revision(etag: &str) -> bool {
    etag.len() == 66
        && etag.starts_with('"')
        && etag.ends_with('"')
        && etag[1..65]
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn check_id(id: Option<&str>) -> Result<()> {
    if let Some(id) = id {
        validate_recovery_uuid(id)?;
        if id.as_bytes()[14] != b'4'
            || !matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
            || id.bytes().any(|c| c.is_ascii_uppercase())
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn private_value(value: &str) -> bool {
    value.contains("://") && value.contains(['@', '?', '#'])
}

fn usable(key: &str, value: &str, sensitive: bool) -> bool {
    field(key)
        && key != "comment"
        && !value.is_empty()
        && value.trim() == value
        && !value.chars().any(char::is_control)
        && !value.chars().all(|c| matches!(c, '*' | '•'))
        && !value
            .trim_matches(['*', '<', '>', '[', ']'])
            .eq_ignore_ascii_case("redacted")
        && (sensitive || (!is_sensitive_config_key(key) && !private_value(value)))
}

impl AdminV5ConfigField {
    /// Reject masked input and unknown enumerated values during preflight.
    pub fn validate_value(&self, value: &str) -> Result<()> {
        if !usable(&self.key, value, self.sensitive)
            || self
                .choices
                .as_ref()
                .is_some_and(|choices| !choices.iter().any(|choice| choice == value))
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl AdminV5ConfigSection {
    fn checked(mut self, id: &str) -> Result<Self> {
        if self.name != format!("configSections/{id}")
            || !revision(&self.etag)
            || !self.values.keys().all(|key| field(key))
            || !self
                .secret_keys
                .iter()
                .all(|key| field(key) && !self.values.contains_key(key))
        {
            return Err(unexpected());
        }
        self.values.retain(|key, value| {
            if is_sensitive_config_key(key) || private_value(value) {
                self.secret_keys.push(key.clone());
                return false;
            }
            true
        });
        Ok(self)
    }

    fn write_id(&self) -> Result<&str> {
        let id = self
            .name
            .strip_prefix("configSections/")
            .filter(|id| member(id))
            .ok_or_else(invalid)?;
        if !revision(&self.etag) {
            return Err(invalid());
        }
        Self::validate_write_scope(id)?;
        Ok(id)
    }

    /// Generic configuration writes cannot replace dedicated target operations.
    pub fn validate_write_scope(id: &str) -> Result<()> {
        if !matches!(
            id,
            "scanner" | "heal" | "storage_class" | "s3vectors_maintenance" | "identity_openid"
        ) && !id
            .strip_prefix("identity_openid:")
            .is_some_and(|target| member(target) && !matches!(target, "default" | "_"))
        {
            return Err(Error::UnsupportedFeature(
                "This section does not support Admin v5 configuration changes".into(),
            ));
        }
        Ok(())
    }
}

fn payload(request: &impl Serialize) -> Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    serde_json::to_writer(&mut *bytes, request).map_err(|_| invalid())?;
    Ok(bytes)
}

impl AdminClient {
    async fn config_v5<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Zeroizing<Vec<u8>>>,
    ) -> Result<(T, bool)> {
        let url = format!("{}/rustfs/admin/v5/{path}", self.endpoint);
        let bytes = body.as_ref().map(|b| b.as_slice()).unwrap_or_default();
        let headers = self.request_headers(bytes)?;
        let signed = self.sign_request(&method, &url, &headers, bytes).await?;
        let mut request = self.http_client.request(method, &url).headers(signed);
        if let Some(body) = body {
            // The request cannot be cloned for a transport retry.
            let bytes = Bytes::from_owner(SensitiveRequestBody(body));
            request = request.body(reqwest::Body::wrap(http_body_util::Full::new(bytes)));
        }
        let response = request
            .send()
            .await
            .map_err(|_| Error::Network("Admin v5 configuration request failed".into()))?;
        if response.status() != StatusCode::OK {
            return Err(safe_config_error(response.status()));
        }
        if !response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
        {
            return Err(unexpected());
        }
        let applied = config_applied(response.headers());
        let body = Zeroizing::new(
            read_bounded_response_body(
                response,
                MAX_CONFIG_RESPONSE_BYTES,
                "configuration response",
            )
            .await?,
        );
        Ok((
            serde_json::from_slice(&body).map_err(|_| unexpected())?,
            applied,
        ))
    }

    /// Read the persisted fields and their exact revision without revealing credentials.
    pub async fn get_v5_config_section(&self, id: &str) -> Result<AdminV5ConfigSection> {
        if !member(id) {
            return Err(invalid());
        }
        let (section, _) = self
            .config_v5::<AdminV5ConfigSection>(
                Method::GET,
                &format!("configSections/{}", encode(id)),
                None,
            )
            .await?;
        section.checked(id)
    }

    /// Read field types, sensitivity and restart requirements for a subsystem.
    pub async fn get_v5_config_schema(&self, subsystem: &str) -> Result<AdminV5ConfigSchema> {
        if !field(subsystem) || !member(subsystem) {
            return Err(invalid());
        }
        let (schema, _) = self
            .config_v5::<AdminV5ConfigSchema>(
                Method::GET,
                &format!("configSchemas/{}", encode(subsystem)),
                None,
            )
            .await?;
        let mut seen = BTreeSet::new();
        if schema.name != format!("configSchemas/{subsystem}")
            || !schema
                .fields
                .iter()
                .all(|f| field(&f.key) && seen.insert(&f.key))
        {
            return Err(unexpected());
        }
        Ok(schema)
    }

    /// Get one bounded page of references. No historical configuration values are returned.
    pub async fn list_v5_config_revisions(
        &self,
        section: Option<&str>,
        page_size: usize,
        token: Option<&str>,
    ) -> Result<AdminV5ConfigRevisions> {
        let mut path = format!("configRevisions?pageSize={page_size}");
        if let Some(section) = section {
            if !member(section) {
                return Err(invalid());
            }
            let id = serde_json::to_string(&format!("configSections/{section}"))
                .map_err(|_| invalid())?;
            path.push_str(&format!("&filter={}", encode(&format!("section = {id}"))));
        }
        if let Some(token) = token {
            if token.is_empty() {
                return Err(invalid());
            }
            path.push_str(&format!("&pageToken={}", encode(token)));
        }
        let (page, _) = self
            .config_v5::<AdminV5ConfigRevisions>(Method::GET, &path, None)
            .await?;
        if page
            .next_page_token
            .as_deref()
            .is_some_and(|next| next.is_empty() || Some(next) == token)
            || page.config_revisions.len()
                > if page_size == 0 {
                    50
                } else {
                    page_size.min(500)
                }
            || page.config_revisions.iter().any(|r| {
                !r.name
                    .strip_prefix("configRevisions/")
                    .is_some_and(|id| validate_recovery_uuid(id).is_ok())
                    || r.create_time.parse::<jiff::Timestamp>().is_err()
                    || !r
                        .sections
                        .iter()
                        .all(|s| s.strip_prefix("configSections/").is_some_and(member))
            })
        {
            return Err(unexpected());
        }
        Ok(page)
    }

    /// Patch only the supplied keys, with the etag from the original section.
    pub async fn update_v5_config_section(
        &self,
        section: &AdminV5ConfigSection,
        values: &BTreeMap<String, String>,
        secrets: &BTreeMap<String, String>,
        request_id: Option<&str>,
    ) -> Result<AdminV5ConfigWrite> {
        let id = section.write_id()?;
        check_id(request_id)?;
        let mut mask = Vec::new();
        for (group, entries) in [("values", values), ("secrets", secrets)] {
            for (key, value) in entries {
                if !usable(key, value, group == "secrets")
                    || (group == "values" && secrets.contains_key(key))
                {
                    return Err(invalid());
                }
                mask.push(format!("{group}.{key}"));
            }
        }
        if mask.is_empty() {
            return Err(invalid());
        }
        let mut path = format!(
            "configSections/{}?updateMask={}",
            encode(id),
            encode(&mask.join(","))
        );
        if let Some(request_id) = request_id {
            path.push_str(&format!("&requestId={request_id}"));
        }
        let body = payload(&Patch {
            name: &section.name,
            etag: &section.etag,
            values,
            secrets,
        })?;
        self.send_config_change(Method::PATCH, id, &path, body)
            .await
    }

    /// Reset explicitly selected keys. An empty selection never resets a section.
    pub async fn reset_v5_config_section(
        &self,
        section: &AdminV5ConfigSection,
        keys: &[String],
        request_id: Option<&str>,
    ) -> Result<AdminV5ConfigWrite> {
        let id = section.write_id()?;
        check_id(request_id)?;
        let mut seen = BTreeSet::new();
        if keys.is_empty()
            || !keys
                .iter()
                .all(|k| field(k) && k != "comment" && seen.insert(k))
        {
            return Err(invalid());
        }
        let body = payload(&Reset {
            etag: &section.etag,
            keys,
            request_id,
        })?;
        self.send_config_change(
            Method::POST,
            id,
            &format!("configSections/{}:reset", encode(id)),
            body,
        )
        .await
    }

    async fn send_config_change(
        &self,
        method: Method,
        id: &str,
        path: &str,
        body: Zeroizing<Vec<u8>>,
    ) -> Result<AdminV5ConfigWrite> {
        let (section, applied_dynamically) = self
            .config_v5::<AdminV5ConfigSection>(method, path, Some(body))
            .await
            .map_err(|error| match error {
                Error::Network(_) | Error::General(_) => unknown_write(),
                other => other,
            })?;
        Ok(AdminV5ConfigWrite {
            section: section.checked(id).map_err(|_| unknown_write())?,
            applied_dynamically,
        })
    }
}
