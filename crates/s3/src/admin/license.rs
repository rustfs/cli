//! The signed download uses its own TLS client, never the cluster alias or its credentials.

use super::{AdminClient, BoundedJsonResponse, read_bounded_response_body};
use rc_core::admin::license::{LicenseApi, LicenseReport, LicenseStatus, MAX_LICENSE_BYTES};
use rc_core::{Error, Result};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Client, Method, StatusCode, Url};
use std::time::Duration;

const RESPONSE: BoundedJsonResponse = BoundedJsonResponse {
    max_bytes: 8192,
    name: "Server license",
    error_mapper: map_license_error,
};

fn map_license_error(_: &AdminClient, status: StatusCode, _: &str) -> Error {
    match status {
        StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => {
            Error::Auth("Server license permission denied".into())
        }
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
            Error::UnsupportedFeature("Server license API unavailable".into())
        }
        StatusCode::BAD_REQUEST => Error::InvalidPath(
            "Check the license signature, deployment ID and validity period".into(),
        ),
        StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => {
            Error::Conflict("License conflicts with the installed grant".into())
        }
        _ => Error::Network(
            "Server license unavailable. Check the node's trusted key and run 'rc admin license show' before retrying"
                .into(),
        ),
    }
}

impl AdminClient {
    async fn request_license(&self, method: Method, body: Option<&[u8]>) -> Result<LicenseReport> {
        let mut headers = HeaderMap::new();
        if body.is_some() {
            headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
        }
        let (bytes, _) = self
            .request_bounded_bytes_url_with_headers(
                method,
                self.admin_url("/license"),
                None,
                body,
                RESPONSE,
                headers,
            )
            .await?;
        // Deserialization errors can echo attacker-controlled field or variant names.
        serde_json::from_slice(&bytes)
            .map_err(|_| Error::General("Server returned an invalid license response".into()))
    }
}

#[async_trait::async_trait]
impl LicenseApi for AdminClient {
    async fn show_license(&self) -> Result<LicenseReport> {
        self.request_license(Method::GET, None).await
    }

    async fn import_license(&self, bytes: &[u8]) -> Result<LicenseReport> {
        if bytes.is_empty() || bytes.len() > MAX_LICENSE_BYTES {
            return Err(Error::InvalidPath(
                "Expected a non-empty license up to 64 KiB".into(),
            ));
        }
        let report = self.request_license(Method::PUT, Some(bytes)).await?;
        if report.status != LicenseStatus::Active
            || report.license_id.is_none()
            || report.expires_at.is_none()
        {
            return Err(Error::General(
                "Server did not confirm an active license".into(),
            ));
        }
        Ok(report)
    }
}

/// Fetch a short-lived HTTPS link locally, without forwarding it to RustFS.
pub async fn download_license(source: &str) -> Result<Vec<u8>> {
    download_with_client(
        source,
        crate::client::with_bundled_tls_roots(Client::builder())?,
    )
    .await
}

async fn download_with_client(source: &str, builder: reqwest::ClientBuilder) -> Result<Vec<u8>> {
    let invalid = || {
        Error::InvalidPath(
            "Expected an HTTPS license link without credentials or a fragment".into(),
        )
    };
    if source.len() > 8192 || source.chars().any(char::is_whitespace) {
        return Err(invalid());
    }
    let url = Url::parse(source).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    let failed = || {
        Error::Network("License download failed. Check the connection or request a new link".into())
    };
    let client = builder
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|_| failed())?;
    let response = client.get(url).send().await.map_err(|_| failed())?;
    if response.status() != StatusCode::OK {
        return Err(failed());
    }
    read_bounded_response_body(response, MAX_LICENSE_BYTES, "Server license")
        .await
        .map_err(|_| failed())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{TlsAcceptor, rustls};

    #[tokio::test]
    async fn signed_https_download_is_bounded_and_never_follows_redirects() {
        let pair = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let root = reqwest::Certificate::from_der(pair.cert.der()).unwrap();
        let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![pair.cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der()).into(),
        )
        .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "https://localhost:{}/file?signature=secret%2Bvalue&expires=100",
            listener.local_addr().unwrap().port()
        );
        let server = tokio::spawn(async move {
            for reply in [
                "200 OK\r\nContent-Length: 5\r\n\r\ntoken".to_owned(),
                "302 Found\r\nLocation: /other\r\nContent-Length: 0\r\n\r\n".to_owned(),
                format!(
                    "200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10001\r\n{}\r\n0\r\n\r\n",
                    "x".repeat(MAX_LICENSE_BYTES + 1)
                ),
                "403 Forbidden\r\nContent-Length: 6\r\n\r\nsecret".to_owned(),
            ] {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut stream = acceptor.accept(tcp).await.unwrap();
                let mut request = vec![0; 4096];
                let size = stream.read(&mut request).await.unwrap();
                let head = std::str::from_utf8(&request[..size]).unwrap();
                assert!(
                    head.starts_with("GET /file?signature=secret%2Bvalue&expires=100 HTTP/1.1\r\n")
                );
                assert!(!head.to_ascii_lowercase().contains("authorization:"));
                stream
                    .write_all(format!("HTTP/1.1 {reply}").as_bytes())
                    .await
                    .unwrap();
                let _ = stream.shutdown().await;
            }
        });
        let fetch = || {
            download_with_client(
                &url,
                Client::builder().tls_certs_only([root.clone()]).no_proxy(),
            )
        };
        assert_eq!(fetch().await.unwrap(), b"token");
        for _ in 0..3 {
            let error = fetch().await.unwrap_err();
            assert!(!error.to_string().contains("secret"));
        }
        server.await.unwrap();
    }

    async fn start_mock_admin(
        responses: Vec<(&'static str, &'static str)>,
    ) -> (AdminClient, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0_u8; 4096];
                let header_end = loop {
                    let read = stream.read(&mut chunk).await.unwrap();
                    assert!(read > 0);
                    buf.extend_from_slice(&chunk[..read]);
                    if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
                        break pos + 4;
                    }
                };
                let headers = std::str::from_utf8(&buf[..header_end]).unwrap();
                let content_length = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                while buf.len() - header_end < content_length {
                    let read = stream.read(&mut chunk).await.unwrap();
                    assert!(read > 0);
                    buf.extend_from_slice(&chunk[..read]);
                }
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(reply.as_bytes()).await.unwrap();
                let _ = stream.shutdown().await;
            }
        });
        let alias = rc_core::Alias::new("test", "http://127.0.0.1:1", "test-access", "test-secret");
        let mut client = AdminClient::with_management_endpoint(&alias, Some(&endpoint)).unwrap();
        client.http_client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        (client, task)
    }

    #[tokio::test]
    async fn method_not_allowed_maps_to_unsupported_feature() {
        let (client, server) = start_mock_admin(vec![
            ("405 Method Not Allowed", ""),
            ("405 Method Not Allowed", ""),
            ("404 Not Found", ""),
            ("501 Not Implemented", ""),
        ])
        .await;

        let show_err = client.show_license().await.unwrap_err();
        assert!(matches!(show_err, Error::UnsupportedFeature(_)));
        assert_eq!(show_err.exit_code(), 7);

        let import_err = client.import_license(b"signed-token").await.unwrap_err();
        assert!(matches!(import_err, Error::UnsupportedFeature(_)));
        assert_eq!(import_err.exit_code(), 7);

        let not_found_err = client.show_license().await.unwrap_err();
        assert!(matches!(not_found_err, Error::UnsupportedFeature(_)));
        assert_eq!(not_found_err.exit_code(), 7);

        let not_impl_err = client.import_license(b"signed-token").await.unwrap_err();
        assert!(matches!(not_impl_err, Error::UnsupportedFeature(_)));
        assert_eq!(not_impl_err.exit_code(), 7);

        server.await.unwrap();
    }

    #[tokio::test]
    async fn malformed_ok_json_errors_are_redacted() {
        let (client, server) = start_mock_admin(vec![
            (
                "200 OK",
                r#"{"deploymentId":"dep-1","status":"SECRET_SENTINEL_VARIANT"}"#,
            ),
            ("200 OK", "not-json-SECRET_SENTINEL_BODY"),
        ])
        .await;

        let show_err = client.show_license().await.unwrap_err();
        assert!(matches!(show_err, Error::General(_)));
        assert_eq!(
            show_err.to_string(),
            "Server returned an invalid license response"
        );
        assert!(!show_err.to_string().contains("SECRET_SENTINEL_VARIANT"));

        let import_err = client.import_license(b"signed-token").await.unwrap_err();
        assert!(matches!(import_err, Error::General(_)));
        assert_eq!(
            import_err.to_string(),
            "Server returned an invalid license response"
        );
        assert!(!import_err.to_string().contains("SECRET_SENTINEL_BODY"));

        server.await.unwrap();
    }
}
