//! Verify the admin wire contract without exposing license bytes or download links.
mod admin_support;

use admin_support::{rc_binary, rc_host_alias, run_with_stdin, start_admin_sequence_test_server};
use jsonschema::Validator;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

const ACTIVE: &str = r#"{"name":"serverLicense","deploymentId":"b455c267-ab89-462e-ae94-111111111111","status":"ACTIVE","licenseId":"01900000-0000-7000-8000-000000000001","planCode":"SUPPORT-PLUS","startsAt":"2030-12-01T00:00:00Z","expiresAt":"2031-01-01T00:00:00Z","keyId":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
const TOKEN: &str = "header.privatepayload.signature";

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
        "invalid v3 output:\n{}\nvalue:\n{}",
        errors.join("\n"),
        serde_json::to_string_pretty(value).unwrap()
    );
}

fn run(endpoint: &str, args: &[&str], input: &str) -> Output {
    let config = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(rc_binary());
    cmd.args(["admin", "license"])
        .args(args)
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_prod", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_prod", format!("{endpoint}/management"))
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
fn a_read_never_authorizes_import_and_an_import_never_authorizes_read() {
    let read_only =
        r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetServerLicense"]}"#;
    let write_only =
        r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["ImportServerLicense"]}"#;
    let invalid = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":"privatepayload"}"#;
    let (endpoint, requests, server) = start_admin_sequence_test_server(vec![
        ("200 OK", read_only),
        ("200 OK", write_only),
        ("200 OK", invalid),
    ]);
    for (args, input, code) in [
        (&["import", "prod", "-", "--json"][..], TOKEN, 7),
        (&["show", "prod", "--json"][..], "", 7),
        (&["import", "prod", "-", "--json"][..], TOKEN, 1),
    ] {
        let out = run(&endpoint, args, input);
        assert_eq!(out.status.code(), Some(code), "{}", diagnostics(&out));
        assert!(!diagnostics(&out).contains("privatepayload"));
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.target,
            "/management/rustfs/admin/v5/apiCapabilities"
        );
        assert!(request.body.is_empty());
    }
    server.join().unwrap();
}

fn license_server(
    responses: Vec<(&'static str, &'static str)>,
) -> (
    String,
    std::sync::mpsc::Receiver<admin_support::CapturedAdminRequest>,
    std::thread::JoinHandle<()>,
) {
    let methods = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetServerLicense","ImportServerLicense"]}"#;
    start_admin_sequence_test_server(
        responses
            .into_iter()
            .flat_map(|reply| [("200 OK", methods), reply])
            .collect(),
    )
}

#[test]
fn show_and_import_sign_only_the_admin_request() {
    let (endpoint, requests, server) = license_server(vec![
        ("200 OK", ACTIVE),
        ("200 OK", ACTIVE),
        ("200 OK", ACTIVE),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rustfs.license");
    std::fs::write(&file, TOKEN).unwrap();
    let show = run(&endpoint, &["show", "prod", "--json"], "");
    assert!(show.status.success(), "{}", diagnostics(&show));
    let json: Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_valid_v3(&json);
    assert_eq!(json["schema_version"], 3);
    assert_eq!(json["type"], "server_license");
    assert_eq!(json["status"], "success");
    assert_eq!(
        json["data"]["deploymentId"],
        "b455c267-ab89-462e-ae94-111111111111"
    );
    assert_eq!(json["data"]["status"], "ACTIVE");
    assert_eq!(json["data"]["planCode"], "SUPPORT-PLUS");
    assert_eq!(json["data"]["startsAt"], "2030-12-01T00:00:00Z");
    assert_eq!(json["data"]["expiresAt"], "2031-01-01T00:00:00Z");
    for (source, input) in [(file.to_str().unwrap(), ""), ("-", TOKEN)] {
        let import = run(&endpoint, &["import", "prod", source], input);
        assert!(import.status.success(), "{}", diagnostics(&import));
        assert!(diagnostics(&import).contains("Support plan: SUPPORT-PLUS"));
        assert!(diagnostics(&import).contains("Starts: 2030-12-01T00:00:00Z"));
        assert!(diagnostics(&import).contains("2031-01-01"));
        assert!(!diagnostics(&import).contains("privatepayload"));
    }
    for method in ["GET", "POST", "POST"] {
        let discovery = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(discovery.method, "GET");
        assert_eq!(
            discovery.target,
            "/management/rustfs/admin/v5/apiCapabilities"
        );
        assert!(discovery.body.is_empty());
        assert!(
            discovery
                .headers
                .to_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
        let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.method, method);
        let action = if method == "GET" { "" } else { ":import" };
        assert_eq!(
            request.target,
            format!("/management/rustfs/admin/v5/serverLicense{action}")
        );
        assert!(
            request
                .headers
                .to_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
        if method == "GET" {
            assert!(request.body.is_empty());
        } else {
            assert!(
                request
                    .headers
                    .to_ascii_lowercase()
                    .contains("content-type: application/json")
            );
            let value: Value = serde_json::from_slice(&request.body).unwrap();
            assert_eq!(value, serde_json::json!({"license": TOKEN}));
        }
    }
    server.join().unwrap();
}

#[test]
fn older_v5_reports_do_not_invent_service_details() {
    let legacy = r#"{"name":"serverLicense","deploymentId":"dep","status":"ACTIVE","licenseId":"legacy","expiresAt":"2031-01-01T00:00:00Z"}"#;
    let (endpoint, _requests, server) =
        license_server(vec![("200 OK", legacy), ("200 OK", legacy)]);
    let human = run(&endpoint, &["show", "prod"], "");
    assert!(human.status.success(), "{}", diagnostics(&human));
    let display = diagnostics(&human);
    assert!(display.contains("License ID: legacy"));
    assert!(!display.contains("Support plan:"));
    assert!(!display.contains("Starts:"));
    let output = run(&endpoint, &["show", "prod", "--json"], "");
    assert!(output.status.success(), "{}", diagnostics(&output));
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_valid_v3(&json);
    assert!(json["data"]["planCode"].is_null());
    assert!(json["data"]["startsAt"].is_null());
    server.join().unwrap();
}

#[test]
fn rejects_a_different_v5_resource_without_disclosing_the_response() {
    let wrong = r#"{"name":"privatepayload","deploymentId":"other","status":"MISSING"}"#;
    let (endpoint, requests, server) = license_server(vec![("200 OK", wrong)]);
    let out = run(&endpoint, &["show", "prod", "--json"], "");
    assert!(!out.status.success());
    assert!(!diagnostics(&out).contains("privatepayload"));
    let _discovery = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    let request = requests.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(request.method, "GET");
    assert_eq!(request.target, "/management/rustfs/admin/v5/serverLicense");
    server.join().unwrap();
}

#[test]
fn rejected_downloads_and_server_errors_are_redacted() {
    let (endpoint, _requests, server) = license_server(vec![("403 Forbidden", TOKEN)]);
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

#[test]
fn human_output_sanitizes_control_and_escape_sequences() {
    let payload = r#"{"name":"serverLicense","deploymentId":"dep-\u001b[31mred\r\nfake","status":"ACTIVE","licenseId":"lic-\u0007bell\u202ebidi","planCode":"plan-\u001b[2Jbad","startsAt":"2030-12-01\r\nline","expiresAt":"2031-01-01\u001b]2;title\u0007","keyId":"key-\t\u001b[2Jclear"}"#;
    let (endpoint, _requests, server) = license_server(vec![("200 OK", payload)]);
    let out = run(&endpoint, &["show", "prod"], "");
    assert!(out.status.success(), "{}", diagnostics(&out));
    let stdout = String::from_utf8(out.stdout).expect("stdout must be UTF-8");
    assert!(
        !stdout.contains('\x1b')
            && !stdout.contains('\x07')
            && !stdout.contains('\r')
            && !stdout.contains('\u{202e}'),
        "raw terminal control sequences leaked into stdout: {stdout:?}"
    );
    assert!(stdout.contains(r"Deployment ID: dep-\u{1b}[31mred\r\nfake"));
    assert!(stdout.contains(r"License ID: lic-\u{7}bell\u{202e}bidi"));
    assert!(stdout.contains(r"Support plan: plan-\u{1b}[2Jbad"));
    assert!(stdout.contains(r"Starts: 2030-12-01\r\nline"));
    assert!(stdout.contains(r"Expires: 2031-01-01\u{1b}]2;title\u{7}"));
    assert!(stdout.contains(r"Trusted key ID: key-\t\u{1b}[2Jclear"));
    server.join().unwrap();
}

#[test]
fn json_error_paths_emit_valid_v3_envelopes_without_bogus_force_hint() {
    let missing_show = run("http://127.0.0.1:1", &["show", "missing", "--json"], "");
    assert_eq!(
        missing_show.status.code(),
        Some(5),
        "{}",
        diagnostics(&missing_show)
    );
    assert!(missing_show.stdout.is_empty());
    let json: Value = serde_json::from_slice(&missing_show.stderr).unwrap();
    assert_valid_v3(&json);
    assert_eq!(json["schema_version"], 3);
    assert_eq!(json["type"], "server_license");
    assert_eq!(json["status"], "error");
    assert_eq!(json["error"]["type"], "not_found");

    let missing_import = run(
        "http://127.0.0.1:1",
        &["import", "missing", "-", "--json"],
        TOKEN,
    );
    assert_eq!(
        missing_import.status.code(),
        Some(5),
        "{}",
        diagnostics(&missing_import)
    );
    assert!(missing_import.stdout.is_empty());
    let json: Value = serde_json::from_slice(&missing_import.stderr).unwrap();
    assert_valid_v3(&json);
    assert_eq!(json["type"], "server_license");
    assert_eq!(json["error"]["type"], "not_found");
    assert!(!diagnostics(&missing_import).contains("privatepayload"));

    let empty_import = run("http://127.0.0.1:1", &["import", "prod", "-", "--json"], "");
    assert_eq!(
        empty_import.status.code(),
        Some(2),
        "{}",
        diagnostics(&empty_import)
    );
    assert!(empty_import.stdout.is_empty());
    let json: Value = serde_json::from_slice(&empty_import.stderr).unwrap();
    assert_valid_v3(&json);
    assert_eq!(json["type"], "server_license");
    assert_eq!(json["error"]["type"], "usage_error");

    let (endpoint, _requests, server) = license_server(vec![
        ("404 Not Found", ""),
        ("405 Method Not Allowed", ""),
        ("501 Not Implemented", ""),
        ("403 Forbidden", TOKEN),
        ("409 Conflict", ""),
        ("503 Service Unavailable", ""),
        ("503 Service Unavailable", ""),
    ]);

    for (args, input) in [
        (&["show", "prod", "--json"][..], ""),
        (&["import", "prod", "-", "--json"][..], TOKEN),
        (&["show", "prod", "--json"][..], ""),
    ] {
        let out = run(&endpoint, args, input);
        assert_eq!(out.status.code(), Some(7), "{}", diagnostics(&out));
        assert!(out.stdout.is_empty());
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            !stderr.contains("--force"),
            "unexpected --force hint in unsupported error: {stderr}"
        );
        let json: Value = serde_json::from_str(&stderr).unwrap();
        assert_valid_v3(&json);
        assert_eq!(json["schema_version"], 3);
        assert_eq!(json["type"], "server_license");
        assert_eq!(json["status"], "error");
        assert_eq!(json["error"]["type"], "unsupported_feature");
        assert_eq!(json["error"]["retryable"], false);
        assert_eq!(json["error"]["capability"], "admin.server-license");
    }

    for (expected_code, expected_type, expected_retryable) in [
        (4, "auth_error", false),
        (6, "conflict", false),
        (3, "network_error", false),
    ] {
        let out = run(&endpoint, &["import", "prod", "-", "--json"], TOKEN);
        assert_eq!(
            out.status.code(),
            Some(expected_code),
            "{}",
            diagnostics(&out)
        );
        assert!(out.stdout.is_empty());
        let diag = diagnostics(&out);
        assert!(!diag.contains("privatepayload"));
        let json: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_valid_v3(&json);
        assert_eq!(json["schema_version"], 3);
        assert_eq!(json["type"], "server_license");
        assert_eq!(json["status"], "error");
        assert_eq!(json["error"]["type"], expected_type);
        assert_eq!(json["error"]["retryable"], expected_retryable);
        if expected_type == "network_error" {
            assert!(diag.contains("outcome is unknown"));
        }
    }

    // An interrupted V5 read can be retried. A write must first be checked with show.
    let show = run(&endpoint, &["show", "prod", "--json"], "");
    assert_eq!(show.status.code(), Some(3));
    let json: Value = serde_json::from_slice(&show.stderr).unwrap();
    assert_valid_v3(&json);
    assert_eq!(json["error"]["type"], "network_error");
    assert_eq!(json["error"]["retryable"], true);
    server.join().unwrap();
}

#[test]
fn method_not_allowed_returns_unsupported_feature_in_human_mode() {
    let (endpoint, _requests, server) = license_server(vec![("405 Method Not Allowed", "")]);
    let out = run(&endpoint, &["show", "prod"], "");
    assert_eq!(out.status.code(), Some(7), "{}", diagnostics(&out));
    assert!(out.stdout.is_empty());
    assert!(!diagnostics(&out).contains("--force"));
    server.join().unwrap();
}

#[test]
fn malformed_ok_json_response_is_redacted() {
    let bad_variant = r#"{"deploymentId":"dep-1","status":"LEAKED_SECRET_VARIANT"}"#;
    let bad_body = "not-json-LEAKED_SECRET_BODY";
    let (endpoint, _requests, server) =
        license_server(vec![("200 OK", bad_variant), ("200 OK", bad_body)]);

    let show = run(&endpoint, &["show", "prod", "--json"], "");
    assert_eq!(show.status.code(), Some(1), "{}", diagnostics(&show));
    assert!(show.stdout.is_empty());
    let show_diag = diagnostics(&show);
    assert!(show_diag.contains("Server returned an invalid license response"));
    assert!(!show_diag.contains("LEAKED_SECRET_VARIANT"));
    let show_json: Value = serde_json::from_slice(&show.stderr).unwrap();
    assert_valid_v3(&show_json);
    assert_eq!(show_json["schema_version"], 3);
    assert_eq!(show_json["type"], "server_license");
    assert_eq!(show_json["status"], "error");
    assert_eq!(show_json["error"]["type"], "general_error");

    let import = run(&endpoint, &["import", "prod", "-"], TOKEN);
    assert_eq!(import.status.code(), Some(1), "{}", diagnostics(&import));
    assert!(import.stdout.is_empty());
    let import_diag = diagnostics(&import);
    assert!(import_diag.contains("Server returned an invalid license response"));
    assert!(!import_diag.contains("LEAKED_SECRET_BODY"));
    assert!(!import_diag.contains("privatepayload"));

    server.join().unwrap();
}

#[test]
fn bad_request_import_returns_usage_error_with_guidance_and_redacts_body() {
    let (endpoint, _requests, server) = license_server(vec![(
        "400 Bad Request",
        r#"{"error":{"message":"LEAKED_400_SECRET_TOKEN"}}"#,
    )]);

    let out = run(&endpoint, &["import", "prod", "-", "--json"], TOKEN);
    assert_eq!(out.status.code(), Some(2), "{}", diagnostics(&out));
    assert!(out.stdout.is_empty());
    let diag = diagnostics(&out);
    assert!(!diag.contains("LEAKED_400_SECRET_TOKEN"));
    assert!(!diag.contains("privatepayload"));

    let json: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_valid_v3(&json);
    assert_eq!(json["schema_version"], 3);
    assert_eq!(json["type"], "server_license");
    assert_eq!(json["status"], "error");
    assert_eq!(json["error"]["type"], "usage_error");
    assert_eq!(json["error"]["retryable"], false);
    assert!(
        json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Check the license signature, deployment ID and validity period"),
        "unexpected error message: {}",
        json["error"]["message"]
    );

    server.join().unwrap();
}

#[test]
fn truncated_ok_response_marks_import_non_retryable_and_show_retryable() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let methods = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetServerLicense","ImportServerLicense"]}"#;
        let discovery = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{methods}",
            methods.len()
        );
        let truncated = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 500\r\nconnection: close\r\n\r\n{\"name\":\"serverLicense\"";

        for raw_reply in [discovery.as_str(), truncated, discovery.as_str(), truncated] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut req = Vec::new();
            let mut buf = [0_u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                req.extend_from_slice(&buf[..n]);
                if let Some(pos) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let headers = std::str::from_utf8(&req[..header_end]).unwrap();
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            while req.len() - header_end < content_length {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                req.extend_from_slice(&buf[..n]);
            }
            stream.write_all(raw_reply.as_bytes()).unwrap();
            stream.flush().unwrap();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });

    let import = run(&endpoint, &["import", "prod", "-", "--json"], TOKEN);
    assert_eq!(import.status.code(), Some(3), "{}", diagnostics(&import));
    assert!(import.stdout.is_empty());
    let import_diag = diagnostics(&import);
    assert!(!import_diag.contains("privatepayload"));
    assert!(!import_diag.contains("Failed to read response"));
    let import_json: Value = serde_json::from_slice(&import.stderr).unwrap();
    assert_valid_v3(&import_json);
    assert_eq!(import_json["schema_version"], 3);
    assert_eq!(import_json["type"], "server_license");
    assert_eq!(import_json["status"], "error");
    assert_eq!(import_json["error"]["type"], "network_error");
    assert_eq!(import_json["error"]["retryable"], false);
    assert!(
        import_json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("outcome is unknown"),
        "unexpected import message: {}",
        import_json["error"]["message"]
    );

    let show = run(&endpoint, &["show", "prod", "--json"], "");
    assert_eq!(show.status.code(), Some(3), "{}", diagnostics(&show));
    assert!(show.stdout.is_empty());
    let show_diag = diagnostics(&show);
    assert!(!show_diag.contains("Failed to read response"));
    let show_json: Value = serde_json::from_slice(&show.stderr).unwrap();
    assert_valid_v3(&show_json);
    assert_eq!(show_json["schema_version"], 3);
    assert_eq!(show_json["type"], "server_license");
    assert_eq!(show_json["status"], "error");
    assert_eq!(show_json["error"]["type"], "network_error");
    assert_eq!(show_json["error"]["retryable"], true);

    server.join().unwrap();
}

#[test]
fn json_escaped_input_exceeding_wire_limit_never_reaches_cluster() {
    use std::io::ErrorKind;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());

    // 40,000 quotes fit within the 64 KiB raw limit but expand past 65 KiB in JSON.
    let payload = "\"".repeat(40_000);
    let out = run(&endpoint, &["import", "prod", "-", "--json"], &payload);
    assert_eq!(out.status.code(), Some(2), "{}", diagnostics(&out));
    assert!(out.stdout.is_empty());
    let json: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_valid_v3(&json);
    assert_eq!(json["schema_version"], 3);
    assert_eq!(json["type"], "server_license");
    assert_eq!(json["status"], "error");
    assert_eq!(json["error"]["type"], "usage_error");
    assert_eq!(json["error"]["retryable"], false);

    match listener.accept() {
        Err(err) if err.kind() == ErrorKind::WouldBlock => {}
        other => panic!("expected zero requests to cluster, got {other:?}"),
    }
}
