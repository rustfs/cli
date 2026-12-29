//! Binary-level contract tests for `rc admin bucket migration`.
#![cfg(not(windows))]

mod admin_support;

use admin_support::{
    rc_binary, rc_host_alias, start_admin_sequence_test_server, start_routed_test_server,
};
use serde_json::Value;
use std::process::{Command, Output};
use std::time::Duration;

const GET_RESPONSE: &str = r#"{"name":"buckets/photos/migration","bucketIncarnationId":"photos-1","etag":"\"config-revision\"","configured":true,"source":{"provider":"MINIO","bucket":"legacy-photos","endpoint":"https://source.example.com:9000"},"credentialsConfigured":true,"enabled":true}"#;
const STATUS: &str = r#"{"name":"buckets/photos/migrationStatus","bucketIncarnationId":"photos-1","configured":true,"enabled":true,"etag":"\"status-revision\"","inflightPulls":"1","queueDepth":"1","lastSourceError":null,"backfill":{"state":"RUNNING"}}"#;
const BACKFILL_JOB: &str = r#"{"name":"buckets/photos/backfill","job":{"runId":"11111111-1111-4111-8111-111111111111","state":"RUNNING"}}"#;
const BACKFILL_JOB_COMPLETED: &str = r#"{"name":"buckets/photos/backfill","job":{"runId":"11111111-1111-4111-8111-111111111111","state":"SUCCEEDED"}}"#;

fn run(endpoint: &str, args: &[&str], env: &[(&str, &str)]) -> Output {
    let config = tempfile::tempdir().unwrap();
    let mut command = Command::new(rc_binary());
    command
        .args(["admin", "bucket", "migration"])
        .args(args)
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_myalias", rc_host_alias(endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
        .env_remove("RC_ODM_SECRET_KEY")
        .env("NO_PROXY", "*")
        .env("no_proxy", "*");
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn get_reads_the_native_resource_without_returning_credentials() {
    check_read("get", "migration", GET_RESPONSE);
}

#[test]
fn status_preserves_null_errors_and_live_backfill_progress() {
    check_read("status", "migrationStatus", STATUS);
}

fn check_read(action: &str, suffix: &str, response: &'static str) {
    let (endpoint, requests, server) =
        start_admin_sequence_test_server(vec![("200 OK", response); 2]);
    for format in ["--json", ""] {
        let mut args = vec![action, "myalias/photos"];
        if !format.is_empty() {
            args.push(format);
        }
        let output = run(&endpoint, &args, &[]);
        assert!(output.status.success(), "{}", stderr(&output));
        let data: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(data, serde_json::from_str::<Value>(response).unwrap());
        assert!(data.get("credentials").is_none());
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.target,
            format!("/rustfs/admin/v5/buckets/photos/{suffix}")
        );
        assert!(
            request
                .headers
                .to_ascii_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
    }
    server.join().unwrap();
}

#[test]
fn set_reads_the_secret_from_the_environment_and_sends_the_fixture_body() {
    let (endpoint, requests, server) =
        start_admin_sequence_test_server(vec![("200 OK", GET_RESPONSE); 2]);
    let output = run(
        &endpoint,
        &[
            "set",
            "myalias/photos",
            "--provider",
            "minio",
            "--endpoint",
            "https://source.example.com:9000",
            "--region",
            "us-east-1",
            "--source-bucket",
            "legacy-photos",
            "--source-prefix",
            "photos/",
            "--access-key",
            "AKIASOURCE",
            "--dry-run",
            "--json",
        ],
        &[("RC_ODM_SECRET_KEY", "sourceSecretKey123")],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!stdout(&output).contains("sourceSecretKey123"));
    assert!(!stderr(&output).contains("sourceSecretKey123"));
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["credentialsConfigured"],
        true
    );
    let read = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(read.method, "GET");
    assert_eq!(read.target, "/rustfs/admin/v5/buckets/photos/migration");
    let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(request.method, "PATCH");
    assert_eq!(
        request.target,
        format!(
            "{}?updateMask=enabled%2Csource%2Cfilter%2Cpolicy%2Ccredentials&validateOnly=true",
            read.target
        )
    );
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["name"], "buckets/photos/migration");
    assert_eq!(body["etag"], "\"config-revision\"");
    assert_eq!(body["source"]["provider"], "MINIO");
    assert_eq!(body["source"]["bucket"], "legacy-photos");
    assert_eq!(body["credentials"]["accessKey"], "AKIASOURCE");
    assert_eq!(body["credentials"]["secretKey"], "sourceSecretKey123");
    server.join().unwrap();
}

#[test]
fn set_without_a_secret_source_is_a_usage_error_before_any_request() {
    let (endpoint, requests, server) = start_admin_sequence_test_server(vec![]);
    let output = run(
        &endpoint,
        &[
            "set",
            "myalias/photos",
            "--provider",
            "minio",
            "--endpoint",
            "https://source.example.com:9000",
            "--region",
            "us-east-1",
            "--source-bucket",
            "legacy-photos",
            "--access-key",
            "AKIASOURCE",
            "--json",
        ],
        &[],
    );
    assert_eq!(output.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["type"], "on_demand_migration");
    assert_eq!(error["error"]["type"], "usage_error");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("RC_ODM_SECRET_KEY")
    );
    server.join().unwrap();
    assert!(requests.try_recv().is_err());
}

#[test]
fn unsupported_migration_is_reported_without_retrying_an_older_route() {
    check_server_error("501 Not Implemented", 7);
}

#[test]
fn server_errors_preserve_exit_codes_without_fallback() {
    for (status, code) in [
        ("404 Not Found", 5),
        ("409 Conflict", 6),
        ("403 Forbidden", 4),
        ("500 Internal Server Error", 3),
        ("400 Bad Request", 1),
    ] {
        check_server_error(status, code);
    }
}

fn check_server_error(status: &'static str, code: i32) {
    let (endpoint, requests, server) =
        start_admin_sequence_test_server(vec![(status, r#"{"message":"do-not-echo"}"#)]);
    let output = run(&endpoint, &["get", "myalias/photos", "--json"], &[]);
    assert_eq!(output.status.code(), Some(code), "{}", stderr(&output));
    assert!(output.stdout.is_empty());
    assert!(!stderr(&output).contains("do-not-echo"));
    assert_eq!(
        requests.recv().unwrap().target,
        "/rustfs/admin/v5/buckets/photos/migration"
    );
    server.join().unwrap();
    assert!(requests.try_recv().is_err());
}

#[test]
fn remove_and_backfill_control_use_their_routes() {
    let (endpoint, requests) = start_routed_test_server(|request| {
        let reply = match request.target.as_str() {
            "/rustfs/admin/v5/buckets/photos/migration"
            | "/rustfs/admin/v5/buckets/photos/migration:reset" => GET_RESPONSE,
            "/rustfs/admin/v5/buckets/photos/migrationStatus" => STATUS,
            "/rustfs/admin/v5/buckets/photos/backfill"
            | "/rustfs/admin/v5/buckets/photos/backfill:cancel" => BACKFILL_JOB,
            "/rustfs/admin/v5/buckets/photos/backfill:start" => {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let id = body["requestId"].as_str().unwrap();
                return ("200 OK",serde_json::json!({"name":format!("operations/start-bucket-backfill-{id}"),"done":false,"metadata":{"target":"buckets/photos/backfill","runId":"11111111-1111-4111-8111-111111111111"}}).to_string());
            }
            _ => return ("404 Not Found", String::new()),
        };
        ("200 OK", reply.to_owned())
    });
    let removed = run(&endpoint, &["rm", "myalias/photos", "--json"], &[]);
    assert!(removed.status.success(), "{}", stderr(&removed));
    let started = run(
        &endpoint,
        &[
            "backfill",
            "start",
            "myalias/photos",
            "--prefix",
            "photos/",
            "--skip-existing",
            "etag_or_size",
            "--dry-run",
        ],
        &[],
    );
    assert!(started.status.success(), "{}", stderr(&started));
    assert!(stdout(&started).contains("operations/start-bucket-backfill-"));
    let cancelled = run(
        &endpoint,
        &["backfill", "cancel", "myalias/photos", "--json"],
        &[],
    );

    assert!(cancelled.status.success(), "{}", stderr(&cancelled));
    for (read, action) in [
        ("migration", "migration:reset"),
        ("migrationStatus", "backfill:start"),
        ("backfill", "backfill:cancel"),
    ] {
        let get = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(get.method, "GET");
        assert_eq!(
            get.target,
            format!("/rustfs/admin/v5/buckets/photos/{read}")
        );
        let post = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(post.method, "POST");
        assert_eq!(
            post.target,
            format!("/rustfs/admin/v5/buckets/photos/{action}")
        );
        let body: Value = serde_json::from_slice(&post.body).unwrap();
        assert_eq!(body["requestId"].as_str().unwrap().len(), 36);
        match action {
            "migration:reset" => assert_eq!(body["etag"], "\"config-revision\""),
            "backfill:start" => {
                assert_eq!(body["etag"], "\"status-revision\"");
                assert_eq!(body["skipExisting"], false);
                assert_eq!(body["dryRun"], true);
                assert_eq!(body["prefix"], "photos/");
            }
            _ => assert_eq!(body["runId"], "11111111-1111-4111-8111-111111111111"),
        }
    }
    assert!(requests.try_recv().is_err());
}

#[test]
fn backfill_status_watch_streams_until_the_job_finishes() {
    let (endpoint, requests, server) = start_admin_sequence_test_server(vec![
        ("200 OK", BACKFILL_JOB),
        ("200 OK", BACKFILL_JOB_COMPLETED),
    ]);
    let output = run(
        &endpoint,
        &[
            "backfill",
            "status",
            "myalias/photos",
            "--watch",
            "--interval",
            "1",
            "--json",
        ],
        &[],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let lines = stdout(&output)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["job"]["state"], "RUNNING");
    assert_eq!(lines[1]["job"]["state"], "SUCCEEDED");
    for _ in 0..2 {
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.target, "/rustfs/admin/v5/buckets/photos/backfill");
    }
    server.join().unwrap();
}

#[test]
fn malformed_targets_and_missing_aliases_never_reach_the_server() {
    let config = tempfile::tempdir().unwrap();
    let output = Command::new(rc_binary())
        .args(["admin", "bucket", "migration", "get", "myalias", "--json"])
        .env("RC_CONFIG_DIR", config.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["type"], "usage_error");

    let output = Command::new(rc_binary())
        .args([
            "admin",
            "bucket",
            "migration",
            "status",
            "missing-odm-alias/photos",
            "--json",
        ])
        .env("RC_CONFIG_DIR", config.path())
        .env_remove("RC_HOST_missing-odm-alias")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(5));
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["type"], "on_demand_migration");
    assert_eq!(error["error"]["type"], "not_found");
}
