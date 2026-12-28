#![cfg(not(windows))]

mod admin_support;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use admin_support::{rc_binary, rc_host_alias, start_admin_sequence_test_server};
use jsonschema::Validator;
use serde_json::Value;

fn output_v3_validator() -> Validator {
    let schema_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("schemas/output_v3.json");
    let schema = std::fs::read_to_string(&schema_path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", schema_path.display()));
    let schema: Value = serde_json::from_str(&schema).expect("output v3 schema should parse");
    jsonschema::validator_for(&schema).expect("output v3 schema should compile")
}

fn assert_valid_v3(value: &Value) {
    let validator = output_v3_validator();
    let errors = validator
        .iter_errors(value)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    assert!(
        errors.is_empty(),
        "capability output must satisfy output v3:\n{}",
        errors.join("\n")
    );
}

#[test]
fn v5_capabilities_only_use_the_configured_management_endpoint() {
    let advertised = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["ListBucketSummaries"],"supportedViews":[{"method":"ListBucketSummaries","views":["BASIC"]}],"features":["CANDIDATE_PAGING"]}"#;
    let mixed = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":[]}"#;
    for (status, response, should_succeed) in [
        ("200 OK", advertised, true),
        ("200 OK", mixed, true),
        ("200 OK", "<html>Console</html>", false),
        (
            "200 OK",
            r#"{"name":"apiCapabilities","apiVersion":"v4","methods":[]}"#,
            false,
        ),
        ("401 Unauthorized", "{}", false),
        ("403 Forbidden", "{}", false),
        (
            "404 Not Found",
            r#"{"error":{"message":"sensitive-capability-marker"}}"#,
            false,
        ),
    ] {
        let dir = tempfile::tempdir().expect("create config dir");
        let (management, requests, handle) =
            start_admin_sequence_test_server(vec![(status, response)]);
        let output = Command::new(rc_binary())
            .args([
                "--json",
                "admin",
                "capabilities",
                "myalias",
                "--api-version",
                "v5",
            ])
            .env("RC_CONFIG_DIR", dir.path())
            .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:9"))
            .env("RC_ADMIN_ENDPOINT_myalias", format!("{management}/proxy"))
            .output()
            .expect("run rc command");
        assert_eq!(
            output.status.success(),
            should_succeed,
            "{status} {response}"
        );
        let (json, empty) = if should_succeed {
            (&output.stdout, &output.stderr)
        } else {
            (&output.stderr, &output.stdout)
        };
        assert!(empty.is_empty(), "{status} {response}");
        assert!(!String::from_utf8_lossy(json).contains("sensitive-capability-marker"));
        let value: Value = serde_json::from_slice(json).expect("result should be JSON");
        assert_valid_v3(&value);
        if should_succeed {
            assert_eq!(value["data"]["api_version"], "v5");
            if response == advertised {
                assert_eq!(
                    value["data"]["capabilities"][0]["name"],
                    "ListBucketSummaries"
                );
                assert_eq!(value["data"]["features"][0], "CANDIDATE_PAGING");
                assert_eq!(value["data"]["supported_views"][0]["views"][0], "BASIC");
            } else {
                assert_eq!(value["data"]["capabilities"], serde_json::json!([]));
            }
        } else if matches!(status, "401 Unauthorized" | "403 Forbidden") {
            assert_eq!(value["error"]["type"], "auth_error");
            assert_eq!(
                value["error"]["suggestion"],
                "Verify the alias credentials for the management endpoint."
            );
        }
        let request = requests
            .recv_timeout(Duration::from_secs(5))
            .expect("captured management request");
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/proxy/rustfs/admin/v5/apiCapabilities");
        assert!(
            request
                .headers
                .to_ascii_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
        handle.join().expect("admin test server finished");
    }
}

#[test]
fn capabilities_json_success_satisfies_output_v3() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![(
        "200 OK",
        r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetCluster","GetStorage"]}"#,
    )]);

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "capabilities", "myalias"])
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
    assert_eq!(value["schema_version"], 3);
    assert_eq!(value["data"]["api_version"], "v5");
    let caps = value["data"]["capabilities"].as_array().unwrap();
    assert_eq!(caps.len(), 2);
    assert_eq!(caps[0]["name"], "GetCluster");
    assert!(caps.iter().all(|v| v["support"] == "supported"));
    assert_valid_v3(&value);
    let expected = "/rustfs/admin/v5/apiCapabilities";
    {
        let request = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("captured admin request");
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, expected);
    }
    handle.join().expect("admin test server finished");
}

#[test]
fn capabilities_json_version_gate_satisfies_output_v3() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) = start_admin_sequence_test_server(vec![(
        "404 Not Found",
        r#"{"code":"NotImplemented","message":"route body must not override HTTP 404"}"#,
    )]);

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "capabilities", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(5));
    assert!(output.stdout.is_empty());
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value["status"], "error");
    assert_valid_v3(&value);
    handle.join().expect("admin test server finished");
}

#[test]
fn capabilities_json_http_501_reports_stub_support() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) = start_admin_sequence_test_server(vec![(
        "501 Not Implemented",
        r#"{"code":"NotImplemented","message":"route is not implemented"}"#,
    )]);

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "capabilities", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(7));
    assert!(output.stdout.is_empty());
    let value: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(value["status"], "error");
    assert_valid_v3(&value);
    handle.join().expect("admin test server finished");
}

#[test]
fn capabilities_json_auth_error_satisfies_output_v3() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) = start_admin_sequence_test_server(vec![(
        "403 Forbidden",
        r#"{"code":"NotImplemented","message":"Access denied"}"#,
    )]);

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "capabilities", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(4));
    assert!(
        output.stdout.is_empty(),
        "errors must not be written to stdout"
    );
    let value: Value = serde_json::from_slice(&output.stderr).expect("stderr should be JSON");
    assert_eq!(value["error"]["type"], "auth_error");
    assert_valid_v3(&value);
    handle.join().expect("admin test server finished");
}

#[test]
fn capabilities_missing_alias_keeps_top_level_error_contract() {
    let config_dir = tempfile::tempdir().expect("create config dir");

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "capabilities", "missing"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(5));
    let value: Value = serde_json::from_slice(&output.stderr).expect("stderr should be JSON");
    assert!(value.get("schema_version").is_none());
    assert_eq!(value["details"]["type"], "not_found");
}
