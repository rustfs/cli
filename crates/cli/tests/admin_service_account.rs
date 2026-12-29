#![cfg(not(windows))]

mod admin_support;

use std::fs;
use std::process::Command;
use std::time::Duration;

use admin_support::{
    rc_binary, rc_host_alias, run_with_stdin, start_admin_sequence_test_server,
    start_admin_test_server,
};

const ACCOUNT: &str = r#"{"name":"serviceAccounts/service-key","parent":"users/ACCESS_KEY","accessKey":"service-key","enabled":true,"impliedPolicy":true,"etag":"\"sa-1\""}"#;
#[test]
fn service_account_create_accepts_inline_policy_json() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(ACCOUNT);
    let policy = r#"{"Version":"2012-10-17","Statement":[]}"#;

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "create",
            "myalias",
            "service-key",
            "service-secret",
            "--policy-json",
            policy,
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
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/rustfs/admin/v5/serviceAccounts");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("service-secret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("service-secret"));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON output");
    assert!(result.get("secret_key").is_none());
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_create_masks_a_supplied_secret_in_text() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(ACCOUNT);
    let output = Command::new(rc_binary())
        .args([
            "admin",
            "service-account",
            "create",
            "myalias",
            "service-key",
            "--secret-from-env",
            "SERVICE_ACCOUNT_SECRET",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .env("SERVICE_ACCOUNT_SECRET", "service-secret")
        .output()
        .expect("run rc command");
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("service-key"));
    assert!(!stdout.contains("service-secret"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("service-secret"));
    assert_eq!(receiver.recv().expect("create account").method, "POST");
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_create_sends_target_user_for_another_parent() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(ACCOUNT);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "create",
            "myalias",
            "service-key",
            "service-secret",
            "--user",
            "test-user",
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
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/rustfs/admin/v5/serviceAccounts");
    let body: serde_json::Value =
        serde_json::from_slice(&request.body).expect("create body should be JSON");
    assert_eq!(body["parent"], "users/test-user");
    assert_eq!(body["accessKey"], "service-key");
    assert!(body.get("secretKey").is_some());
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_create_omits_target_user_when_parent_is_the_caller() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(ACCOUNT);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "create",
            "myalias",
            "service-key",
            "service-secret",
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
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    let body: serde_json::Value =
        serde_json::from_slice(&request.body).expect("create body should be JSON");
    assert_eq!(body["parent"], "users/ACCESS_KEY");
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_create_omits_empty_user_flag_from_request_body() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(ACCOUNT);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "create",
            "myalias",
            "service-key",
            "service-secret",
            "--user",
            "",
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
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    let body: serde_json::Value =
        serde_json::from_slice(&request.body).expect("create body should be JSON");
    assert_eq!(body["parent"], "users/ACCESS_KEY");
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_create_rejects_invalid_inline_policy_json() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let output = Command::new(rc_binary())
        .args([
            "admin",
            "service-account",
            "create",
            "myalias",
            "service-key",
            "service-secret",
            "--policy-json",
            "{not-json}",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Policy JSON is not valid JSON"));
}

#[test]
fn service_account_update_dispatches_to_update_endpoint() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let policy_dir = tempfile::tempdir().expect("create policy dir");
    let policy_path = policy_dir.path().join("policy.json");
    fs::write(&policy_path, r#"{"Version":"2012-10-17","Statement":[]}"#)
        .expect("write policy file");
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", ACCOUNT), ("200 OK", "{}")]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "update",
            "myalias",
            "service-key",
            "--policy",
            policy_path.to_str().expect("UTF-8 policy path"),
            "--description",
            "Updated description",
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
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON output");
    assert_eq!(payload["success"], true);
    assert_eq!(payload["access_key"], "service-key");

    let current = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(current.method, "GET");
    assert_eq!(
        current.target,
        "/rustfs/admin/v5/serviceAccounts/service-key"
    );
    assert!(
        current
            .headers
            .to_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "PATCH");
    assert_eq!(
        request.target,
        "/rustfs/admin/v5/serviceAccounts/service-key?updateMask=description%2Cpolicy"
    );
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["etag"], "\"sa-1\"");
    assert!(
        request
            .headers
            .to_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
    assert_eq!(body["description"], "Updated description");
    assert_eq!(body["policy"]["Version"], "2012-10-17");
    assert_eq!(body["name"], "serviceAccounts/service-key");
    assert!(body.get("newSecretKey").is_none());
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_create_reads_secret_from_environment() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(ACCOUNT);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "create",
            "myalias",
            "service-key",
            "--secret-from-env",
            "SERVICE_ACCOUNT_SECRET",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .env("SERVICE_ACCOUNT_SECRET", "create-env-secret")
        .output()
        .expect("run rc command");

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/rustfs/admin/v5/serviceAccounts");
    let body: serde_json::Value =
        serde_json::from_slice(&request.body).expect("create body should be JSON");
    assert_eq!(body["accessKey"], "service-key");
    assert_eq!(body["secretKey"], "create-env-secret");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("create-env-secret"));
    assert!(
        serde_json::from_str::<serde_json::Value>(&stdout)
            .unwrap()
            .get("secret_key")
            .is_none()
    );
    assert!(!String::from_utf8_lossy(&output.stderr).contains("service-secret"));
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_create_reads_secret_from_stdin_file() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(ACCOUNT);
    let mut command = Command::new(rc_binary());
    command
        .args([
            "--json",
            "admin",
            "service-account",
            "create",
            "myalias",
            "service-key",
            "--secret-file",
            "-",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint);

    let output = run_with_stdin(command, "create-stdin-secret\nignored-second-line\n");

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    let body: serde_json::Value =
        serde_json::from_slice(&request.body).expect("create body should be JSON");
    assert_eq!(body["accessKey"], "service-key");
    assert_eq!(body["secretKey"], "create-stdin-secret");
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_create_requires_a_secret_source_without_a_terminal() {
    let config_dir = tempfile::tempdir().expect("create config dir");

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "create",
            "myalias",
            "service-key",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2), "expected UsageError");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--secret-from-env"), "stderr: {stderr}");
    assert!(stderr.contains("--secret-file"), "stderr: {stderr}");
}

#[test]
fn service_account_update_reads_secret_from_environment() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", ACCOUNT), ("200 OK", "{}")]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "update",
            "myalias",
            "service-key",
            "--secret-from-env",
            "SERVICE_ACCOUNT_UPDATE_SECRET",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .env("SERVICE_ACCOUNT_UPDATE_SECRET", "update-env-secret")
        .output()
        .expect("run rc command");

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let current = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(current.method, "GET");
    assert_eq!(
        current.target,
        "/rustfs/admin/v5/serviceAccounts/service-key"
    );
    assert!(
        current
            .headers
            .to_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.target,
        "/rustfs/admin/v5/serviceAccounts/service-key:rotateSecret"
    );
    let body: serde_json::Value =
        serde_json::from_slice(&request.body).expect("update body should be JSON");
    assert_eq!(body["newSecretKey"], "update-env-secret");
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["etag"], "\"sa-1\"");
    assert!(
        request
            .headers
            .to_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_update_reads_secret_from_file() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let secret_dir = tempfile::tempdir().expect("create secret dir");
    let secret_path = secret_dir.path().join("secret.txt");
    fs::write(&secret_path, "update-file-secret\n").expect("write secret file");
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", ACCOUNT), ("200 OK", "{}")]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "update",
            "myalias",
            "service-key",
            "--secret-file",
            secret_path.to_str().expect("UTF-8 secret path"),
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let current = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(current.method, "GET");
    assert_eq!(
        current.target,
        "/rustfs/admin/v5/serviceAccounts/service-key"
    );
    assert!(
        current
            .headers
            .to_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.target,
        "/rustfs/admin/v5/serviceAccounts/service-key:rotateSecret"
    );
    let body: serde_json::Value =
        serde_json::from_slice(&request.body).expect("update body should be JSON");
    assert_eq!(body["newSecretKey"], "update-file-secret");
    assert_eq!(body.as_object().expect("request object").len(), 2);
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["etag"], "\"sa-1\"");
    assert!(
        request
            .headers
            .to_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
    handle.join().expect("admin test server finished");
}

#[test]
fn service_account_update_requires_at_least_one_field() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let output = Command::new(rc_binary())
        .args([
            "admin",
            "service-account",
            "update",
            "myalias",
            "service-key",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("at least one field"));
}

#[test]
fn service_account_update_rejects_missing_policy_file() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let output = Command::new(rc_binary())
        .args([
            "admin",
            "service-account",
            "update",
            "myalias",
            "service-key",
            "--policy",
            "/definitely/not/a/policy.json",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Failed to read policy file"));
}

#[test]
fn service_account_update_refuses_metadata_and_rotation_together() {
    let config = tempfile::tempdir().unwrap();
    let (endpoint, requests) =
        admin_support::start_routed_test_server(|_| ("500 Internal Server Error", String::new()));
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "service-account",
            "update",
            "myalias",
            "service-key",
            "--description",
            "new",
            "--secret-key",
            "replacement-secret",
        ])
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(requests.try_iter().count(), 0);
    for data in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(data).contains("replacement-secret"));
    }
}
