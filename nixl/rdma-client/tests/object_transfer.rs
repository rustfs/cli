//! Exercise the public SDK against a local HTTPS endpoint and a second NIXL agent.
#![cfg(feature = "nixl")]

use http::{HeaderMap, Method, Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rustfs_nixl::{
    NIXL_AGENT_HEADER, NIXL_BUFFER_HEADER, NIXL_METADATA_HEADER, NixlConfig, NixlServer,
    RDMA_BYTES_TRANSFERRED_HEADER, RDMA_REPLY_HEADER, RdmaToken,
};
use rustfs_rdma_client::{
    Alias, DataTransportMode, ObjectStore, RdmaBackend, RdmaProvider, RemotePath, S3Client,
};
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::net::TcpListener;
use tokio_rustls::{TlsAcceptor, rustls};

const KEY: &str = "dir/object.bin";
const DOWNLOAD: &[u8] = b"\x00download\xff\x01";
const UPLOAD: &[u8] = b"\xffupload\x00\x02";

#[derive(Clone, Copy)]
enum Step {
    Head,
    Get,
    CreateUpload,
    UploadPart,
    CompleteUpload,
}

fn descriptor(headers: &HeaderMap, length: usize) -> RdmaToken {
    let signature = headers["authorization"].to_str().unwrap();
    let signed = signature
        .split_once("SignedHeaders=")
        .expect("missing signed header list")
        .1
        .split(',')
        .next()
        .unwrap();
    for name in [NIXL_AGENT_HEADER, NIXL_METADATA_HEADER, NIXL_BUFFER_HEADER] {
        assert!(
            signed.split(';').any(|field| field == name),
            "missing signed header {name}"
        );
    }
    let token = RdmaToken::from_headers(
        headers[NIXL_AGENT_HEADER].to_str().unwrap(),
        Some(headers[NIXL_METADATA_HEADER].to_str().unwrap()),
        headers[NIXL_BUFFER_HEADER].to_str().unwrap(),
    )
    .unwrap();
    assert_eq!(token.buffer_len, length as u64);
    token
}

async fn respond(
    peer: &Arc<NixlServer>,
    step: Step,
    request: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let (req, body) = request.into_parts();
    assert_eq!(req.uri.path(), format!("/bucket/{KEY}"));
    assert!(
        req.headers["authorization"]
            .to_str()
            .unwrap()
            .starts_with("AWS4-HMAC-SHA256 ")
    );
    let query = req.uri.query().unwrap_or_default();
    let has = |param| query.split('&').any(|part| part == param);
    let body = body.collect().await.unwrap().to_bytes();
    let mut reply = Response::builder();
    let xml = match step {
        Step::Head => {
            assert_eq!(req.method, Method::HEAD);
            reply = reply
                .header("etag", "\"object\"")
                .header("content-length", DOWNLOAD.len());
            ""
        }
        Step::Get => {
            assert_eq!(req.method, Method::GET);
            assert_eq!(req.headers["if-match"], "\"object\"");
            let token = descriptor(&req.headers, DOWNLOAD.len());
            let mut chunk = peer.try_reserve().unwrap();
            chunk.append(DOWNLOAD).unwrap();
            let (written, _) = peer
                .write_to_client_owned(KEY, &token, 0, chunk)
                .await
                .unwrap();
            assert_eq!(written, DOWNLOAD.len() as u64);
            reply = reply
                .header(RDMA_REPLY_HEADER, "200")
                .header(RDMA_BYTES_TRANSFERRED_HEADER, written);
            ""
        }
        Step::CreateUpload => {
            assert_eq!(req.method, Method::POST);
            assert!(has("uploads") || has("uploads="));
            "<InitiateMultipartUploadResult><UploadId>upload-1</UploadId></InitiateMultipartUploadResult>"
        }
        Step::UploadPart => {
            assert_eq!(req.method, Method::PUT);
            assert!(has("uploadId=upload-1") && has("partNumber=1"));
            assert!(body.is_empty());
            let token = descriptor(&req.headers, UPLOAD.len());
            let chunk = peer.try_reserve().unwrap();
            let chunk = peer
                .read_from_client_owned(KEY, &token, 0, UPLOAD.len(), chunk)
                .await
                .unwrap();
            assert_eq!(chunk.staged().unwrap(), UPLOAD);
            reply = reply
                .header("etag", "part-etag")
                .header(RDMA_REPLY_HEADER, "200")
                .header(RDMA_BYTES_TRANSFERRED_HEADER, UPLOAD.len());
            ""
        }
        Step::CompleteUpload => {
            assert_eq!(req.method, Method::POST);
            assert!(has("uploadId=upload-1"));
            let xml = std::str::from_utf8(&body).unwrap();
            assert!(xml.contains("<PartNumber>1</PartNumber>"));
            assert!(xml.contains("<ETag>part-etag</ETag>"));
            "<CompleteMultipartUploadResult><ETag>\"object-etag\"</ETag></CompleteMultipartUploadResult>"
        }
    };
    Ok(reply
        .body(Full::new(Bytes::from_static(xml.as_bytes())))
        .unwrap())
}

async fn with_endpoint(steps: &[Step], exercise: impl AsyncFnOnce(S3Client, RemotePath)) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let cert = rcgen::generate_simple_self_signed(vec![address.ip().to_string()]).unwrap();
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(tls));
    let ca = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(ca.path(), cert.cert.pem()).unwrap();
    let mut alias = Alias::new(
        "test",
        format!("https://{address}"),
        "test-id",
        "test-secret",
    );
    alias.ca_bundle = Some(ca.path().to_str().unwrap().to_owned());
    let client = RdmaProvider::new(RdmaBackend::Nixl)
        .unwrap()
        .client(alias, DataTransportMode::Rdma)
        .await
        .unwrap();
    let peer = NixlServer::new(&NixlConfig {
        agent_name: format!("sdk-peer-{}", address.port()),
        chunk_bytes: 4096,
        pool_bytes: 4096,
        ..Default::default()
    })
    .unwrap();
    // The SDK and the native transport use separate HTTP connection pools.
    let serve = async {
        for &step in steps {
            let (socket, _) = listener.accept().await.unwrap();
            let stream = acceptor.accept(socket).await.unwrap();
            http1::Builder::new()
                .keep_alive(false)
                .serve_connection(
                    TokioIo::new(stream),
                    service_fn(|req| respond(&peer, step, req)),
                )
                .await
                .unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(
            serve,
            exercise(client, RemotePath::new("test", "bucket", KEY))
        );
    })
    .await
    .expect("SDK and NIXL peer did not finish the S3 exchange");
}

#[tokio::test]
async fn get_object_reads_the_bytes_written_by_the_peer() {
    with_endpoint(&[Step::Head, Step::Get], async |client, path| {
        assert_eq!(client.get_object(&path).await.unwrap(), DOWNLOAD);
    })
    .await;
}

#[tokio::test]
async fn put_object_publishes_the_part_read_by_the_peer() {
    with_endpoint(
        &[Step::CreateUpload, Step::UploadPart, Step::CompleteUpload],
        async |client, path| {
            let object = client
                .put_object(&path, UPLOAD.to_vec(), None, None)
                .await
                .unwrap();
            assert_eq!(object.key, KEY);
            assert_eq!(object.size_bytes, Some(UPLOAD.len() as i64));
            assert_eq!(object.etag.as_deref(), Some("object-etag"));
        },
    )
    .await;
}
