//! The signed download uses its own TLS client, never the cluster alias or its credentials.

use super::native::unknown_write;
use super::{AdminClient, read_bounded_response_body};
use rc_core::admin::license::{LicenseApi, LicenseReport, LicenseStatus, MAX_LICENSE_BYTES};
use rc_core::{Error, Result};
use reqwest::{Client, Method, StatusCode, Url};
use std::time::Duration;

const MAX_IMPORT_REQUEST_BYTES: usize = MAX_LICENSE_BYTES + 1024;

#[derive(serde::Serialize)]
struct ImportServerLicense<'a> {
    license: &'a str,
}

#[derive(serde::Deserialize)]
struct ServerLicense {
    name: String,
    #[serde(flatten)]
    report: LicenseReport,
}

impl AdminClient {
    async fn request_license(&self, body: Option<Vec<u8>>) -> Result<LicenseReport> {
        let write = body.is_some();
        let (method, path, required) = if write {
            (
                Method::POST,
                "v5/serverLicense:import",
                "ImportServerLicense",
            )
        } else {
            (Method::GET, "v5/serverLicense", "GetServerLicense")
        };
        // The cluster may be mid-upgrade or have disabled just the write method.
        let caps = self.get_v5_api_capabilities().await.map_err(|e| match e {
            Error::Auth(_) => Error::Auth("Server license discovery denied".into()),
            Error::Network(_) => Error::Network("Server license discovery failed".into()),
            Error::NotFound(_) | Error::UnsupportedFeature(_) => {
                Error::UnsupportedFeature("Admin v5 discovery is unavailable".into())
            }
            _ => Error::General("Invalid Admin v5 capability response".into()),
        })?;
        if !caps.methods.iter().any(|name| name == required) {
            return Err(Error::UnsupportedFeature(format!(
                "This deployment does not advertise Admin v5 {required}"
            )));
        }
        let response = self
            .v5_send_preserving(
                method,
                path,
                &[],
                body,
                "application/json",
                Some(StatusCode::BAD_REQUEST),
            )
            .await
            .map_err(|err| match err {
                // The singleton also exists before the first import.
                Error::NotFound(_) => {
                    Error::UnsupportedFeature("Server license API unavailable".into())
                }
                other => other,
            })?;
        if response.status() == StatusCode::BAD_REQUEST {
            return Err(Error::InvalidPath(
                "Check the license signature, deployment ID and validity period".into(),
            ));
        }
        let invalid = || Error::General("Server returned an invalid license response".into());
        if response.status() != StatusCode::OK {
            return Err(invalid());
        }
        let bytes = read_bounded_response_body(response, 8192, "Server license")
            .await
            .map_err(|err| {
                if write {
                    unknown_write()
                } else {
                    match err {
                        Error::Network(_) => Error::Network("Admin v5 request failed".into()),
                        other => other,
                    }
                }
            })?;
        // Deserialization errors can echo field or variant names.
        let resource: ServerLicense = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if resource.name != "serverLicense" {
            return Err(invalid());
        }
        Ok(resource.report)
    }
}

#[async_trait::async_trait]
impl LicenseApi for AdminClient {
    async fn show_license(&self) -> Result<LicenseReport> {
        self.request_license(None).await
    }

    async fn import_license(&self, bytes: &[u8]) -> Result<LicenseReport> {
        if bytes.is_empty() || bytes.len() > MAX_LICENSE_BYTES {
            return Err(Error::InvalidPath(
                "Expected a non-empty license up to 64 KiB".into(),
            ));
        }
        let license = std::str::from_utf8(bytes)
            .map_err(|_| Error::InvalidPath("Expected a UTF-8 server license".into()))?;
        let body = serde_json::to_vec(&ImportServerLicense { license })
            .map_err(|_| Error::General("Could not encode server license".into()))?;
        if body.len() > MAX_IMPORT_REQUEST_BYTES {
            return Err(Error::InvalidPath(
                "Encoded server license exceeds the 65 KiB request limit".into(),
            ));
        }
        let report = self.request_license(Some(body)).await?;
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
            let methods = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetServerLicense","ImportServerLicense"]}"#;
            for (status, body) in responses
                .into_iter()
                .flat_map(|reply| [("200 OK", methods), reply])
            {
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
        let mut client = AdminClient::with_management_endpoint(
            &rc_core::Alias::new("test", "http://127.0.0.1:1", "test-access", "test-secret"),
            Some(&endpoint),
        )
        .unwrap();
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

    async fn read_http_request(stream: &mut tokio::net::TcpStream) {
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
    }

    fn test_admin_client(endpoint: &str) -> AdminClient {
        let mut client = AdminClient::with_management_endpoint(
            &rc_core::Alias::new("test", "http://127.0.0.1:1", "test-access", "test-secret"),
            Some(endpoint),
        )
        .unwrap();
        client.http_client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        client
    }

    #[tokio::test]
    async fn bad_request_returns_usage_guidance_and_redacts_body() {
        let (client, server) = start_mock_admin(vec![(
            "400 Bad Request",
            r#"{"error":{"message":"SECRET_400_BODY_TOKEN"}}"#,
        )])
        .await;

        let err = client.import_license(b"signed-token").await.unwrap_err();
        assert!(matches!(err, Error::InvalidPath(_)));
        assert_eq!(err.exit_code(), 2);
        let msg = err.to_string();
        assert!(msg.contains("Check the license signature, deployment ID and validity period"));
        assert!(!msg.contains("SECRET_400_BODY_TOKEN"));

        server.await.unwrap();
    }

    #[tokio::test]
    async fn truncated_ok_body_marks_import_unknown_and_show_retryable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let methods = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetServerLicense","ImportServerLicense"]}"#;
            let discovery = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{methods}",
                methods.len()
            );
            let truncated = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\nConnection: close\r\n\r\n{\"name\":\"serverLicense\"";
            for raw_reply in [discovery.as_str(), truncated, discovery.as_str(), truncated] {
                let (mut stream, _) = listener.accept().await.unwrap();
                read_http_request(&mut stream).await;
                stream.write_all(raw_reply.as_bytes()).await.unwrap();
                stream.flush().await.unwrap();
                let _ = stream.shutdown().await;
            }
        });

        let client = test_admin_client(&endpoint);

        let import_err = client.import_license(b"signed-token").await.unwrap_err();
        assert!(matches!(import_err, Error::Network(_)));
        assert_eq!(import_err.exit_code(), 3);
        assert_eq!(
            import_err.to_string(),
            "Network error: The outcome is unknown. Inspect the resource or operation before retrying."
        );

        let show_err = client.show_license().await.unwrap_err();
        assert!(matches!(show_err, Error::Network(_)));
        assert_eq!(show_err.exit_code(), 3);
        let show_msg = show_err.to_string();
        assert!(!show_msg.contains("outcome is unknown"), "{show_msg}");
        assert!(!show_msg.contains("Failed to read response"), "{show_msg}");

        task.await.unwrap();
    }

    #[tokio::test]
    async fn json_escaped_payload_exceeding_wire_limit_is_rejected_locally() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let client = test_admin_client(&endpoint);

        // 33,273 quotes + 1 ASCII char = 33,274 raw bytes (<= 64 KiB), but JSON-encoded
        // {"license":"..."} is 14 + 1 + 2 * 33,273 = 66,561 bytes (> 65 KiB).
        let just_over = format!("a{}", "\"".repeat(33_273));
        assert!(just_over.len() <= MAX_LICENSE_BYTES);
        let many_backslashes = "\\".repeat(40_000);
        assert!(many_backslashes.len() <= MAX_LICENSE_BYTES);

        for payload in [&just_over, &many_backslashes] {
            let err = client.import_license(payload.as_bytes()).await.unwrap_err();
            assert!(matches!(err, Error::InvalidPath(_)));
            assert_eq!(err.exit_code(), 2);
            assert!(err.to_string().contains("65 KiB"), "{err}");
        }

        // Verify zero connections reached the management endpoint.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err(),
            "oversized JSON-encoded license must not contact the cluster"
        );

        // Exact 65 KiB wire boundary (14 + 2 * 33,273 = 66,560 bytes) is accepted.
        let exact_limit = "\"".repeat(33_273);
        let active = r#"{"name":"serverLicense","deploymentId":"dep-1","status":"ACTIVE","licenseId":"lic-1","expiresAt":"2031-01-01T00:00:00Z"}"#;
        let (ok_client, server) = start_mock_admin(vec![("200 OK", active)]).await;
        let report = ok_client
            .import_license(exact_limit.as_bytes())
            .await
            .unwrap();
        assert_eq!(report.status, LicenseStatus::Active);
        server.await.unwrap();
    }
}
