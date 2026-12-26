#![cfg(not(windows))]

mod admin_support;

use std::process::Command;
use std::time::Duration;

use admin_support::{rc_binary, rc_host_alias, start_admin_test_server};

fn run_service_action(action: &str, response_body: &'static str) -> (serde_json::Value, String) {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(response_body);

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "service", action, "myalias"])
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
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON output");

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "POST");
    handle.join().expect("admin test server finished");

    (payload, request.target)
}

#[test]
fn service_stop_dispatches_to_service_action_stop() {
    let (payload, target) = run_service_action(
        "stop",
        r#"{"action":"stop","accepted":true,"effective":true,"message":"graceful shutdown initiated"}"#,
    );

    assert_eq!(target, "/rustfs/admin/v3/service?action=stop");
    assert_eq!(payload["action"], "stop");
    assert_eq!(payload["accepted"], true);
    assert_eq!(payload["effective"], true);
    assert_eq!(payload["message"], "graceful shutdown initiated");
}

#[test]
fn service_restart_dispatches_to_service_action_restart() {
    let (payload, target) = run_service_action(
        "restart",
        r#"{"action":"restart","accepted":true,"effective":true,"message":"graceful shutdown initiated; the supervising process manager is responsible for relaunch"}"#,
    );

    assert_eq!(target, "/rustfs/admin/v3/service?action=restart");
    assert_eq!(payload["action"], "restart");
    assert_eq!(payload["accepted"], true);
}

#[test]
fn service_freeze_reports_advisory_effectiveness() {
    let (payload, target) = run_service_action(
        "freeze",
        r#"{"action":"freeze","accepted":true,"effective":false,"message":"freeze flag recorded, but RustFS does not yet gate request admission on it (advisory only)"}"#,
    );

    assert_eq!(target, "/rustfs/admin/v3/service?action=freeze");
    assert_eq!(payload["accepted"], true);
    assert_eq!(payload["effective"], false);
}

#[test]
fn service_unfreeze_dispatches_to_service_action_unfreeze() {
    let (payload, target) = run_service_action(
        "unfreeze",
        r#"{"action":"unfreeze","accepted":true,"effective":false,"message":"freeze flag cleared (advisory only)"}"#,
    );

    assert_eq!(target, "/rustfs/admin/v3/service?action=unfreeze");
    assert_eq!(payload["action"], "unfreeze");
}

#[test]
fn service_stop_human_output_reports_success() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(
        r#"{"action":"stop","accepted":true,"effective":true,"message":"graceful shutdown initiated"}"#,
    );

    let output = Command::new(rc_binary())
        .args(["admin", "service", "stop", "myalias"])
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
    assert!(
        stdout.contains("graceful shutdown initiated"),
        "stdout: {stdout}"
    );

    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    handle.join().expect("admin test server finished");
}

const NODE: &str = "nodes/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const ETAG: &str = r#""bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb""#;
const ID: &str = "00000000-0000-4000-8000-000000000001";

fn node_action(endpoint: &str, args: &[&str]) -> std::process::Output {
    let dir = tempfile::tempdir().unwrap();
    Command::new(rc_binary())
        .args(["--json", "admin", "service"])
        .args(args)
        .env("RC_CONFIG_DIR", dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
        .output()
        .unwrap()
}

#[test]
fn bound_service_uses_one_signed_v5_node_action_and_preserves_the_receipt() {
    for action in ["stop", "restart"] {
        let (endpoint, receiver, handle) = start_admin_test_server(
            r#"{"accepted":true,"state":"REQUESTED","warnings":["CHECK_NODE"]}"#,
        );
        let output = node_action(
            &format!("{endpoint}/proxy"),
            &[
                action,
                "myalias",
                "--node",
                NODE,
                "--etag",
                ETAG,
                "--reason",
                "planned work",
                "--request-id",
                ID,
            ],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["accepted"], true);
        assert_eq!(reply["state"], "REQUESTED");
        assert_eq!(reply["warnings"][0], "CHECK_NODE");
        assert!(reply.get("effective").is_none());
        let request = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.target,
            format!("/proxy/rustfs/admin/v5/{NODE}:{action}")
        );
        let headers = request.headers.to_ascii_lowercase();
        assert!(headers.contains("authorization: aws4-hmac-sha256"));
        assert!(headers.contains("content-type: application/json"));
        assert!(!headers.contains("unsigned-payload"));
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&request.body).unwrap(),
            serde_json::json!({"etag":ETAG,"reason":"planned work","requestId":ID})
        );
        handle.join().unwrap();
    }
}

#[test]
fn bound_service_rejects_partial_selectors_and_never_downgrades_to_v3() {
    let (endpoint, receiver) =
        admin_support::start_routed_test_server(|_| ("403 Forbidden", String::new()));
    for args in [
        vec!["stop", "myalias", "--node", NODE],
        vec!["stop", "myalias", "--etag", ETAG],
        vec!["stop", "myalias", "--reason", "work"],
        vec!["stop", "myalias", "--request-id", ID],
        vec![
            "freeze", "myalias", "--node", NODE, "--etag", ETAG, "--reason", "work",
        ],
        vec![
            "restart",
            "myalias",
            "--node",
            "nodes/../other",
            "--etag",
            ETAG,
            "--reason",
            "work",
        ],
        vec![
            "restart", "myalias", "--node", NODE, "--etag", "bad", "--reason", "work",
        ],
        vec![
            "stop", "myalias", "--node", NODE, "--etag", ETAG, "--reason", "\n",
        ],
        vec![
            "stop",
            "myalias",
            "--node",
            NODE,
            "--etag",
            ETAG,
            "--reason",
            "work",
            "--request-id",
            "invalid",
        ],
    ] {
        let output = node_action(&endpoint, &args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(receiver.try_recv().is_err());
    }
}

#[test]
fn bound_service_never_retries_errors_or_accepts_unconfirmed_receipts() {
    for (status, reply, exit) in [
        (
            "200 OK",
            r#"{"action":"stop","accepted":true,"effective":true}"#,
            3,
        ),
        ("200 OK", r#"{"accepted":false,"state":"REQUESTED"}"#, 3),
        ("200 OK", r#"{"accepted":true,"state":"UNKNOWN"}"#, 3),
        ("307 Temporary Redirect", "", 1),
        ("403 Forbidden", "", 4),
        ("404 Not Found", "", 7),
        ("409 Conflict", "", 6),
        ("412 Precondition Failed", "", 6),
        ("503 Service Unavailable", "", 1),
    ] {
        let (endpoint, receiver) =
            admin_support::start_routed_test_server(move |_| (status, reply.to_owned()));
        let output = node_action(
            &endpoint,
            &[
                "stop",
                "myalias",
                "--node",
                NODE,
                "--etag",
                ETAG,
                "--reason",
                "maintenance",
            ],
        );
        assert_eq!(output.status.code(), Some(exit), "{status}");
        let request = receiver.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(request.target, format!("/rustfs/admin/v5/{NODE}:stop"));
        assert!(
            serde_json::from_slice::<serde_json::Value>(&request.body)
                .unwrap()
                .get("requestId")
                .is_none()
        );
        assert!(receiver.try_recv().is_err());
    }
}
