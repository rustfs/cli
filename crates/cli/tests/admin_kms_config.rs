#![cfg(not(windows))]

mod admin_support;

use std::fs::Permissions;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use admin_support::{
    CapturedAdminRequest, rc_binary, rc_host_alias, start_admin_sequence_test_server,
};
use jsonschema::Validator;
use serde_json::Value;

const OBSERVED: &str =
    r#"{"etag":"\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\""}"#;
const CONFIGURED: &str = r#"{"name":"kms","state":"CONFIGURED","provider":"local","etag":"\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\""}"#;
const RUNNING: &str = r#"{"name":"kms","state":"RUNNING","provider":"vault-transit","etag":"\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\""}"#;

fn conditional_request(
    receiver: &std::sync::mpsc::Receiver<CapturedAdminRequest>,
    action: &str,
) -> Value {
    let read = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("read revision");
    assert_eq!(read.method, "GET");
    assert_eq!(
        read.target,
        if matches!(action, "configure" | "reconfigure") {
            "/rustfs/admin/v5/kms/config?view=REVISION_ONLY"
        } else {
            "/rustfs/admin/v5/kms"
        }
    );
    let write = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("conditional write");
    assert_eq!(write.method, "POST");
    assert_eq!(write.target, format!("/rustfs/admin/v5/kms:{action}"));
    for req in [&read, &write] {
        assert!(
            req.headers
                .to_ascii_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
    }
    assert!(receiver.try_recv().is_err());
    let body: Value = serde_json::from_slice(&write.body).unwrap();
    assert_eq!(
        body["etag"],
        serde_json::from_str::<Value>(OBSERVED).unwrap()["etag"]
    );
    assert_eq!(body["requestId"].as_str().unwrap().len(), 36);
    body
}

const LOCAL_CONFIG: &str = r#"{
  "backend_type":"Local",
  "key_dir":"/var/lib/rustfs/kms",
  "master_key":"LOCAL_MASTER_MUST_NOT_APPEAR",
  "file_permissions":384,
  "default_key_id":"archive-key"
}"#;

const VAULT_KV2_CONFIG: &str = r#"{
  "backend_type":"VaultKV2",
  "address":"https://vault.example:8200",
  "auth_method":{"Token":{"token":"VAULT_TOKEN_MUST_NOT_APPEAR"}},
  "namespace":null,
  "mount_path":"transit",
  "kv_mount":"secret",
  "key_path_prefix":"rustfs/kms/keys"
}"#;

const VAULT_TRANSIT_CONFIG: &str = r#"{
  "backend_type":"VaultTransit",
  "address":"https://vault.example:8200",
  "auth_method":{"AppRole":{"role_id":"role-id","secret_id":"APPROLE_MUST_NOT_APPEAR"}},
  "mount_path":"transit"
}"#;

fn output_v3_validator() -> Validator {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/output_v3.json");
    let schema: Value = serde_json::from_str(
        &std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display())),
    )
    .expect("output v3 schema should parse");
    jsonschema::validator_for(&schema).expect("output v3 schema should compile")
}

fn assert_valid_v3(value: &Value) {
    let errors = output_v3_validator()
        .iter_errors(value)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    assert!(
        errors.is_empty(),
        "invalid v3 output:\n{}",
        errors.join("\n")
    );
}

fn protected_config(contents: &str) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().expect("create config file");
    file.write_all(contents.as_bytes())
        .expect("write config file");
    file.as_file()
        .set_permissions(Permissions::from_mode(0o600))
        .expect("protect config file");
    file
}

#[test]
fn kms_configure_accepts_all_native_backend_shapes_from_protected_files() {
    for (config, expected_backend) in [
        (LOCAL_CONFIG, "Local"),
        (VAULT_KV2_CONFIG, "VaultKV2"),
        (VAULT_TRANSIT_CONFIG, "VaultTransit"),
    ] {
        let config_dir = tempfile::tempdir().expect("create config dir");
        let config_file = protected_config(config);
        let response = CONFIGURED;
        let (endpoint, receiver, handle) =
            start_admin_sequence_test_server(vec![("200 OK", OBSERVED), ("200 OK", response)]);

        let output = Command::new(rc_binary())
            .args([
                "--json",
                "admin",
                "kms",
                "configure",
                "myalias",
                "--config-file",
                config_file.path().to_str().expect("UTF-8 config path"),
            ])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .env("NO_PROXY", "*")
            .env("no_proxy", "*")
            .output()
            .expect("run rc command");

        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
        assert!(!stdout.contains("MUST_NOT_APPEAR"));
        let value: Value = serde_json::from_str(&stdout).expect("stdout should be JSON");
        assert_eq!(value["data"]["operation"], "configure");
        assert_eq!(value["data"]["state"], "configured");
        assert_valid_v3(&value);

        let body = conditional_request(&receiver, "configure");
        assert_eq!(body["configuration"]["backend_type"], expected_backend);
        let mut expected = serde_json::from_str::<Value>(config).unwrap();
        expected
            .as_object_mut()
            .unwrap()
            .retain(|_, value| !value.is_null());
        assert_eq!(
            body["configuration"], expected,
            "write only supplied settings"
        );
        handle.join().expect("admin test server finished");
    }
}

#[test]
fn kms_configure_accepts_stdin_without_echoing_sensitive_input() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let response = CONFIGURED;
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", OBSERVED), ("200 OK", response)]);

    let mut child = Command::new(rc_binary())
        .args(["--json", "admin", "kms", "configure", "myalias", "--stdin"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn rc command");
    child
        .stdin
        .take()
        .expect("child stdin")
        .write_all(VAULT_KV2_CONFIG.as_bytes())
        .expect("write KMS config to stdin");
    let output = child.wait_with_output().expect("wait for rc command");

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    assert!(!stdout.contains("VAULT_TOKEN_MUST_NOT_APPEAR"));
    let body = conditional_request(&receiver, "configure");
    assert_eq!(
        body["configuration"]["auth_method"]["Token"]["token"],
        "VAULT_TOKEN_MUST_NOT_APPEAR"
    );
    handle.join().expect("admin test server finished");
}

#[test]
fn kms_configure_rejects_insecure_oversized_and_malformed_inputs_before_network() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let insecure = protected_config(LOCAL_CONFIG);
    insecure
        .as_file()
        .set_permissions(Permissions::from_mode(0o644))
        .expect("make config insecure");
    let malformed = protected_config(r#"{"backend_type":"Local","master_key":"SECRET"}"#);
    let oversized = protected_config(&"x".repeat(1024 * 1024 + 1));

    for file in [&insecure, &malformed, &oversized] {
        let output = Command::new(rc_binary())
            .args([
                "--json",
                "admin",
                "kms",
                "configure",
                "myalias",
                "--config-file",
                file.path().to_str().expect("UTF-8 config path"),
            ])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env(
                "RC_HOST_myalias",
                "http://ACCESS_KEY:SECRET_KEY@127.0.0.1:9",
            )
            .env("RC_ADMIN_ENDPOINT_myalias", "http://127.0.0.1:9")
            .output()
            .expect("run rc command");
        assert_eq!(output.status.code(), Some(2));
        let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
        assert!(!stderr.contains("SECRET"));
        let value: Value = serde_json::from_str(&stderr).expect("stderr should be JSON");
        assert_eq!(value["error"]["type"], "usage_error");
        assert_valid_v3(&value);
    }
}

#[test]
fn kms_reconfigure_uses_native_route_and_sanitizes_rejected_response() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let config_file = protected_config(VAULT_TRANSIT_CONFIG);
    let success = RUNNING;
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", OBSERVED), ("200 OK", success)]);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "kms",
            "reconfigure",
            "myalias",
            "--config-file",
            config_file.path().to_str().expect("UTF-8 config path"),
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .output()
        .expect("run rc command");
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout should be JSON");
    assert_eq!(value["data"]["operation"], "reconfigure");
    assert_eq!(value["data"]["state"], "running");
    assert_valid_v3(&value);
    let body = conditional_request(&receiver, "reconfigure");
    assert_eq!(body["configuration"]["backend_type"], "VaultTransit");
    handle.join().expect("admin test server finished");

    let rejected =
        r#"{"success":false,"message":"invalid token APPROLE_MUST_NOT_APPEAR","status":"Error"}"#;
    let (endpoint, _receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", OBSERVED), ("400 Bad Request", rejected)]);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "kms",
            "reconfigure",
            "myalias",
            "--config-file",
            config_file.path().to_str().expect("UTF-8 config path"),
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .output()
        .expect("run rc command");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(!stderr.contains("APPROLE_MUST_NOT_APPEAR"));
    handle.join().expect("admin test server finished");
}

#[test]
fn kms_start_maps_success_unconfigured_and_malformed_states() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    for (status, body, expected_code, expected_type) in [
        ("200 OK", RUNNING, 0, None),
        (
            "412 Precondition Failed",
            r#"{"error":{"status":"FAILED_PRECONDITION","message":"not configured MUST_NOT_APPEAR"}}"#,
            6,
            Some("conflict"),
        ),
        ("200 OK", "{not-json}", 3, Some("network_error")),
    ] {
        let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![(status, body)]);
        let output = Command::new(rc_binary())
            .args(["--json", "admin", "kms", "start", "myalias"])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .env("NO_PROXY", "*")
            .env("no_proxy", "*")
            .output()
            .expect("run rc command");
        assert_eq!(output.status.code(), Some(expected_code));
        let sent = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(sent.target, "/rustfs/admin/v5/kms:start");
        assert_eq!(sent.method, "POST");
        assert!(serde_json::from_slice::<Value>(&sent.body).unwrap()["requestId"].is_string());
        if body == "{not-json}" {
            let error: Value = serde_json::from_slice(&output.stderr).unwrap();
            assert_eq!(error["details"]["retryable"], false);
            assert!(
                error["error"]
                    .as_str()
                    .unwrap()
                    .contains("outcome is unknown")
            );
        }
        if let Some(t) = expected_type {
            assert!(!String::from_utf8_lossy(&output.stderr).contains("MUST_NOT_APPEAR"));
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stderr).unwrap()["details"]["type"],
                t
            );
        } else {
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout).unwrap()["state"],
                "RUNNING"
            );
        }
        handle.join().expect("admin test server finished");
    }
}

#[test]
fn kms_restart_requires_confirmation_and_posts_force_start() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let refused = Command::new(rc_binary())
        .args(["admin", "kms", "restart", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env(
            "RC_HOST_myalias",
            "http://ACCESS_KEY:SECRET_KEY@127.0.0.1:9",
        )
        .env("RC_ADMIN_ENDPOINT_myalias", "http://127.0.0.1:9")
        .output()
        .expect("run rc command");
    assert_eq!(refused.status.code(), Some(2));

    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", RUNNING), ("200 OK", RUNNING)]);
    let output = Command::new(rc_binary())
        .args(["--json", "admin", "kms", "restart", "myalias", "--yes"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .output()
        .expect("run rc command");
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout should be JSON");
    assert_eq!(value["state"], "RUNNING");
    let body = conditional_request(&receiver, "start");
    assert_eq!(body["force"], true);
    handle.join().expect("admin test server finished");

    let unavailable =
        r#"{"success":false,"message":"storage unavailable MUST_NOT_APPEAR","status":"Error"}"#;
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", RUNNING),
        ("503 Service Unavailable", unavailable),
    ]);
    let output = Command::new(rc_binary())
        .args(["--json", "admin", "kms", "restart", "myalias", "--yes"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .output()
        .expect("run rc command");
    assert_eq!(output.status.code(), Some(3));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(!stderr.contains("MUST_NOT_APPEAR"));
    let value: Value = serde_json::from_str(&stderr).expect("stderr should be JSON");
    assert_eq!(value["details"]["type"], "network_error");
    assert_eq!(conditional_request(&receiver, "start")["force"], true);
    handle.join().expect("admin test server finished");
}

#[test]
fn kms_stop_requires_confirmation_and_sanitizes_permission_denial() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let refused = Command::new(rc_binary())
        .args(["admin", "kms", "stop", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env(
            "RC_HOST_myalias",
            "http://ACCESS_KEY:SECRET_KEY@127.0.0.1:9",
        )
        .env("RC_ADMIN_ENDPOINT_myalias", "http://127.0.0.1:9")
        .output()
        .expect("run rc command");
    assert_eq!(refused.status.code(), Some(2));

    for (status, body, expected_code, expected_type) in [
        ("200 OK", CONFIGURED, 0, None),
        (
            "403 Forbidden",
            r#"{"message":"denied VAULT_TOKEN_MUST_NOT_APPEAR"}"#,
            4,
            Some("auth_error"),
        ),
    ] {
        let (endpoint, receiver, handle) =
            start_admin_sequence_test_server(vec![("200 OK", RUNNING), (status, body)]);
        let output = Command::new(rc_binary())
            .args(["--json", "admin", "kms", "stop", "myalias", "--yes"])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .env("NO_PROXY", "*")
            .env("no_proxy", "*")
            .output()
            .expect("run rc command");
        assert_eq!(output.status.code(), Some(expected_code));
        let bytes = if expected_code == 0 {
            &output.stdout
        } else {
            &output.stderr
        };
        let text = String::from_utf8(bytes.clone()).expect("output should be UTF-8");
        assert!(!text.contains("VAULT_TOKEN_MUST_NOT_APPEAR"));
        let value: Value = serde_json::from_str(&text).expect("output should be JSON");
        conditional_request(&receiver, "stop");
        if body == "{not-json}" {
            let error: Value = serde_json::from_slice(&output.stderr).unwrap();
            assert_eq!(error["details"]["retryable"], false);
            assert!(
                error["error"]
                    .as_str()
                    .unwrap()
                    .contains("outcome is unknown")
            );
        }
        if let Some(t) = expected_type {
            assert_eq!(value["details"]["type"], t);
        } else {
            assert_eq!(value["state"], "CONFIGURED");
        }
        handle.join().expect("admin test server finished");
    }
}
