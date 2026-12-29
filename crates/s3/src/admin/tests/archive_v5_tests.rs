use super::*;
use serde_json::{Value, json};

const IAM: &[u8] = b"bounded archive";
const KEY: &str = "-----BEGIN PUBLIC KEY-----\nopaque\n-----END PUBLIC KEY-----";
const PAYLOAD: &str = "encrypted-frame-bytes";

fn upload(bytes: &[u8], purpose: &str, target: &str) -> Vec<String> {
    ["PENDING","READY"].map(|state|json!({"name":"uploads/archive","state":state,"purpose":purpose,"target":target,"sha256":AdminClient::sha256_hash(bytes),"sizeBytes":bytes.len().to_string()}).to_string()).into()
}

fn completed(response: Value) -> String {
    json!({"name":"operations/archive","done":true,"response":response}).to_string()
}

fn server(
    responses: Vec<String>,
) -> (
    AdminClient,
    mpsc::Receiver<CapturedAdminRequest>,
    thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = admin_client_for_endpoint(&format!("http://{}", listener.local_addr().unwrap()));
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        for body in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_admin_request(&mut stream);
            let media = if request
                .target
                .starts_with("/rustfs/admin/media/v5/artifacts/")
            {
                "application/octet-stream"
            } else {
                "application/json"
            };
            sender.send(request).unwrap();
            write!(stream,"HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: {media}\r\nconnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });
    (client, receiver, handle)
}

fn post(req: &CapturedAdminRequest, path: &str) -> Value {
    assert_eq!(req.method, "POST");
    let id = req
        .target
        .strip_prefix(&format!("/rustfs/admin/v5/{path}?requestId="))
        .unwrap();
    assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 4);
    assert!(
        req.headers
            .to_ascii_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
    serde_json::from_slice(&req.body).unwrap()
}

fn check_upload(
    rx: &mpsc::Receiver<CapturedAdminRequest>,
    bytes: &[u8],
    purpose: &str,
    target: &str,
) {
    assert_eq!(
        post(&rx.recv().unwrap(), "uploads"),
        json!({"purpose":purpose,"target":target,"sizeBytes":bytes.len().to_string(),"sha256":AdminClient::sha256_hash(bytes)})
    );
    let write = rx.recv().unwrap();
    assert_eq!(write.method, "PUT");
    assert_eq!(write.target, "/rustfs/admin/media/v5/uploads/archive");
    assert_eq!(write.body, bytes);
    assert!(
        write
            .headers
            .to_ascii_lowercase()
            .contains("content-type: application/octet-stream")
    );
}

fn iam_responses() -> Vec<String> {
    let mut replies = upload(IAM, "IAM_IMPORT", "iamImports");
    replies.push(completed(json!({"failed":"0","planId":"preview"})));
    replies
}

#[tokio::test]
async fn iam_import_uses_bound_preview_and_returns_only_safe_outcomes() {
    let mut replies = iam_responses();
    replies.push(completed(json!({"applied":"2","failed":"0","skipped":"1","unconfirmed":"0","detail":"secretKey=hidden"})));
    let (client, rx, handle) = server(replies);
    let result = client.import_iam_archive(IAM.to_vec()).await.unwrap();
    assert_eq!(result.totals, Some((2, 1)));
    assert!(!serde_json::to_string(&result).unwrap().contains("hidden"));
    check_upload(&rx, IAM, "IAM_IMPORT", "iamImports");
    let preview = rx.recv().unwrap();
    let apply = rx.recv().unwrap();
    assert_eq!(
        post(&preview, "iamImports"),
        json!({"upload":"uploads/archive","validateOnly":true})
    );
    assert_eq!(
        post(&apply, "iamImports"),
        json!({"upload":"uploads/archive","validateOnly":false,"planId":"preview"})
    );
    assert_ne!(preview.target, apply.target);
    handle.join().unwrap();
}

#[tokio::test]
async fn iam_import_discards_partial_report_error_text() {
    for (failed, unconfirmed) in [("1", "0"), ("0", "1")] {
        let mut replies = iam_responses();
        replies.push(completed(json!({"failed":failed,"unconfirmed":unconfirmed,"applied":"2","skipped":"0","error":"secretKey=hidden"})));
        let (client, _rx, handle) = server(replies);
        let error = client.import_iam_archive(IAM.to_vec()).await.unwrap_err();
        assert!(error.to_string().contains("partially"));
        assert!(!error.to_string().contains("hidden"));
        handle.join().unwrap();
    }
}

#[tokio::test]
async fn iam_import_rejected_preview_prevents_apply() {
    let mut replies = upload(IAM, "IAM_IMPORT", "iamImports");
    replies.push(completed(
        json!({"failed":"1","planId":"invalid","error":"secretKey=hidden"}),
    ));
    let (client, rx, handle) = server(replies);
    let error = client.import_iam_archive(IAM.to_vec()).await.unwrap_err();
    assert!(matches!(error, Error::Conflict(_)));
    assert!(!error.to_string().contains("hidden"));
    handle.join().unwrap();
    assert_eq!(rx.iter().count(), 3);
}

#[tokio::test]
async fn iam_archive_status_errors_never_echo_response_bodies() {
    for status in [
        "403 Forbidden",
        "400 Bad Request",
        "500 Internal Server Error",
    ] {
        let (endpoint, _rx, handle) =
            start_admin_test_server(status, r#"{"error":"secretKey=hidden"}"#);
        let error = admin_client_for_endpoint(&endpoint)
            .export_iam_archive()
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("hidden"));
        handle.join().unwrap();
    }
}

#[tokio::test]
async fn iam_export_rejects_declared_oversized_body() {
    let artifact = json!({"name":"artifacts/archive","sizeBytes":(MAX_IAM_ARCHIVE_BYTES+1).to_string(),"mediaType":"application/zip","sha256":AdminClient::sha256_hash(IAM)});
    let (client, rx, handle) = server(vec![completed(artifact)]);
    let error = client.export_iam_archive().await.unwrap_err();
    assert!(matches!(error, Error::RequestRejected(_)));
    assert_eq!(post(&rx.recv().unwrap(), "iamExports"), json!({}));
    handle.join().unwrap();
}

#[tokio::test]
async fn iam_import_permission_error_does_not_echo_server_body() {
    let (endpoint, _rx, handle) =
        start_admin_test_server("403 Forbidden", r#"{"error":"secretKey=hidden"}"#);
    let error = admin_client_for_endpoint(&endpoint)
        .import_iam_archive(IAM.to_vec())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Auth(_)));
    assert!(!error.to_string().contains("hidden"));
    handle.join().unwrap();
}

#[tokio::test]
async fn iam_import_disconnect_reports_unknown_outcome_without_retry() {
    let (endpoint, rx, handle) = start_admin_disconnect_server();
    let error = admin_client_for_endpoint(&endpoint)
        .import_iam_archive(IAM.to_vec())
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Network(_)));
    assert!(error.to_string().contains("outcome is unknown"));
    assert_eq!(
        post(&rx.recv().unwrap(), "uploads")["purpose"],
        "IAM_IMPORT"
    );
    handle.join().unwrap();
}

fn inspect_archive_request(max_bytes: usize) -> InspectArchiveTransportRequest {
    InspectArchiveTransportRequest {
        bucket: "diagnostics".into(),
        object: "node/metadata.json".into(),
        public_key_pem: KEY.into(),
        max_bytes,
        timeout: Duration::from_secs(2),
    }
}

#[tokio::test]
async fn inspect_archive_capability_requires_all_v5_methods() {
    let methods = [
        "CreateUpload",
        "WriteUpload",
        "CreateInspectionArchive",
        "DownloadArtifact",
    ];
    for omit in 0..=methods.len() {
        let advertised: Vec<_> = methods
            .iter()
            .enumerate()
            .filter_map(|(i, name)| (i != omit).then_some(name))
            .collect();
        let (client, rx, handle) = server(vec![
            json!({"name":"apiCapabilities","apiVersion":"v5","methods":advertised}).to_string(),
        ]);
        let result = client.inspect_archive_capability().await;
        if omit == methods.len() {
            let contract = result.unwrap();
            contract.validate().unwrap();
            assert_eq!(contract.route, "/rustfs/admin/v5/inspectionArchives");
        } else {
            assert!(matches!(result, Err(Error::UnsupportedFeature(_))));
        }
        let request = rx.recv().unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/rustfs/admin/v5/apiCapabilities");
        handle.join().unwrap();
    }
}

fn inspection(media: &str, payload: Option<&str>) -> Vec<String> {
    let mut replies = upload(
        KEY.as_bytes(),
        "INSPECTION_PUBLIC_KEY",
        "inspectionArchives",
    );
    replies.push(completed(json!({"name":"artifacts/inspect","mediaType":media,"sha256":AdminClient::sha256_hash(PAYLOAD.as_bytes()),"sizeBytes":PAYLOAD.len().to_string()})));
    if let Some(bytes) = payload {
        replies.push(bytes.into());
    }
    replies
}

#[tokio::test]
async fn inspect_archive_transport_stages_private_verified_response() {
    let (client, rx, handle) = server(inspection(INSPECT_ARCHIVE_CONTENT_TYPE, Some(PAYLOAD)));
    let directory = tempdir().unwrap();
    let encrypted = client
        .download_inspect_archive(inspect_archive_request(1024), directory.path())
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(encrypted.file.path()).unwrap(),
        PAYLOAD.as_bytes()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            encrypted
                .file
                .as_file()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    check_upload(
        &rx,
        KEY.as_bytes(),
        "INSPECTION_PUBLIC_KEY",
        "inspectionArchives",
    );
    assert_eq!(
        post(&rx.recv().unwrap(), "inspectionArchives"),
        json!({"targets":[{"bucket":"diagnostics","object":"node/metadata.json"}],"encryptionKeyRef":"uploads/archive"})
    );
    let read = rx.recv().unwrap();
    assert_eq!(read.method, "GET");
    assert_eq!(read.target, "/rustfs/admin/media/v5/artifacts/inspect");
    handle.join().unwrap();
}

#[tokio::test]
async fn inspect_archive_rejects_wrong_media_digest_limits_and_write_failures() {
    let directory = tempdir().unwrap();
    for (media, payload, limit) in [
        ("application/octet-stream", None, 1024),
        (INSPECT_ARCHIVE_CONTENT_TYPE, None, 1),
        (
            INSPECT_ARCHIVE_CONTENT_TYPE,
            Some("Encrypted-frame-bytes"),
            1024,
        ),
        (INSPECT_ARCHIVE_CONTENT_TYPE, Some(PAYLOAD), 1024),
    ] {
        let (client, _rx, handle) = server(inspection(media, payload));
        let missing = payload == Some(PAYLOAD);
        let path = if missing {
            directory.path().join("missing")
        } else {
            directory.path().to_owned()
        };
        let error = client
            .download_inspect_archive(inspect_archive_request(limit), &path)
            .await
            .err()
            .unwrap();
        if missing {
            assert!(matches!(error, Error::InvalidPath(_)), "{error}");
        } else if limit == 1 {
            assert!(matches!(error, Error::RequestRejected(_)), "{error}");
        } else {
            assert!(matches!(error, Error::General(_)), "{error}");
        }
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
        handle.join().unwrap();
    }
}

#[tokio::test]
async fn inspect_archive_errors_are_classified_without_echoing_server_secrets() {
    for status in [
        "403 Forbidden",
        "404 Not Found",
        "501 Not Implemented",
        "413 Payload Too Large",
        "504 Gateway Timeout",
    ] {
        let (endpoint, _rx, handle) =
            start_admin_test_server(status, r#"{"message":"secretKey=do-not-echo"}"#);
        let directory = tempdir().unwrap();
        let error = admin_client_for_endpoint(&endpoint)
            .download_inspect_archive(inspect_archive_request(1024), directory.path())
            .await
            .err()
            .unwrap();
        assert!(!error.to_string().contains("do-not-echo"));
        match &status[..3] {
            "403" => assert!(matches!(error, Error::Auth(_))),
            "404" => assert!(matches!(error, Error::NotFound(_))),
            "501" => assert!(matches!(error, Error::UnsupportedFeature(_))),
            "413" => assert!(matches!(error, Error::RequestRejected(_))),
            "504" => assert!(matches!(error, Error::Network(_))),
            _ => unreachable!(),
        }
        handle.join().unwrap();
    }
}
