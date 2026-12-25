//! Process-level recovery hints when a replication target is registered.

#![cfg(not(windows))]

mod admin_support;

use std::process::Command;

use admin_support::{rc_host_alias, start_routed_test_server};

const ARN: &str = "arn:rustfs:replication:us-east-1:target-id:target-bucket";

fn assert_recovery(
    read_status: &'static str,
    write_status: &'static str,
    expected_error: &str,
    json: bool,
) {
    let (endpoint, requests) = start_routed_test_server(move |request| {
        let path = request.target.as_str();
        match request.method.as_str() {
            "HEAD" => ("200 OK", String::new()),
            "PUT" if path.contains("/set-remote-target?") => {
                ("200 OK", serde_json::json!(ARN).to_string())
            }
            "GET" if path.contains("replication") => (
                read_status,
                if read_status == "404 Not Found" {
                    "<Error><Code>ReplicationConfigurationNotFoundError</Code></Error>".to_string()
                } else {
                    "<Error><Code>AccessDenied</Code><Message>Rule read failed</Message></Error>"
                        .to_string()
                },
            ),
            "PUT" if path.contains("replication") => (
                write_status,
                "<Error><Code>InvalidRequest</Code><Message>Rule write failed</Message></Error>"
                    .to_string(),
            ),
            _ => ("404 Not Found", String::new()),
        }
    });
    let config = tempfile::tempdir().expect("create isolated config directory");
    let mut command = Command::new(admin_support::rc_binary());
    command.args(["--format", if json { "json" } else { "human" }]);
    let output = command
        .args([
            "bucket",
            "replication",
            "add",
            "source/source-bucket",
            "--remote-bucket",
            "target/target-bucket",
            "--id",
            "rule-1",
            "--force",
        ])
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_source", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_source", &endpoint)
        .env("RC_HOST_target", rc_host_alias(&endpoint))
        .output()
        .expect("execute rc");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains(expected_error), "{stderr}");
    assert!(stderr.contains(ARN), "{stderr}");
    assert!(stderr.contains("rule-1"), "{stderr}");
    let report: serde_json::Value;
    let recovery = if json {
        report = serde_json::from_str(&stderr).expect("JSON recovery report");
        report["details"]["suggestion"]
            .as_str()
            .expect("recovery suggestion")
    } else {
        &stderr
    };
    for expected in ["replication list", "If the rule is absent", "same command"] {
        assert!(recovery.contains(expected), "{recovery}");
    }
    let requests: Vec<_> = requests.try_iter().collect();
    assert!(
        requests
            .iter()
            .any(|request| request.target.contains("/set-remote-target?"))
    );
    assert!(requests.iter().all(|request| request.method != "DELETE"));
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method == "PUT" && request.target.contains("?replication"))
            .count(),
        usize::from(read_status == "404 Not Found")
    );
}

#[test]
fn reports_preserved_target_and_recovery_after_rule_rejection() {
    assert_recovery(
        "404 Not Found",
        "400 Bad Request",
        "Rule write failed",
        true,
    );
}

#[test]
fn advises_readback_before_retry_when_rule_commit_is_unclear() {
    assert_recovery(
        "404 Not Found",
        "500 Internal Server Error",
        "HTTP 500",
        false,
    );
}

#[test]
fn reports_preserved_target_when_reading_the_rules_fails() {
    assert_recovery("403 Forbidden", "200 OK", "Rule read failed", true);
}
