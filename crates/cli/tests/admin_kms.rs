#![cfg(not(windows))]

mod admin_support;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use admin_support::{
    rc_binary, rc_host_alias, start_admin_response_test_server, start_admin_sequence_test_server,
};
use jsonschema::Validator;
use serde_json::Value;

const RUNNING_STATUS: &str = r#"{
  "status":"Running",
  "backend_type":"VaultKV2",
  "healthy":true,
  "config_summary":{
    "backend_type":"VaultKV2",
    "default_key_id":"archive/key",
    "timeout_seconds":30,
    "retry_attempts":3,
    "enable_cache":true,
    "max_cached_keys":1000,
    "cache_ttl_seconds":3600,
    "cache_summary":{"max_keys":500,"ttl_seconds":900,"enable_metrics":true},
    "backend_summary":{
      "backend_type":"vault-kv2",
      "address":"https://user:MUST_NOT_APPEAR@vault.example/path?token=MUST_NOT_APPEAR",
      "auth_method_type":"approle",
      "has_stored_credentials":true,
      "skip_tls_verify":false,
      "token":"MUST_NOT_APPEAR",
      "secret_id":"MUST_NOT_APPEAR"
    }
  }
}"#;

const RUNTIME_STATUS_WITH_CAPABILITIES: &str = r#"{
  "backend_type":"vault-kv2",
  "backend_status":"healthy",
  "cache_enabled":true,
  "default_key_id":"archive/key",
  "capabilities":{
    "encrypt":true,
    "decrypt":true,
    "generate_data_key":true,
    "rotate":true,
    "enable_disable":true,
    "schedule_deletion":true,
    "versioning":true,
    "physical_delete":true,
    "update_key_metadata":true,
    "rewrap":true,
    "production_supported":true
  },
  "secret_token":"MUST_NOT_APPEAR"
}"#;

const KEY_LIST: &str = r#"{
  "success":true,
  "message":"keys listed successfully",
  "keys":[{
    "key_id":"archive/key",
    "description":"Archive key",
    "algorithm":"AES_256",
    "usage":"EncryptDecrypt",
    "status":"Active",
    "version":2,
    "metadata":{"owner":"storage"},
    "tags":{"environment":"prod"},
    "created_at":"2026-07-21T00:00:00Z",
    "rotated_at":null,
    "created_by":"admin"
  }],
  "truncated":true,
  "next_marker":"next/key"
}"#;

const KEY_STATUS: &str = r#"{
  "success":true,
  "message":"Key described successfully",
  "key_metadata":{
    "key_id":"archive/key",
    "key_state":"Enabled",
    "key_usage":"EncryptDecrypt",
    "description":"Archive key",
    "creation_date":"2026-07-21T00:00:00Z",
    "deletion_date":null,
    "origin":"AWS_KMS",
    "key_manager":"CUSTOMER",
    "tags":{"environment":"prod"}
  }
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

#[test]
fn kms_status_json_is_typed_and_redacts_unrecognized_secret_fields() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", RUNNING_STATUS),
        ("200 OK", RUNTIME_STATUS_WITH_CAPABILITIES),
    ]);

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "kms", "status", "myalias"])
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
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    assert!(!stdout.contains("MUST_NOT_APPEAR"));
    let value: Value = serde_json::from_str(&stdout).expect("stdout should be JSON");
    assert_eq!(value["type"], "kms");
    assert_eq!(value["data"]["operation"], "status");
    assert_eq!(value["data"]["state"], "running");
    assert_eq!(value["data"]["config"]["default_key_id"], "archive/key");
    assert_eq!(value["data"]["capabilities"]["rewrap"], true);
    assert_eq!(value["data"]["capabilities"]["production_supported"], true);
    assert_valid_v3(&value);

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured service-status request");
    assert_eq!(request.method, "GET");
    assert_eq!(request.target, "/rustfs/admin/v3/kms/service-status");
    let runtime_request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured status capabilities request");
    assert_eq!(runtime_request.method, "GET");
    assert_eq!(runtime_request.target, "/rustfs/admin/v3/kms/status");
    handle.join().expect("admin test server finished");
}

#[test]
fn kms_status_unconfigured_is_a_successful_human_result() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let body =
        r#"{"status":"NotConfigured","backend_type":null,"healthy":null,"config_summary":null}"#;
    let (endpoint, _receiver, handle) =
        start_admin_response_test_server("200 OK", "application/json", body.to_string());

    let output = Command::new(rc_binary())
        .args(["admin", "kms", "status", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    assert!(stdout.contains("State:          not-configured"));
    assert!(stdout.contains("Backend:        not configured"));
    handle.join().expect("admin test server finished");
}

#[test]
fn kms_key_list_json_preserves_pagination_and_encoded_marker() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) =
        start_admin_response_test_server("200 OK", "application/json", KEY_LIST.to_string());

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "kms",
            "key",
            "list",
            "myalias",
            "--limit",
            "25",
            "--marker",
            "marker/with space",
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
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout should be JSON");
    assert_eq!(value["data"]["operation"], "key_list");
    assert_eq!(value["data"]["keys"][0]["state"], "active");
    assert_eq!(
        value["data"]["pagination"]["continuation_token"],
        "next/key"
    );
    assert_valid_v3(&value);

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured request");
    assert_eq!(
        request.target,
        "/rustfs/admin/v3/kms/keys?limit=25&marker=marker%2Fwith%20space"
    );
    handle.join().expect("admin test server finished");
}

#[test]
fn kms_key_status_resolves_default_key_without_exporting_key_material() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", RUNNING_STATUS), ("200 OK", KEY_STATUS)]);

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "kms", "key", "status", "myalias"])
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
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout should be JSON");
    assert_eq!(value["data"]["operation"], "key_status");
    assert_eq!(value["data"]["key"]["key_id"], "archive/key");
    assert!(value["data"]["key"].get("plaintext_key").is_none());
    assert!(value["data"]["key"].get("ciphertext_blob").is_none());
    assert_valid_v3(&value);

    let first = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured status request");
    let second = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured key request");
    assert_eq!(first.target, "/rustfs/admin/v3/kms/service-status");
    assert_eq!(second.target, "/rustfs/admin/v3/kms/keys/archive%2Fkey");
    handle.join().expect("admin test server finished");
}

#[test]
fn kms_status_and_key_list_map_permission_and_route_absence() {
    for (command, status, expected_code, expected_type) in [
        (
            vec!["admin", "kms", "status", "myalias"],
            "403 Forbidden",
            4,
            "auth_error",
        ),
        (
            vec!["admin", "kms", "status", "myalias"],
            "404 Not Found",
            7,
            "unsupported_feature",
        ),
        (
            vec!["admin", "kms", "key", "list", "myalias"],
            "403 Forbidden",
            4,
            "auth_error",
        ),
        (
            vec!["admin", "kms", "key", "list", "myalias"],
            "404 Not Found",
            7,
            "unsupported_feature",
        ),
    ] {
        let config_dir = tempfile::tempdir().expect("create config dir");
        let (endpoint, _receiver, handle) = start_admin_response_test_server(
            status,
            "application/json",
            r#"{"code":"AccessDenied","message":"denied or unavailable"}"#.to_string(),
        );
        let output = Command::new(rc_binary())
            .arg("--json")
            .args(command)
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run rc command");

        assert_eq!(output.status.code(), Some(expected_code));
        let value: Value = serde_json::from_slice(&output.stderr).expect("stderr should be JSON");
        assert_eq!(value["type"], "kms");
        assert_eq!(value["error"]["type"], expected_type);
        assert_valid_v3(&value);
        handle.join().expect("admin test server finished");
    }
}

#[test]
fn kms_key_status_preserves_missing_key_and_malformed_exit_codes() {
    for (status, body, expected_code) in [
        (
            "404 Not Found",
            r#"{"code":"NoSuchKey","message":"missing key"}"#,
            5,
        ),
        ("200 OK", "{not-json}", 1),
    ] {
        let config_dir = tempfile::tempdir().expect("create config dir");
        let (endpoint, _receiver, handle) =
            start_admin_response_test_server(status, "application/json", body.to_string());
        let output = Command::new(rc_binary())
            .args(["admin", "kms", "key", "status", "myalias", "missing-key"])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run rc command");

        assert_eq!(output.status.code(), Some(expected_code));
        handle.join().expect("admin test server finished");
    }
}

#[test]
fn kms_key_create_posts_validated_metadata_and_emits_typed_result() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let body = r#"{
      "success":true,
      "message":"Key created successfully",
      "key_id":"key-123",
      "key_metadata":{
        "key_id":"key-123",
        "key_state":"Enabled",
        "key_usage":"EncryptDecrypt",
        "description":"Archive key",
        "tags":{"name":"archive","environment":"prod"},
        "plaintext_key":"MUST_NOT_APPEAR"
      },
      "plaintext_key":"MUST_NOT_APPEAR"
    }"#;
    let (endpoint, receiver, handle) =
        start_admin_response_test_server("200 OK", "application/json", body.to_string());

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "kms",
            "key",
            "create",
            "myalias",
            "--name",
            "archive",
            "--description",
            "Archive key",
            "--tag",
            "environment=prod",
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
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    assert!(!stdout.contains("MUST_NOT_APPEAR"));
    let value: Value = serde_json::from_str(&stdout).expect("stdout should be JSON");
    assert_eq!(value["data"]["operation"], "key_create");
    assert_eq!(value["data"]["key_id"], "key-123");
    assert_valid_v3(&value);

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured create request");
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/rustfs/admin/v3/kms/keys");
    let request_body: Value =
        serde_json::from_slice(&request.body).expect("create request body should be JSON");
    assert_eq!(request_body["description"], "Archive key");
    assert_eq!(request_body["tags"]["name"], "archive");
    assert_eq!(request_body["tags"]["environment"], "prod");
    assert!(request_body.get("plaintext_key").is_none());
    handle.join().expect("admin test server finished");
}

#[test]
fn kms_key_create_rejects_invalid_tags_and_maps_safe_typed_errors() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let invalid = Command::new(rc_binary())
        .args([
            "admin",
            "kms",
            "key",
            "create",
            "myalias",
            "--tag",
            "missing-separator",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env(
            "RC_HOST_myalias",
            "http://ACCESS_KEY:SECRET_KEY@127.0.0.1:9",
        )
        .env("RC_ADMIN_ENDPOINT_myalias", "http://127.0.0.1:9")
        .output()
        .expect("run rc command");
    assert_eq!(invalid.status.code(), Some(2));

    for (status, body, expected_code, expected_type) in [
        (
            "200 OK",
            r#"{"success":false,"message":"key already exists: MUST_NOT_APPEAR"}"#,
            6,
            "conflict",
        ),
        (
            "403 Forbidden",
            r#"{"success":false,"message":"permission denied: MUST_NOT_APPEAR"}"#,
            4,
            "auth_error",
        ),
    ] {
        let (endpoint, _receiver, handle) =
            start_admin_response_test_server(status, "application/json", body.to_string());
        let output = Command::new(rc_binary())
            .args(["--json", "admin", "kms", "key", "create", "myalias"])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run rc command");
        assert_eq!(output.status.code(), Some(expected_code));
        let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
        assert!(!stderr.contains("MUST_NOT_APPEAR"));
        let value: Value = serde_json::from_str(&stderr).expect("stderr should be JSON");
        assert_eq!(value["error"]["type"], expected_type);
        assert_valid_v3(&value);
        handle.join().expect("admin test server finished");
    }
}

#[test]
fn kms_key_delete_schedules_and_immediately_deletes_only_with_explicit_confirmation() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let scheduled_body = r#"{"success":true,"message":"scheduled","key_id":"key-123","deletion_date":"2026-07-28T00:00:00Z"}"#;
    let (endpoint, receiver, handle) =
        start_admin_response_test_server("200 OK", "application/json", scheduled_body.to_string());
    let scheduled = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "kms",
            "key",
            "delete",
            "myalias",
            "key-123",
            "--pending-window-days",
            "7",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");
    assert!(scheduled.status.success());
    let value: Value = serde_json::from_slice(&scheduled.stdout).expect("stdout should be JSON");
    assert_eq!(value["data"]["operation"], "key_delete");
    assert_eq!(value["data"]["immediate"], false);
    assert_valid_v3(&value);
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured delete request");
    assert_eq!(request.method, "DELETE");
    assert_eq!(request.target, "/rustfs/admin/v3/kms/keys/delete");
    let request_body: Value =
        serde_json::from_slice(&request.body).expect("delete request body should be JSON");
    assert_eq!(request_body["key_id"], "key-123");
    assert_eq!(request_body["pending_window_in_days"], 7);
    assert!(request_body.get("force_immediate").is_none());
    handle.join().expect("admin test server finished");

    for args in [
        vec!["admin", "kms", "key", "delete", "myalias", "key-123"],
        vec![
            "admin",
            "kms",
            "key",
            "delete",
            "myalias",
            "key-123",
            "--immediate",
            "--yes",
        ],
    ] {
        let refused = Command::new(rc_binary())
            .args(args)
            .env("RC_CONFIG_DIR", config_dir.path())
            .env(
                "RC_HOST_myalias",
                "http://ACCESS_KEY:SECRET_KEY@127.0.0.1:9",
            )
            .env("RC_ADMIN_ENDPOINT_myalias", "http://127.0.0.1:9")
            .output()
            .expect("run rc command");
        assert_eq!(refused.status.code(), Some(2));
    }

    let immediate_body =
        r#"{"success":true,"message":"deleted","key_id":"key-123","deletion_date":null}"#;
    let (endpoint, receiver, handle) =
        start_admin_response_test_server("200 OK", "application/json", immediate_body.to_string());
    let immediate = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "kms",
            "key",
            "delete",
            "myalias",
            "key-123",
            "--immediate",
            "--yes",
            "--confirm-immediate",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");
    assert!(immediate.status.success());
    let value: Value = serde_json::from_slice(&immediate.stdout).expect("stdout should be JSON");
    assert_eq!(value["data"]["immediate"], true);
    assert_valid_v3(&value);
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured immediate delete request");
    let request_body: Value =
        serde_json::from_slice(&request.body).expect("delete request body should be JSON");
    assert_eq!(request_body["force_immediate"], true);
    assert_eq!(request_body["confirm_key_id"], "key-123");
    assert!(request_body.get("pending_window_in_days").is_none());
    handle.join().expect("admin test server finished");

    let mismatched = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "kms",
            "key",
            "delete",
            "myalias",
            "key-123",
            "--immediate",
            "--yes",
            "--confirm-key-id",
            "wrong-key",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env(
            "RC_HOST_myalias",
            "http://ACCESS_KEY:SECRET_KEY@127.0.0.1:9",
        )
        .env("RC_ADMIN_ENDPOINT_myalias", "http://127.0.0.1:9")
        .output()
        .expect("run rc command");
    assert_eq!(mismatched.status.code(), Some(2));
    let mismatch_err: Value =
        serde_json::from_slice(&mismatched.stderr).expect("stderr should be JSON");
    assert_valid_v3(&mismatch_err);
}

#[test]
fn kms_key_delete_preserves_missing_key_exit_code() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let body = r#"{"success":false,"message":"key not found: MUST_NOT_APPEAR","key_id":"missing"}"#;
    let (endpoint, _receiver, handle) =
        start_admin_response_test_server("404 Not Found", "application/json", body.to_string());
    let output = Command::new(rc_binary())
        .args([
            "--json", "admin", "kms", "key", "delete", "myalias", "missing", "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");
    assert_eq!(output.status.code(), Some(5));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(!stderr.contains("MUST_NOT_APPEAR"));
    let value: Value = serde_json::from_str(&stderr).expect("stderr should be JSON");
    assert_eq!(value["error"]["type"], "not_found");
    assert_valid_v3(&value);
    handle.join().expect("admin test server finished");
}

#[test]
fn kms_key_cancel_deletion_posts_key_id_and_maps_unavailable_and_malformed() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let body = r#"{"success":true,"message":"cancelled","key_id":"key-123","key_metadata":{"key_id":"key-123","key_state":"Enabled","key_usage":"EncryptDecrypt","tags":{}}}"#;
    let (endpoint, receiver, handle) =
        start_admin_response_test_server("200 OK", "application/json", body.to_string());
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "kms",
            "key",
            "cancel-deletion",
            "myalias",
            "key-123",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");
    assert!(output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout should be JSON");
    assert_eq!(value["data"]["operation"], "key_cancel_deletion");
    assert_eq!(value["data"]["key_id"], "key-123");
    assert_valid_v3(&value);
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured cancel request");
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/rustfs/admin/v3/kms/keys/cancel-deletion");
    let request_body: Value =
        serde_json::from_slice(&request.body).expect("cancel request body should be JSON");
    assert_eq!(request_body["key_id"], "key-123");
    handle.join().expect("admin test server finished");

    for (status, body, expected_code, expected_type) in [
        (
            "200 OK",
            r#"{"success":false,"message":"kms service is not running: MUST_NOT_APPEAR","key_id":"key-123"}"#,
            3,
            "network_error",
        ),
        ("200 OK", "{not-json}", 1, "general_error"),
    ] {
        let (endpoint, _receiver, handle) =
            start_admin_response_test_server(status, "application/json", body.to_string());
        let output = Command::new(rc_binary())
            .args([
                "--json",
                "admin",
                "kms",
                "key",
                "cancel-deletion",
                "myalias",
                "key-123",
            ])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run rc command");
        assert_eq!(output.status.code(), Some(expected_code));
        let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
        assert!(!stderr.contains("MUST_NOT_APPEAR"));
        let value: Value = serde_json::from_str(&stderr).expect("stderr should be JSON");
        assert_eq!(value["error"]["type"], expected_type);
        assert_valid_v3(&value);
        handle.join().expect("admin test server finished");
    }
}

#[test]
fn kms_aws_capabilities_unreadable_keys_and_impact_satisfy_contract() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let aws_service = r#"{
      "status":"Running",
      "backend_type":"AWS",
      "healthy":true,
      "config_summary":{
        "backend_type":"AWS",
        "default_key_id":"arn:aws:kms:us-east-1:123456789012:key/1",
        "timeout_seconds":30,
        "retry_attempts":3,
        "enable_cache":true,
        "backend_summary":{"backend_type":"aws","region":"us-east-1"}
      }
    }"#;
    let aws_runtime = r#"{
      "backend_type":"aws",
      "backend_status":"healthy",
      "cache_enabled":true,
      "capabilities":{
        "encrypt":true,
        "decrypt":true,
        "generate_data_key":true,
        "rotate":false,
        "enable_disable":true,
        "schedule_deletion":true,
        "versioning":false,
        "physical_delete":false,
        "update_key_metadata":true,
        "rewrap":false,
        "production_supported":true
      }
    }"#;
    let (endpoint, _receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", aws_service), ("200 OK", aws_runtime)]);
    let human = Command::new(rc_binary())
        .args(["admin", "kms", "status", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");
    assert!(human.status.success());
    let text = String::from_utf8(human.stdout).expect("UTF-8 stdout");
    assert!(text.contains("Backend:        aws"));
    assert!(text.contains("Capabilities:"));
    assert!(text.contains("Rewrap:             false"));
    handle.join().expect("server finished");

    // Unreadable keys are surfaced in both human and JSON output instead of silently dropped.
    let damaged_list = r#"{
      "success":true,
      "message":"keys listed",
      "keys":[],
      "truncated":false,
      "next_marker":null,
      "unreadable_key_ids":["corrupt-key-a"]
    }"#;
    let (endpoint, _receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", damaged_list), ("200 OK", damaged_list)]);
    let list_human = Command::new(rc_binary())
        .args(["admin", "kms", "key", "list", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");
    assert!(list_human.status.success());
    let list_stdout = String::from_utf8(list_human.stdout).expect("UTF-8 stdout");
    assert!(list_stdout.contains("corrupt-key-a"));
    assert!(list_stdout.contains("unreadable"));
    assert!(!list_stdout.contains("No KMS keys found"));

    let list_json = Command::new(rc_binary())
        .args(["--json", "admin", "kms", "key", "list", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");
    assert!(list_json.status.success());
    let parsed_list: Value = serde_json::from_slice(&list_json.stdout).expect("JSON stdout");
    assert_eq!(
        parsed_list["data"]["unreadable_key_ids"][0],
        "corrupt-key-a"
    );
    assert_valid_v3(&parsed_list);
    handle.join().expect("server finished");

    // Key status --impact requests ?impact=true and validates against v3 schema.
    let impact_body = r#"{
      "success":true,
      "message":"described",
      "key_metadata":{"key_id":"key-1","key_state":"Enabled","key_usage":"EncryptDecrypt","tags":{}},
      "impact":{
        "key_id":"key-1",
        "completeness":"exact",
        "coverage":{"scanned":["bucket-default-encryption","service-default-key"],"not_scanned":["object-envelopes","in-progress-multipart-uploads"]},
        "references":[{"kind":"bucket-default-encryption","id":"archive","detail":"bucket default SSE-KMS"}]
      }
    }"#;
    let (endpoint, receiver, handle) =
        start_admin_response_test_server("200 OK", "application/json", impact_body.to_string());
    let impact_out = Command::new(rc_binary())
        .args([
            "--json", "admin", "kms", "key", "status", "myalias", "key-1", "--impact",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");
    assert!(impact_out.status.success());
    let impact_json: Value = serde_json::from_slice(&impact_out.stdout).expect("JSON stdout");
    assert_eq!(impact_json["data"]["impact"]["completeness"], "exact");
    assert_valid_v3(&impact_json);
    let captured = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("impact request");
    assert_eq!(
        captured.target,
        "/rustfs/admin/v3/kms/keys/key-1?impact=true"
    );
    handle.join().expect("server finished");
}

#[test]
fn kms_lifecycle_metadata_reload_clear_cache_backup_restore_and_rekey_satisfy_v3() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let key_mutation = r#"{"success":true,"message":"ok","key_id":"key-1","key_metadata":{"key_id":"key-1","key_state":"Enabled","key_usage":"EncryptDecrypt","tags":{"env":"prod"}}}"#;
    let reload_body = r#"{"success":true,"message":"reloaded","status":"Running"}"#;
    let clear_body = r#"{"status":"success","message":"cleared"}"#;
    let backup_status_body = r#"{
      "service_status":"Running",
      "backend":"local",
      "responsibility":"full-material",
      "export_supported":true,
      "deployment_identity":"dep-1",
      "backup_root":"/backups",
      "backup_kek_configured":true,
      "backup_kek_id":"kek-1",
      "backup_kek_version":1,
      "target_key_dir":"/var/lib/kms"
    }"#;
    let backup_create_body = r#"{
      "backup_id":"bundle-1",
      "snapshot_generation":7,
      "deployment_identity":"dep-1",
      "artifact_count":3,
      "manifest_digest":"sha256:abc",
      "backup_kek_id":"kek-1",
      "backup_kek_version":1,
      "sanitized_config_included":true
    }"#;
    let dry_run_body = r#"{
      "report":{
        "backup_id":"bundle-1",
        "target_deployment_identity":"dep-1",
        "blockers":[],
        "conflicts":[],
        "external_mismatches":[]
      },
      "config_comparison":null
    }"#;
    let restore_body = r#"{
      "backup_id":"bundle-1",
      "snapshot_generation":7,
      "restored_key_ids":["key-1"],
      "salt_restored":true,
      "resumed":false
    }"#;
    let abort_body = r#"{"target_key_dir":"/var/lib/kms","aborted":true}"#;
    let rekey_body = r#"{
      "job_id":"job-1",
      "state":"running",
      "buckets":["archive"],
      "current_bucket":"archive",
      "scanned":4,
      "rewrapped":2,
      "already_current":2,
      "not_applicable":0,
      "failed":0
    }"#;

    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", key_mutation),
        ("200 OK", key_mutation),
        ("200 OK", key_mutation),
        ("200 OK", key_mutation),
        ("200 OK", key_mutation),
        ("200 OK", key_mutation),
        ("200 OK", reload_body),
        ("200 OK", clear_body),
        ("200 OK", backup_status_body),
        ("200 OK", backup_create_body),
        ("200 OK", dry_run_body),
        ("200 OK", restore_body),
        ("200 OK", abort_body),
        ("200 OK", rekey_body),
        ("200 OK", rekey_body),
        ("200 OK", rekey_body),
    ]);

    let commands: Vec<(&[&str], &str, &str)> = vec![
        (
            &["admin", "kms", "key", "rotate", "myalias", "key-1"],
            "key_rotate",
            "/rustfs/admin/v3/kms/keys/rotate",
        ),
        (
            &["admin", "kms", "key", "enable", "myalias", "key-1"],
            "key_enable",
            "/rustfs/admin/v3/kms/keys/enable",
        ),
        (
            &["admin", "kms", "key", "disable", "myalias", "key-1"],
            "key_disable",
            "/rustfs/admin/v3/kms/keys/disable",
        ),
        (
            &[
                "admin",
                "kms",
                "key",
                "set-description",
                "myalias",
                "key-1",
                "--description",
                "Archive",
            ],
            "key_set_description",
            "/rustfs/admin/v3/kms/keys/update-description",
        ),
        (
            &[
                "admin", "kms", "key", "tag", "myalias", "key-1", "--tag", "env=prod",
            ],
            "key_tag",
            "/rustfs/admin/v3/kms/keys/tag",
        ),
        (
            &[
                "admin",
                "kms",
                "key",
                "untag",
                "myalias",
                "key-1",
                "--tag-key",
                "env",
            ],
            "key_untag",
            "/rustfs/admin/v3/kms/keys/untag",
        ),
        (
            &["admin", "kms", "reload", "myalias"],
            "reload",
            "/rustfs/admin/v3/kms/reload",
        ),
        (
            &["admin", "kms", "clear-cache", "myalias"],
            "clear_cache",
            "/rustfs/admin/v3/kms/clear-cache",
        ),
        (
            &["admin", "kms", "backup", "status", "myalias"],
            "backup_status",
            "/rustfs/admin/v3/kms/backup",
        ),
        (
            &[
                "admin",
                "kms",
                "backup",
                "create",
                "myalias",
                "--backup-id",
                "bundle-1",
            ],
            "backup_create",
            "/rustfs/admin/v3/kms/backup",
        ),
        (
            &["admin", "kms", "restore", "myalias", "bundle-1"],
            "restore_dry_run",
            "/rustfs/admin/v3/kms/restore/dry-run",
        ),
        (
            &[
                "admin",
                "kms",
                "restore",
                "myalias",
                "bundle-1",
                "--confirm-backup-id",
                "bundle-1",
                "--confirm-conflict-policy",
                "restore-into-empty-target",
            ],
            "restore",
            "/rustfs/admin/v3/kms/restore",
        ),
        (
            &[
                "admin",
                "kms",
                "restore",
                "abort",
                "myalias",
                "--confirm-target-key-dir",
                "/var/lib/kms",
            ],
            "restore_abort",
            "/rustfs/admin/v3/kms/restore/abort",
        ),
        (
            &[
                "admin", "kms", "rekey", "start", "myalias", "--bucket", "archive",
            ],
            "rekey_start",
            "/rustfs/admin/v3/kms/keys/rekey",
        ),
        (
            &["admin", "kms", "rekey", "status", "myalias"],
            "rekey_status",
            "/rustfs/admin/v3/kms/keys/rekey/status",
        ),
        (
            &["admin", "kms", "rekey", "cancel", "myalias"],
            "rekey_cancel",
            "/rustfs/admin/v3/kms/keys/rekey/cancel",
        ),
    ];

    for (args, expected_operation, expected_target) in commands {
        let output = Command::new(rc_binary())
            .arg("--json")
            .args(args)
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run rc command");
        assert!(
            output.status.success(),
            "command {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).expect("JSON stdout");
        assert_eq!(value["data"]["operation"], expected_operation);
        assert_valid_v3(&value);
        let captured = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("captured request");
        assert_eq!(captured.target, expected_target);
    }
    handle.join().expect("server finished");

    // Safety gates: restore rejects --yes and partial confirmation; restore abort rejects missing --confirm-target-key-dir.
    for bad_args in [
        vec!["admin", "kms", "restore", "myalias", "bundle-1", "--yes"],
        vec![
            "--json",
            "admin",
            "kms",
            "restore",
            "myalias",
            "bundle-1",
            "--confirm-backup-id",
            "bundle-1",
        ],
        vec!["--json", "admin", "kms", "restore", "abort", "myalias"],
    ] {
        let refused = Command::new(rc_binary())
            .args(&bad_args)
            .env("RC_CONFIG_DIR", config_dir.path())
            .env(
                "RC_HOST_myalias",
                "http://ACCESS_KEY:SECRET_KEY@127.0.0.1:9",
            )
            .env("RC_ADMIN_ENDPOINT_myalias", "http://127.0.0.1:9")
            .output()
            .expect("run rc command");
        assert_eq!(
            refused.status.code(),
            Some(2),
            "args {bad_args:?} must exit 2"
        );
    }
}
