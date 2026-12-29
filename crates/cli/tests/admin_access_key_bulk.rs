#![cfg(not(windows))]

mod admin_support;

use std::process::Command;
use std::time::Duration;

use admin_support::{
    rc_binary, rc_host_alias, start_admin_sequence_test_server, start_routed_test_server,
};

const CAPS: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["SearchAccessKeys"]}"#;
const BUILTIN: &str = r#"{"accessKeys":[{"name":"accessKeys/svc-builtin","parent":"alice","kind":"SERVICE_ACCOUNT","provider":"builtin","secretKey":"secret-canary"}]}"#;
const OPENID: &str = r#"{"accessKeys":[{"name":"accessKeys/sts-openid","parent":"alice","kind":"STS","provider":"openid","expireTime":"2027-01-01T00:00:00Z","sessionToken":"token-canary"}]}"#;
#[test]
fn bulk_access_keys_dispatches_advertised_mixed_providers_with_bounded_v3_output() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", CAPS),
        ("200 OK", BUILTIN),
        ("200 OK", OPENID),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "access-key",
            "ls",
            "myalias",
            "--provider",
            "openid,builtin",
            "--user",
            "alice",
            "--limit",
            "1",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout should be JSON");
    assert_eq!(value["schema_version"], 3);
    assert_eq!(value["type"], "iam_access_keys");
    assert_eq!(value["data"]["keys"][0]["provider"], "builtin");
    assert_eq!(value["data"]["keys"][0]["kind"], "service_account");
    assert_eq!(value["data"]["pagination"]["total"], 2);
    assert_eq!(value["data"]["pagination"]["truncated"], true);
    assert_eq!(value["data"]["pagination"]["next_offset"], 1);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("secret-canary"));
    assert!(!stdout.contains("token-canary"));
    assert!(output.stderr.is_empty());

    for provider in ["", "builtin", "openid"] {
        let request = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            request
                .headers
                .to_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
        if provider.is_empty() {
            assert_eq!(request.method, "GET");
            assert_eq!(request.target, "/rustfs/admin/v5/apiCapabilities");
            continue;
        }
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/rustfs/admin/v5/accessKeys:search");
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"provider":provider,"principals":["alice"]})
        );
    }
    handle.join().expect("admin test server finished");
}

fn list_all(endpoint: &str) -> std::process::Output {
    let config_dir = tempfile::tempdir().expect("create config dir");
    Command::new(rc_binary())
        .args(["--json", "admin", "access-key", "ls", "myalias", "--all"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
        .output()
        .expect("run rc command")
}

#[test]
fn bulk_access_keys_all_searches_every_page_for_multiple_owners() {
    let (endpoint, receiver) = start_routed_test_server(|request| {
        let body = match (request.method.as_str(), request.target.as_str()) {
            ("GET", "/rustfs/admin/v5/apiCapabilities") => CAPS,
            ("GET", "/rustfs/admin/v5/accessKeys?provider=builtin") => BUILTIN,
            ("POST", "/rustfs/admin/v5/accessKeys:search") => {
                let query: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
                if query["pageToken"] == "second" {
                    r#"{"accessKeys":[{"name":"accessKeys/sts-bob","parent":"bob","kind":"STS","provider":"builtin"}]}"#
                } else {
                    r#"{"accessKeys":[{"name":"accessKeys/svc-alice","parent":"alice","kind":"SERVICE_ACCOUNT","provider":"builtin"}],"nextPageToken":"second"}"#
                }
            }
            _ => return ("400 Bad Request", "{}".into()),
        };
        ("200 OK", body.into())
    });

    let output = list_all(&endpoint);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("parse key list");
    assert_eq!(value["data"]["pagination"]["total"], 2);
    assert_eq!(value["data"]["keys"][0]["parent_user"], "alice");
    assert_eq!(value["data"]["keys"][1]["parent_user"], "bob");

    let discovery = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(discovery.target, "/rustfs/admin/v5/apiCapabilities");
    for expected in [
        serde_json::json!({"provider":"builtin","principals":[]}),
        serde_json::json!({"provider":"builtin","principals":[],"pageToken":"second"}),
    ] {
        let request = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/rustfs/admin/v5/accessKeys:search");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&request.body).unwrap(),
            expected
        );
    }
    assert!(receiver.try_recv().is_err());
}

#[test]
fn bulk_access_keys_all_never_falls_back_to_self_when_denied() {
    let (endpoint, receiver) = start_routed_test_server(|request| match request.target.as_str() {
        "/rustfs/admin/v5/apiCapabilities" => ("200 OK", CAPS.into()),
        "/rustfs/admin/v5/accessKeys:search" => {
            ("403 Forbidden", r#"{"message":"denied-canary"}"#.into())
        }
        "/rustfs/admin/v5/accessKeys?provider=builtin" => ("200 OK", BUILTIN.into()),
        _ => ("400 Bad Request", "{}".into()),
    });

    let output = list_all(&endpoint);
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("parse list failure");
    assert_eq!(value["data"]["failures"][0]["target"], "all");
    assert_eq!(value["data"]["failures"][0]["type"], "auth_error");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("denied-canary"));
    assert_eq!(receiver.try_iter().count(), 2);
}

#[test]
fn bulk_access_keys_retains_partial_failure_and_returns_non_success() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", CAPS),
        ("200 OK", BUILTIN),
        ("403 Forbidden", r#"{"message":"secret-canary"}"#),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "access-key",
            "ls",
            "myalias",
            "--provider",
            "builtin,ldap",
            "--user",
            "alice",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(1));
    let value: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("stderr should be JSON");
    assert_eq!(value["type"], "iam_access_keys");
    assert_eq!(value["status"], "error");
    assert_eq!(value["data"]["keys"][0]["access_key"], "svc-builtin");
    assert_eq!(value["data"]["failures"][0]["provider"], "ldap");
    assert_eq!(value["data"]["failures"][0]["type"], "auth_error");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("secret-canary"));
    handle.join().expect("admin test server finished");
}
