#![cfg(not(windows))]

mod admin_support;

use std::process::{Command, Output};
use std::time::Duration;

use admin_support::{rc_binary, rc_host_alias, start_admin_sequence_test_server};
use serde_json::{Value, json};

const ROUTE: &str = "/rustfs/admin/v4/buckets/runner-cache/lifecycle/hourly";
const REVISION: &str = "a7131763-3661-4148-8cb4-ed3efb3c9bb0";
const CONFIG: &str =
    r#"{"version":1,"revision":"a7131763-3661-4148-8cb4-ed3efb3c9bb0","rules":[]}"#;
const CONFIG_WITH_RULE: &str = r#"{"version":1,"revision":"a7131763-3661-4148-8cb4-ed3efb3c9bb0","rules":[{"id":"runner","status":"Enabled","hours":6,"filter":{"prefix":"cache/","tags":[{"key":"job","value":"runner"}]}}]}"#;

fn lifecycle(endpoint: &str, args: &[&str]) -> Output {
    Command::new(rc_binary())
        .env("RC_HOST_local", rc_host_alias("http://127.0.0.1:1"))
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .args(["--json", "bucket", "lifecycle", "rule"])
        .args(args)
        .args(["--admin-endpoint", endpoint])
        .output()
        .expect("run lifecycle command")
}

#[test]
fn add_hourly_rule_signs_the_revision_and_preserves_the_prefix() {
    let (endpoint, requests, server) =
        start_admin_sequence_test_server(vec![("200 OK", CONFIG), ("200 OK", CONFIG_WITH_RULE)]);
    let output = lifecycle(
        &endpoint,
        &[
            "add",
            "local/runner-cache",
            "--prefix",
            "cache/",
            "--expiry-hours",
            "6",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let get = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("hourly GET");
    let put = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("hourly PUT");
    assert_eq!((get.method.as_str(), get.target.as_str()), ("GET", ROUTE));
    assert_eq!((put.method.as_str(), put.target.as_str()), ("PUT", ROUTE));
    let header = put.headers.to_ascii_lowercase();
    assert!(header.contains(&format!("if-match: \"{REVISION}\"")));
    assert!(
        header
            .split("signedheaders=")
            .nth(1)
            .expect("SigV4 signed headers")
            .split(',')
            .next()
            .expect("header list")
            .split(';')
            .any(|name| name == "if-match")
    );
    let body: Value = serde_json::from_slice(&put.body).expect("hourly request JSON");
    assert_eq!(body["version"], 1);
    assert_eq!(body["rules"][0]["hours"], 6);
    assert_eq!(body["rules"][0]["filter"], json!({"prefix":"cache/"}));
    server.join().expect("mock requests completed");
}

#[test]
fn stale_hourly_remove_reports_conflict() {
    let (endpoint, requests, server) = start_admin_sequence_test_server(vec![
        ("200 OK", CONFIG_WITH_RULE),
        ("412 Precondition Failed", "{}"),
    ]);
    let output = lifecycle(
        &endpoint,
        &["remove", "local/runner-cache", "--scope", "hourly", "--all"],
    );
    assert_eq!(output.status.code(), Some(6));
    assert_eq!(
        requests
            .recv_timeout(Duration::from_secs(5))
            .expect("GET")
            .method,
        "GET"
    );
    let put = requests.recv_timeout(Duration::from_secs(5)).expect("PUT");
    assert_eq!(
        serde_json::from_slice::<Value>(&put.body).expect("request JSON")["rules"],
        json!([])
    );
    server.join().expect("mock requests completed");
}

#[test]
fn invalid_hourly_revision_stops_a_rule_change_before_put() {
    let response = r#"{"version":1,"revision":"invalid/revision","rules":[]}"#;
    let (endpoint, requests, server) = start_admin_sequence_test_server(vec![("200 OK", response)]);
    let output = lifecycle(
        &endpoint,
        &["add", "local/runner-cache", "--expiry-hours", "6"],
    );

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Invalid hourly lifecycle revision"));
    assert_eq!(
        requests
            .recv_timeout(Duration::from_secs(5))
            .expect("hourly GET")
            .method,
        "GET"
    );
    server.join().expect("mock request completed");
    assert!(
        requests.try_recv().is_err(),
        "invalid revision must not be written"
    );
}

#[test]
fn hourly_list_distinguishes_old_server_permission_and_missing_bucket() {
    for (status, body, exit_code) in [
        ("426 Upgrade Required", "", 7),
        ("403 Forbidden", r#"{"code":"AccessDenied"}"#, 4),
        ("404 Not Found", r#"{"code":"NoSuchBucket"}"#, 5),
    ] {
        let (endpoint, requests, server) = start_admin_sequence_test_server(vec![(status, body)]);
        let output = lifecycle(
            &endpoint,
            &["list", "local/runner-cache", "--scope", "hourly"],
        );
        assert_eq!(
            output.status.code(),
            Some(exit_code),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            requests
                .recv_timeout(Duration::from_secs(5))
                .expect("GET")
                .target,
            ROUTE
        );
        server.join().expect("mock request completed");
    }
}

#[test]
fn hourly_export_does_not_parse_as_a_standard_lifecycle_document() {
    let (endpoint, requests, server) =
        start_admin_sequence_test_server(vec![("200 OK", CONFIG_WITH_RULE)]);
    let output = lifecycle(
        &endpoint,
        &["export", "local/runner-cache", "--scope", "hourly"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let export: Value = serde_json::from_slice(&output.stdout).expect("valid export");
    assert_eq!(export["hourlyRules"][0]["hours"], 6);
    assert_eq!(
        export["hourlyRules"][0]["filter"]["tags"],
        json!([{"key":"job","value":"runner"}])
    );
    assert!(serde_json::from_slice::<rc_core::LifecycleConfiguration>(&output.stdout).is_err());
    assert_eq!(
        requests
            .recv_timeout(Duration::from_secs(5))
            .expect("GET")
            .method,
        "GET"
    );
    server.join().expect("mock request completed");
}

#[test]
fn invalid_hourly_durations_and_mixed_units_fail_before_network_access() {
    for flags in [
        &["--expiry-hours", "0"][..],
        &["--expiry-hours", "2147483648"],
        &["--expiry-hours", "6", "--expiry-days", "1"],
    ] {
        let mut args = vec!["add", "local/runner-cache"];
        args.extend_from_slice(flags);
        let output = lifecycle("http://127.0.0.1:1", &args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
