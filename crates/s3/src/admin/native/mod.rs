//! Signed, single-attempt Admin API v5 requests.
mod archive;
mod bucket;
mod kms;
mod site;
mod tier;
pub(super) use kms::kms_result;
mod cluster;
use super::*;
pub(super) use cluster::operation;
use serde_json::Value;
pub(super) mod iam;

pub(super) fn bad() -> Error {
    Error::General("Invalid Admin API v5 response".into())
}
pub(super) fn field<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().filter(|s| !s.is_empty()).ok_or_else(bad)
}
pub(super) fn id<'a>(name: &'a str, collection: &str) -> Result<&'a str> {
    name.strip_prefix(collection)
        .and_then(|v| v.strip_prefix('/'))
        .filter(|s| !s.is_empty() && !s.contains('/') && !matches!(*s, "." | ".."))
        .ok_or_else(bad)
}
pub(super) fn resource(collection: &str, name: &str) -> Result<String> {
    if name.is_empty()
        || name.contains('/')
        || matches!(name, "." | "..")
        || name.chars().any(char::is_control)
    {
        return Err(Error::General("Invalid Admin resource identifier".into()));
    }
    Ok(format!("{collection}/{}", urlencoding::encode(name)))
}
pub(super) fn revision(v: &Value) -> Result<&str> {
    checked_etag(field(v, "etag")?)
}
fn checked_etag(etag: &str) -> Result<&str> {
    if etag.len() < 3
        || !etag.starts_with('"')
        || !etag.ends_with('"')
        || etag[1..etag.len() - 1]
            .bytes()
            .any(|c| c <= 32 || c == 34 || c >= 127)
    {
        return Err(bad());
    }
    Ok(etag)
}

fn access_denied() -> Error {
    Error::Auth("Admin v5 access denied".into())
}

pub(super) fn unknown_write() -> Error {
    Error::Network(
        "The outcome is unknown. Inspect the resource or operation before retrying.".into(),
    )
}
impl AdminClient {
    pub(super) async fn v5_send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Vec<u8>>,
        content_type: &'static str,
    ) -> Result<reqwest::Response> {
        self.v5_send_preserving(method, path, query, body, content_type, None)
            .await
    }

    // Preserve a 403 response for reads with an explicitly authorized
    // alternative. All ordinary callers use v5_send and fail on denial.
    async fn v5_send_with_denial(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Vec<u8>>,
        content_type: &'static str,
    ) -> Result<reqwest::Response> {
        self.v5_send_preserving(
            method,
            path,
            query,
            body,
            content_type,
            Some(StatusCode::FORBIDDEN),
        )
        .await
    }

    pub(super) async fn v5_send_preserving(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Vec<u8>>,
        content_type: &'static str,
        preserve: Option<StatusCode>,
    ) -> Result<reqwest::Response> {
        let mut url = format!("{}/rustfs/admin/{path}", self.endpoint);
        for (i, (k, v)) in query.iter().enumerate() {
            url.push(if i == 0 { '?' } else { '&' });
            url.push_str(k);
            url.push('=');
            url.push_str(&urlencoding::encode(v));
        }
        let bytes = body.as_deref().unwrap_or_default();
        let mut headers = self.request_headers(bytes)?;
        if body.is_some() {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        }
        let signed = self.sign_request(&method, &url, &headers, bytes).await?;
        let read = method == Method::GET || method == Method::POST && path.ends_with(":search");
        let mut req = self.http_client.request(method, url).headers(signed);
        if let Some(body) = body {
            req = req.body(reqwest::Body::wrap(http_body_util::Full::new(Bytes::from(
                body,
            ))));
        }
        let unknown = || {
            Error::Network(if read {
                "Admin v5 request failed".into()
            } else {
                "Admin v5 request failed. The outcome is unknown. Inspect the resource or operation before retrying.".into()
            })
        };
        let response = req.send().await.map_err(|_| unknown())?;
        match response.status() {
            s if s.is_success() || preserve == Some(s) => Ok(response),
            StatusCode::PAYLOAD_TOO_LARGE => Err(Error::RequestRejected(
                "Admin v5 request exceeds the size limit".into(),
            )),
            StatusCode::UNAUTHORIZED => Err(Error::Auth(
                "Admin v5 authentication failed. Check or renew your credentials.".into(),
            )),
            StatusCode::FORBIDDEN => Err(access_denied()),
            StatusCode::NOT_FOUND => Err(Error::NotFound("Admin v5 resource not found".into())),
            status @ (StatusCode::BAD_REQUEST | StatusCode::CONFLICT)
                if path == "v5/tiers" || path.starts_with("v5/tiers/") =>
            {
                let document = read_bounded_response_body(response, 16 * 1024, "Admin v5")
                    .await
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                let matches = |kind: &str, reason: &str| {
                    document.as_ref().is_some_and(|doc| {
                        let error = &doc["error"];
                        error["code"] == status.as_u16()
                            && error["status"] == kind
                            && error["details"].as_array().is_some_and(|details| {
                                details.iter().any(|detail| {
                                    detail["domain"] == "admin.rustfs.com"
                                        && detail["reason"] == reason
                                })
                            })
                    })
                };
                if status == StatusCode::BAD_REQUEST {
                    if matches("INVALID_ARGUMENT", "TIER_INVALID_CREDENTIALS") {
                        return Err(Error::RequestRejected(
                            "Remote tier credentials were rejected.".into(),
                        ));
                    }
                    return Err(Error::General(format!(
                        "Admin v5 request rejected ({status})"
                    )));
                }
                Err(Error::Conflict(
                    if matches("FAILED_PRECONDITION", "TIER_IN_USE") {
                        "The tier is still in use.".into()
                    } else {
                        "Admin v5 conflict. Refresh the resource before retrying.".into()
                    },
                ))
            }
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => Err(Error::Conflict(
                "Admin v5 conflict. Refresh the resource before retrying.".into(),
            )),
            StatusCode::NOT_IMPLEMENTED | StatusCode::METHOD_NOT_ALLOWED => Err(
                Error::UnsupportedFeature("Admin v5 method unavailable".into()),
            ),
            s if s.is_server_error() => Err(unknown()),
            s => Err(Error::General(format!("Admin v5 request rejected ({s})"))),
        }
    }
    pub(super) async fn v5(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Value> {
        let bytes = body.as_ref().map(serde_json::to_vec).transpose()?;
        let write = method != Method::GET && !(method == Method::POST && path.ends_with(":search"));
        let response = self
            .v5_send(
                method,
                &format!("v5/{path}"),
                query,
                bytes,
                "application/json",
            )
            .await?;
        Self::v5_json(response, write).await
    }

    async fn v5_json(response: reqwest::Response, write: bool) -> Result<Value> {
        let bytes = read_bounded_response_body(response, 16 * 1024 * 1024, "Admin v5")
            .await
            .map_err(|e| if write { unknown_write() } else { e })?;
        if bytes.is_empty() {
            return Ok(json!({}));
        }
        serde_json::from_slice(&bytes).map_err(|_| if write { unknown_write() } else { bad() })
    }
    pub(super) async fn v5_get(&self, path: &str) -> Result<Value> {
        self.v5(Method::GET, path, &[], None).await
    }
    pub(super) async fn v5_post(&self, path: &str, body: Value) -> Result<Value> {
        self.v5(Method::POST, path, &[], Some(body)).await
    }
    pub(super) async fn v5_resource(&self, collection: &str, name: &str) -> Result<Value> {
        let obj = self.v5_get(&resource(collection, name)?).await?;
        if id(field(&obj, "name")?, collection)? != name {
            return Err(bad());
        }
        Ok(obj)
    }
    pub(super) async fn v5_delete(&self, collection: &str, name: &str) -> Result<()> {
        let obj = self.v5_resource(collection, name).await?;
        self.v5(
            Method::DELETE,
            &resource(collection, name)?,
            &[("etag", revision(&obj)?)],
            None,
        )
        .await
        .map(|_| ())
    }
    pub(super) async fn pages(
        &self,
        path: &str,
        key: &str,
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Vec<Value>> {
        Ok(self.pages_with_snapshot(path, key, query, body).await?.0)
    }

    async fn pages_with_snapshot(
        &self,
        path: &str,
        key: &str,
        query: &[(&str, &str)],
        mut body: Option<Value>,
    ) -> Result<(Vec<Value>, Option<String>)> {
        let mut snapshot = None;
        let mut rows = Vec::new();
        let mut tokens = std::collections::HashSet::new();
        let mut token = String::new();
        for _ in 0..1024 {
            let mut q = query.to_vec();
            if !token.is_empty() {
                if let Some(b) = body.as_mut() {
                    b["pageToken"] = json!(token)
                } else {
                    q.push(("pageToken", &token));
                }
            }
            let mut page = self
                .v5(
                    if body.is_some() {
                        Method::POST
                    } else {
                        Method::GET
                    },
                    path,
                    &q,
                    body.clone(),
                )
                .await?;
            if path == "pools" {
                let current = page
                    .get("snapshotEtag")
                    .map(|_| {
                        field(&page, "snapshotEtag")
                            .and_then(checked_etag)
                            .map(str::to_owned)
                    })
                    .transpose()?;
                if !token.is_empty() && snapshot != current {
                    return Err(Error::Conflict(
                        "Pool topology changed during pagination".into(),
                    ));
                }
                snapshot = current;
            }
            rows.append(page[key].as_array_mut().ok_or_else(bad)?);
            if rows.len() > 100_000 {
                return Err(bad());
            }
            match page.get("nextPageToken") {
                None => return Ok((rows, snapshot)),
                Some(Value::String(t)) if t.is_empty() => return Ok((rows, snapshot)),
                Some(Value::String(t)) if t.len() <= 16384 && tokens.insert(t.clone()) => {
                    token = t.clone()
                }
                _ => return Err(bad()),
            }
        }
        Err(bad())
    }
}
