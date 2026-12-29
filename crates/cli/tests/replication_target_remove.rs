//! Process-level contracts for deleting bucket replication targets.

#![cfg(not(windows))]

mod admin_support;

use std::process::Command;

use admin_support::{rc_host_alias, start_routed_test_server};

const ARN: &str = "arn:rustfs:replication:us-east-1:target-id:target-bucket";
const ORPHAN: &str = "arn:rustfs:replication:us-east-1:orphan-id:target-bucket";
const MISSING_TARGET: &str = "<Error><Code>InvalidRequest</Code><Message>Remote target not found for bucket: source-bucket</Message></Error>";

fn remove_rule(all: bool, status: &'static str, body: &'static str, expected: i32) {
    let removed = std::cell::Cell::new(false);
    let (endpoint, requests) = start_routed_test_server(move |request| {
        let target = request.target.as_str();
        match request.method.as_str() {
            "HEAD" => ("200 OK", String::new()),
            "GET" if target == "/rustfs/admin/v5/buckets/source-bucket/replicationTargets" => {
                let mut rows = vec![];
                for (id, arn) in [("target-id", ARN), ("orphan-id", ORPHAN)] {
                    if removed.get() && id == "target-id" && expected == 0 {
                        continue;
                    }
                    rows.push(serde_json::json!({"arn":arn,"name":format!("buckets/source-bucket/replicationTargets/{id}"),"etag":"\"e1\"","source":{"endpoint":"https://target.example.com","bucket":"target-bucket"}}));
                }
                (
                    "200 OK",
                    serde_json::json!({"replicationTargets":rows}).to_string(),
                )
            }
            "GET" if target.starts_with("/source-bucket") => (
                "200 OK",
                format!(
                    "<ReplicationConfiguration><Role>{ARN}</Role><Rule><ID>rule-1</ID><Priority>1</Priority><Status>Enabled</Status><Destination><Bucket>{ARN}</Bucket></Destination></Rule></ReplicationConfiguration>"
                ),
            ),
            "DELETE" if target.starts_with("/source-bucket") => {
                removed.set(true);
                ("204 No Content", String::new())
            }
            "DELETE"
                if target
                    .starts_with("/rustfs/admin/v5/buckets/source-bucket/replicationTargets/") =>
            {
                if target.contains("orphan-id") {
                    ("204 No Content", String::new())
                } else {
                    (status, body.to_string())
                }
            }
            _ => ("404 Not Found", String::new()),
        }
    });
    let config = tempfile::tempdir().expect("create isolated config directory");
    let mut command = Command::new(admin_support::rc_binary());
    command
        .args([
            "bucket",
            "replication",
            "remove",
            "source/source-bucket",
            "--force",
        ])
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_source", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_source", &endpoint);
    if all {
        command.arg("--all");
    } else {
        command.args(["--id", "rule-1"]);
    }
    let output = command.output().expect("execute rc");
    let deletes: Vec<_> = requests
        .try_iter()
        .filter(|request| request.method == "DELETE")
        .map(|request| request.target)
        .collect();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(expected), "{status}: {stderr}");
    assert!(deletes[0].starts_with("/source-bucket") && deletes[0].contains("replication"));
    let expected_deletes = if all {
        vec!["orphan-id"]
    } else if expected != 0 {
        vec!["target-id"]
    } else {
        vec![]
    };
    assert_eq!(
        &deletes[1..],
        expected_deletes
            .into_iter()
            .map(|id| format!(
                "/rustfs/admin/v5/buckets/source-bucket/replicationTargets/{id}?etag=%22e1%22"
            ))
            .collect::<Vec<_>>()
    );
    if expected != 0 {
        assert!(
            stderr.contains("Failed to remove remote target"),
            "{stderr}"
        );
    }
}

#[test]
fn removes_last_rule_when_s3_already_removed_target() {
    remove_rule(false, "400 Bad Request", MISSING_TARGET, 0);
}

#[test]
fn removes_orphan_after_s3_already_removed_a_referenced_target() {
    remove_rule(true, "400 Bad Request", MISSING_TARGET, 0);
}

#[test]
fn reports_other_admin_delete_errors() {
    for (status, body) in [
        (
            "400 Bad Request",
            "<Error><Code>InvalidRequest</Code><Message>Remote target is in use</Message></Error>",
        ),
        (
            "400 Bad Request",
            "<Error><Code>InvalidRequest</Code><Message>Remote target not found for bucket: other-bucket</Message></Error>",
        ),
        (
            "400 Bad Request",
            "<Error><Code>AccessDenied</Code><Message>Remote target not found for bucket: source-bucket</Message></Error>",
        ),
        ("403 Forbidden", MISSING_TARGET),
        ("404 Not Found", MISSING_TARGET),
        ("500 Internal Server Error", MISSING_TARGET),
    ] {
        remove_rule(false, status, body, 1);
    }
}
