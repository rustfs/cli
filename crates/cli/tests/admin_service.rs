#![cfg(not(windows))]

mod admin_support;

use std::process::Command;
use std::time::Duration;

use admin_support::{rc_binary, rc_host_alias, start_admin_test_server};

fn run_service_action(action: &str, state: &str, json: bool) -> String {
    let dir = tempfile::tempdir().unwrap();
    let cluster =
        serde_json::json!({"name":"cluster","nodes":[{"name":NODE,"etag":ETAG}]}).to_string();
    let mut receipt = serde_json::json!({"accepted":true,"state":state});
    if action == "restart" {
        receipt["warnings"] = serde_json::json!(["RESTART_REQUIRES_PROCESS_MANAGER"]);
    }
    let response = receipt.to_string();
    let (endpoint, receiver) = admin_support::start_routed_test_server(move |r| {
        if r.method == "GET" {
            ("200 OK", cluster.clone())
        } else {
            ("200 OK", response.clone())
        }
    });
    let mut command = Command::new(rc_binary());
    if json {
        command.arg("--json");
    }
    let output = command
        .args(["admin", "service", action, "myalias"])
        .env("RC_CONFIG_DIR", dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = receiver.try_iter().collect::<Vec<_>>();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].target, "/rustfs/admin/v5/cluster");
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(
        requests[1].target,
        format!("/rustfs/admin/v5/{NODE}:{action}")
    );
    let body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(body["etag"], ETAG);
    assert!(body["reason"].as_str().unwrap().contains(action));
    assert!(requests.iter().all(|r| {
        r.headers
            .to_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    }));
    if json {
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
            receipt
        );
    }
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn service_stop_dispatches_to_service_action_stop() {
    run_service_action("stop", "REQUESTED", true);
}
#[test]
fn service_restart_dispatches_to_service_action_restart() {
    run_service_action("restart", "REQUESTED", true);
}
#[test]
fn service_freeze_reports_confirmed_state() {
    run_service_action("freeze", "FROZEN", true);
}
#[test]
fn service_unfreeze_dispatches_to_service_action_unfreeze() {
    run_service_action("unfreeze", "UNFROZEN", true);
}
#[test]
fn service_stop_human_output_reports_success() {
    assert!(run_service_action("stop", "REQUESTED", false).contains("REQUESTED"));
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
    for (action, state, receipt) in [
        (
            "stop",
            "REQUESTED",
            r#"{"accepted":true,"state":"REQUESTED","warnings":["CHECK_NODE"]}"#,
        ),
        (
            "restart",
            "REQUESTED",
            r#"{"accepted":true,"state":"REQUESTED","warnings":["CHECK_NODE"]}"#,
        ),
        (
            "freeze",
            "FROZEN",
            r#"{"accepted":true,"state":"FROZEN","warnings":["CHECK_NODE"]}"#,
        ),
        (
            "unfreeze",
            "UNFROZEN",
            r#"{"accepted":true,"state":"UNFROZEN","warnings":["CHECK_NODE"]}"#,
        ),
    ] {
        let (endpoint, receiver, handle) = start_admin_test_server(receipt);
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
        assert_eq!(reply["state"], state);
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
        vec!["freeze", "myalias", "--node", NODE, "--etag", ETAG],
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
