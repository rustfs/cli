#![cfg(not(windows))]

mod admin_support;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use admin_support::{
    rc_binary, rc_host_alias, start_admin_sequence_test_server, start_admin_test_server,
};
use jsonschema::Validator;
use serde_json::Value;

fn output_v3_validator() -> Validator {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/output_v3.json");
    let contents = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    let schema: Value = serde_json::from_str(&contents).expect("output v3 schema should parse");
    jsonschema::validator_for(&schema).expect("output v3 schema should compile")
}

fn assert_valid_v3(value: &Value) {
    let errors = output_v3_validator()
        .iter_errors(value)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    assert!(
        errors.is_empty(),
        "replication diff output must satisfy output v3:\n{}",
        errors.join("\n")
    );
}

#[test]
fn replication_diff_emits_v3_json_and_forwards_prefix() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    const REPORT: &str = r#"{"bucket":"source","prefix":"reports/2026 Q3/","entries":[{"object":"reports/a.json","versionId":"v1","sizeBytes":"42","deleteMarker":false,"replicationStatus":"FAILED","lastModified":"2026-07-21T04:00:00Z"}],"truncated":false,"scannedVersions":"24"}"#;
    const OPERATION: &str = r#"{"name":"operations/diff","done":true,"metadata":{"state":"SUCCEEDED"},"response":{"name":"artifacts/diff","sizeBytes":"250","mediaType":"application/json","sha256":"67250a7a9d29aea09c7438306007169d295828dcd6d474bde4ea3853fc85f296"}}"#;
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", OPERATION), ("200 OK", REPORT)]);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "bucket",
            "replication",
            "diff",
            "myalias/source",
            "--prefix",
            "reports/2026 Q3/",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let payload: Value = serde_json::from_slice(&output.stdout).expect("JSON output");
    assert_eq!(payload["schema_version"], 3);
    assert_eq!(payload["type"], "replication");
    assert_eq!(payload["data"]["operation"], "diff");
    assert_eq!(payload["data"]["entries"][0]["version_id"], "v1");
    assert_eq!(payload["data"]["entries"][0]["object"], "reports/a.json");
    assert_valid_v3(&payload);

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "POST");
    assert!(
        request
            .target
            .starts_with("/rustfs/admin/v5/replicationDiffs?requestId=")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&request.body).unwrap(),
        serde_json::json!({"bucket":"source","prefix":"reports/2026 Q3/"})
    );
    let download = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(download.method, "GET");
    assert_eq!(download.target, "/rustfs/admin/media/v5/artifacts/diff");
    assert!(download.headers.contains("AWS4-HMAC-SHA256"));
    handle.join().expect("admin test server finished");
}

#[test]
fn replication_diff_missing_resource_uses_v3_error_envelope() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("404 Not Found", r#"{"message":"route missing"}"#)]);

    let output = Command::new(rc_binary())
        .args(["--json", "bucket", "replication", "diff", "myalias/source"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(5));
    assert!(output.stdout.is_empty());
    let payload: Value = serde_json::from_slice(&output.stderr).expect("JSON error output");
    assert_eq!(payload["type"], "replication");
    assert_eq!(payload["error"]["type"], "not_found");
    assert!(
        payload["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not found")
    );
    assert_valid_v3(&payload);

    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replication_inspections_require_management_aggregates_even_for_empty_streams() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let data = std::net::TcpListener::bind("127.0.0.1:0").expect("bind data endpoint");
    data.set_nonblocking(true).expect("set nonblocking");
    let data_endpoint = format!("http://{}", data.local_addr().expect("data address"));
    for (name, method) in [("diff", "POST"), ("mrf", "GET")] {
        let (endpoint, receiver, handle) = start_admin_test_server("");
        let output = Command::new(rc_binary())
            .args(["--json", "bucket", "replication", name, "myalias/source"])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias(&data_endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run rc command");
        assert!(!output.status.success(), "missing aggregate on {name}");
        let request = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("admin request");
        assert_eq!(request.method, method);
        if name == "diff" {
            assert!(
                request
                    .target
                    .starts_with("/rustfs/admin/v5/replicationDiffs?requestId=")
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&request.body).unwrap(),
                serde_json::json!({"bucket":"source"})
            );
        } else {
            assert_eq!(
                request.target,
                "/rustfs/admin/v5/replicationFailures?bucket=source&view=DETAIL"
            );
        }
        assert!(request.headers.contains("authorization: AWS4-HMAC-SHA256"));
        handle.join().expect("admin test server finished");
        assert_eq!(
            data.accept().expect_err("no data requests").kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}
