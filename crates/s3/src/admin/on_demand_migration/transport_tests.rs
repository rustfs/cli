//! Wire-level tests against a local HTTP server: signing, routes, query
//! encoding, the plaintext body, and the fixture-pinned responses.

use crate::admin::AdminClient;
use rc_core::Alias;
use rc_core::admin::{
    BackfillStartRequest, OnDemandMigrationConfigRequest, PathStyle, SkipExisting,
    SourceCredentialsRequest, SourceProvider, SourceRequest, TlsRequest,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

const SET_REQUEST: &str =
    include_str!("../../../../core/tests/fixtures/on_demand_migration/set_request.json");
struct Captured {
    method: String,
    target: String,
    headers: String,
    body: Vec<u8>,
}

async fn server(
    responses: Vec<(u16, String)>,
) -> (AdminClient, tokio::task::JoinHandle<Vec<Captured>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (status, body) in responses {
            let (mut stream, _) =
                tokio::time::timeout(std::time::Duration::from_secs(10), listener.accept())
                    .await
                    .unwrap()
                    .unwrap();
            let mut bytes = Vec::new();
            let header_end = loop {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buf[..n]);
                if let Some(end) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]);
                    let length = headers
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|s| s.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if bytes.len() >= end + 4 + length {
                        break end + 4;
                    }
                }
            };
            let headers = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
            let mut request_line = headers.lines().next().unwrap().split_whitespace();
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("authorization: aws4-hmac-sha256")
            );
            requests.push(Captured {
                method: request_line.next().unwrap().to_string(),
                target: request_line.next().unwrap().to_string(),
                headers: headers.clone(),
                body: bytes[header_end..].to_vec(),
            });
            let body = if body.contains("REQUEST_ID") {
                let input: Value = serde_json::from_slice(&bytes[header_end..]).unwrap();
                body.replace("REQUEST_ID", input["requestId"].as_str().unwrap())
            } else {
                body
            };
            let payload = if status == 204 { String::new() } else { body };
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                        payload.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        requests
    });
    let mut client = AdminClient::with_management_endpoint(
        &Alias::new("a", "http://127.0.0.1:1", "test-access", "test-secret"),
        Some(&endpoint),
    )
    .unwrap();
    client.http_client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    (client, task)
}

fn fixture_request() -> OnDemandMigrationConfigRequest {
    let mut request = OnDemandMigrationConfigRequest::new(SourceRequest {
        provider: SourceProvider::Minio,
        endpoint: Some("https://source.example.com:9000".into()),
        region: "us-east-1".into(),
        bucket: "legacy-photos".into(),
        path_style: PathStyle::Auto,
        credentials: Some(SourceCredentialsRequest {
            access_key: "AKIASOURCE".into(),
            secret_key: Zeroizing::new("sourceSecretKey123".into()),
            session_token: None,
        }),
        tls: TlsRequest::default(),
    });
    request.filter.source_prefix = Some("photos/".into());
    request
}

const TAG: &str = r#""aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa""#;
const RUN: &str = "11111111-1111-4111-8111-111111111111";

fn config() -> Value {
    json!({"name":"buckets/photos/migration","bucketIncarnationId":RUN,"configured":false,"credentialsConfigured":false,"enabled":false,"etag":TAG})
}
fn status() -> Value {
    json!({"name":"buckets/photos/migrationStatus","bucketIncarnationId":RUN,"configured":true,"enabled":true,"moduleEnabled":true,"queueDepth":"1","inflightPulls":"0","etag":TAG})
}
fn job() -> Value {
    json!({"name":"buckets/photos/backfill","bucketIncarnationId":RUN,"job":{"runId":RUN,"state":"RUNNING"}})
}
fn response(v: Value) -> (u16, String) {
    (200, v.to_string())
}
fn captured(request: &Captured, method: &str, path: &str) -> Value {
    assert_eq!(request.method, method);
    assert_eq!(
        request.target,
        format!("/rustfs/admin/v5/buckets/photos/{path}")
    );
    if method == "GET" {
        assert!(request.body.is_empty());
        return Value::Null;
    }
    let mut body: Value = serde_json::from_slice(&request.body).unwrap();
    let id = body.as_object_mut().unwrap().remove("requestId").unwrap();
    assert_eq!(
        uuid::Uuid::parse_str(id.as_str().unwrap())
            .unwrap()
            .get_version_num(),
        4
    );
    body
}

#[tokio::test]
async fn set_signs_a_conditional_patch_with_separate_credentials_and_dry_run() {
    let (client, task) = server(vec![response(config()), response(config())]).await;
    let fixture: Value = serde_json::from_str(SET_REQUEST).unwrap();
    let request = fixture_request();
    assert_eq!(
        client
            .v5_migration_set("photos", &request, true)
            .await
            .unwrap(),
        config()
    );
    let calls = task.await.unwrap();
    captured(&calls[0], "GET", "migration");
    let r = &calls[1];
    assert_eq!(r.method, "PATCH");
    assert_eq!(
        r.target,
        "/rustfs/admin/v5/buckets/photos/migration?updateMask=enabled%2Csource%2Cfilter%2Cpolicy%2Ccredentials&validateOnly=true"
    );
    assert!(r.headers.to_ascii_lowercase().contains("application/json"));
    let body: Value = serde_json::from_slice(&r.body).unwrap();
    assert_eq!(
        body,
        json!({"name":"buckets/photos/migration","etag":TAG,"enabled":true,"source":{"provider":"MINIO","bucket":"legacy-photos","endpoint":"https://source.example.com:9000","region":"us-east-1","pathStyle":"AUTO","options":{"skipTlsVerify":false,"caCertPem":null}},"credentials":{"accessKey":"AKIASOURCE","secretKey":"sourceSecretKey123","sessionToken":null},"filter":fixture["filter"],"policy":fixture["policy"]})
    );
}

#[tokio::test]
async fn set_without_dry_run_uses_request_id_and_encodes_the_bucket() {
    let mut current = config();
    current["name"] = json!("buckets/legacy%20photos/migration");
    let (client, task) = server(vec![response(current.clone()), response(current)]).await;
    client
        .v5_migration_set("legacy photos", &fixture_request(), false)
        .await
        .unwrap();
    let calls = task.await.unwrap();
    assert_eq!(
        calls[0].target,
        "/rustfs/admin/v5/buckets/legacy%20photos/migration"
    );
    let r = &calls[1];
    assert_eq!(r.method, "PATCH");
    let url = url::Url::parse(&format!("http://localhost{}", r.target)).unwrap();
    assert_eq!(
        url.path(),
        "/rustfs/admin/v5/buckets/legacy%20photos/migration"
    );
    let query = url
        .query_pairs()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        query["updateMask"],
        "enabled,source,filter,policy,credentials"
    );
    assert_eq!(
        uuid::Uuid::parse_str(&query["requestId"])
            .unwrap()
            .get_version_num(),
        4
    );
    assert_ne!(query.get("validateOnly").map(|s| s.as_ref()), Some("true"));
}

#[tokio::test]
async fn get_and_status_use_their_routes_and_parse_fixtures() {
    let (client, task) = server(vec![response(config()), response(status())]).await;
    assert_eq!(
        client.v5_migration("photos", "get", None).await.unwrap(),
        config()
    );
    assert_eq!(
        client.v5_migration("photos", "status", None).await.unwrap(),
        status()
    );
    let calls = task.await.unwrap();
    captured(&calls[0], "GET", "migration");
    captured(&calls[1], "GET", "migrationStatus");
}

#[tokio::test]
async fn delete_resets_the_observed_revision() {
    let (client, task) = server(vec![response(config()), response(json!({}))]).await;
    assert_eq!(
        client.v5_migration("photos", "remove", None).await.unwrap(),
        json!({})
    );
    let calls = task.await.unwrap();
    captured(&calls[0], "GET", "migration");
    assert_eq!(
        captured(&calls[1], "POST", "migration:reset"),
        json!({"etag":TAG})
    );
}

#[tokio::test]
async fn backfill_routes_bind_observed_status_and_run_id() {
    let op = json!({"name":"operations/start-bucket-backfill-REQUEST_ID","done":false,"metadata":{"target":"buckets/photos/backfill","runId":RUN,"state":"RUNNING"}});
    let (client, task) = server(vec![
        response(status()),
        response(op.clone()),
        response(job()),
        response(job()),
        response(job()),
    ])
    .await;
    let request = BackfillStartRequest {
        prefix: Some("photos/".into()),
        skip_existing: Some(SkipExisting::EtagOrSize),
        dry_run: true,
    };
    let receipt = client
        .v5_migration("photos", "start", Some(&request))
        .await
        .unwrap();
    assert_eq!(receipt["metadata"], op["metadata"]);
    assert_eq!(
        client.v5_migration("photos", "cancel", None).await.unwrap(),
        job()
    );
    assert_eq!(
        client
            .v5_migration("photos", "backfill", None)
            .await
            .unwrap(),
        job()
    );
    let calls = task.await.unwrap();
    let input: Value = serde_json::from_slice(&calls[1].body).unwrap();
    assert_eq!(
        receipt["name"],
        format!(
            "operations/start-bucket-backfill-{}",
            input["requestId"].as_str().unwrap()
        )
    );
    captured(&calls[0], "GET", "migrationStatus");
    assert_eq!(
        captured(&calls[1], "POST", "backfill:start"),
        json!({"etag":TAG,"dryRun":true,"prefix":"photos/","skipExisting":false})
    );
    captured(&calls[2], "GET", "backfill");
    assert_eq!(
        captured(&calls[3], "POST", "backfill:cancel"),
        json!({"runId":RUN})
    );
    captured(&calls[4], "GET", "backfill");
}

#[tokio::test]
async fn route_absence_is_reported_as_unsupported_not_as_not_found() {
    for status in [405, 501] {
        let (client, task) = server(vec![(status, String::new())]).await;
        assert_eq!(
            client
                .v5_migration("photos", "get", None)
                .await
                .unwrap_err()
                .exit_code(),
            7
        );
        task.await.unwrap();
    }
}

#[tokio::test]
async fn unset_configuration_is_not_found() {
    let (client, task) = server(vec![(
        404,
        json!({"error":{"status":"NOT_FOUND"}}).to_string(),
    )])
    .await;
    assert_eq!(
        client
            .v5_migration("photos", "get", None)
            .await
            .unwrap_err()
            .exit_code(),
        5
    );
    task.await.unwrap();
}

#[tokio::test]
async fn backfill_conflict_and_source_unreachable_keep_their_classes() {
    let (client, task) = server(vec![
        response(status()),
        (409, String::new()),
        response(config()),
        (503, String::new()),
        response(config()),
        (403, String::new()),
    ])
    .await;
    assert_eq!(
        client
            .v5_migration("photos", "start", Some(&BackfillStartRequest::default()))
            .await
            .unwrap_err()
            .exit_code(),
        6
    );
    assert_eq!(
        client
            .v5_migration_set("photos", &fixture_request(), true)
            .await
            .unwrap_err()
            .exit_code(),
        3
    );
    assert_eq!(
        client
            .v5_migration_set("photos", &fixture_request(), false)
            .await
            .unwrap_err()
            .exit_code(),
        4
    );
    task.await.unwrap();
}

#[tokio::test]
async fn error_bodies_never_echo_the_admin_credentials() {
    let (client, task) = server(vec![(
        403,
        json!({"error":{"message":"test-access test-secret"}}).to_string(),
    )])
    .await;
    let err = client
        .v5_migration("photos", "get", None)
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 4);
    assert!(!format!("{err:?} {err}").contains("test-"));
    task.await.unwrap();
}

#[tokio::test]
async fn invalid_bucket_or_config_never_reaches_the_network() {
    let (client, task) = server(vec![]).await;
    assert!(matches!(
        client.v5_migration("a/b", "get", None).await,
        Err(rc_core::Error::General(_) | rc_core::Error::InvalidPath(_))
    ));
    let mut r = fixture_request();
    r.source.endpoint = None;
    assert_eq!(
        client
            .v5_migration_set("photos", &r, false)
            .await
            .unwrap_err()
            .exit_code(),
        2
    );
    assert!(task.await.unwrap().is_empty());
}
