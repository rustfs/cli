//! Verify the admin wire contract without exposing license bytes or download links.
mod admin_support;

use admin_support::{rc_binary, rc_host_alias, run_with_stdin, start_admin_sequence_test_server};
use std::process::{Command, Output};
use std::time::Duration;

const ACTIVE: &str = r#"{"deploymentId":"b455c267-ab89-462e-ae94-111111111111","status":"ACTIVE","licenseId":"01900000-0000-7000-8000-000000000001","expiresAt":"2031-01-01T00:00:00Z","keyId":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
const TOKEN: &str = "header.privatepayload.signature";

fn run(endpoint: &str, args: &[&str], input: &str) -> Output {
    let config = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(rc_binary());
    cmd.args(["admin", "license"])
        .args(args)
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_prod", rc_host_alias(endpoint))
        .env("NO_PROXY", "*")
        .env("no_proxy", "*");
    run_with_stdin(cmd, input)
}

fn diagnostics(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn show_and_import_sign_only_the_admin_request() {
    let (endpoint, requests, server) = start_admin_sequence_test_server(vec![
        ("200 OK", ACTIVE),
        ("200 OK", ACTIVE),
        ("200 OK", ACTIVE),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rustfs.license");
    std::fs::write(&file, TOKEN).unwrap();
    let show = run(&endpoint, &["show", "prod", "--json"], "");
    assert!(show.status.success(), "{}", diagnostics(&show));
    let json: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(
        json["data"]["deploymentId"],
        "b455c267-ab89-462e-ae94-111111111111"
    );
    assert_eq!(json["data"]["status"], "ACTIVE");
    for (source, input) in [(file.to_str().unwrap(), ""), ("-", TOKEN)] {
        let import = run(&endpoint, &["import", "prod", source], input);
        assert!(import.status.success(), "{}", diagnostics(&import));
        assert!(diagnostics(&import).contains("2031-01-01"));
        assert!(!diagnostics(&import).contains("privatepayload"));
    }
    for method in ["GET", "PUT", "PUT"] {
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.method, method);
        assert_eq!(request.target, "/rustfs/admin/v3/license");
        assert!(
            request
                .headers
                .to_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
        assert_eq!(
            request.body,
            if method == "GET" {
                &[]
            } else {
                TOKEN.as_bytes()
            }
        );
    }
    server.join().unwrap();
}

#[test]
fn rejected_downloads_and_server_errors_are_redacted() {
    let (endpoint, _requests, server) =
        start_admin_sequence_test_server(vec![("403 Forbidden", TOKEN)]);
    let bad = run(&endpoint, &["import", "prod", "-"], TOKEN);
    assert_eq!(bad.status.code(), Some(4), "{}", diagnostics(&bad));
    assert!(!diagnostics(&bad).contains("privatepayload"));
    server.join().unwrap();
    for source in [
        "http://example.org/?sig=privatepayload",
        "https://user:privatepayload@example.org/",
    ] {
        let result = run("http://127.0.0.1:1", &["import", "prod", source], "");
        assert_eq!(result.status.code(), Some(2), "{}", diagnostics(&result));
        assert!(!diagnostics(&result).contains("privatepayload"));
    }
}

#[test]
fn missing_and_oversized_input_never_reach_the_cluster() {
    let out = run("http://127.0.0.1:1", &["show", "missing"], "");
    assert_eq!(out.status.code(), Some(5));
    for bytes in ["".to_owned(), "x".repeat(65537)] {
        let out = run("http://127.0.0.1:1", &["import", "prod", "-"], &bytes);
        assert_eq!(out.status.code(), Some(2), "{}", diagnostics(&out));
    }
}
