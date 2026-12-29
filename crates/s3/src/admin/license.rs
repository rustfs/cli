//! The signed download uses its own TLS client, never the cluster alias or its credentials.

use super::{AdminClient, BoundedJsonResponse, read_bounded_response_body};
use rc_core::admin::license::{LicenseApi, LicenseReport, LicenseStatus, MAX_LICENSE_BYTES};
use rc_core::{Error, Result};
use reqwest::{Client, Method, StatusCode, Url};
use std::time::Duration;

const RESPONSE: BoundedJsonResponse = BoundedJsonResponse {
    max_bytes: 8192,
    name: "Server license",
    error_mapper: map_license_error,
};

fn map_license_error(_: &AdminClient, status: StatusCode, _: &str) -> Error {
    match status {
        StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => Error::Auth("Server license permission denied".into()),
        StatusCode::NOT_FOUND | StatusCode::NOT_IMPLEMENTED => Error::UnsupportedFeature("Server license API unavailable".into()),
        StatusCode::BAD_REQUEST => Error::InvalidPath("Check the license signature, deployment ID and validity period".into()),
        StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => Error::Conflict("License conflicts with the installed grant".into()),
        _ => Error::Network("Server license unavailable. Check the node's trusted key and run 'rc admin license show' before retrying".into()),
    }
}

#[async_trait::async_trait]
impl LicenseApi for AdminClient {
    async fn show_license(&self) -> Result<LicenseReport> {
        self.request_bounded_json(Method::GET, "/license", None, None, RESPONSE)
            .await
    }

    async fn import_license(&self, bytes: &[u8]) -> Result<LicenseReport> {
        if bytes.is_empty() || bytes.len() > MAX_LICENSE_BYTES {
            return Err(Error::InvalidPath(
                "Expected a non-empty license up to 64 KiB".into(),
            ));
        }
        let report: LicenseReport = self
            .request_bounded_json(Method::PUT, "/license", None, Some(bytes), RESPONSE)
            .await?;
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
}
