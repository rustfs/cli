#![cfg(not(windows))]

mod admin_support;

use std::process::Command;
use std::time::Duration;

use admin_support::{
    rc_binary, rc_host_alias, start_admin_response_test_server, start_admin_sequence_test_server,
};
use serde_json::Value;

const MANUAL_TRANSITION_RESPONSE: &str = r#"{
  "status":"completed",
  "mode":"enqueue_only",
  "job_id":"11111111-1111-4111-8111-111111111111",
  "status_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111",
  "cancel_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111:cancel",
  "cancel_requested":false,
  "bucket":"photos",
  "prefix":"logs/",
  "tier":"COLDTIER",
  "dry_run":true,
  "created_at_unix_nanos":100,
  "updated_at_unix_nanos":300,
  "completed_at_unix_nanos":300,
  "report":{
    "bucket":"photos",
    "prefix":"logs/",
    "tier":"COLDTIER",
    "dry_run":true,
    "lifecycle_config_found":true,
    "scanned":3,
    "eligible":2,
    "enqueued":0,
    "dry_run_eligible":2,
    "skipped_not_transition":1,
    "skipped_tier":0,
    "skipped_delete_marker":0,
    "skipped_directory":0,
    "skipped_replication":0,
    "skipped_already_transitioned":1,
    "skipped_already_in_flight":0,
    "skipped_queue_full":0,
    "skipped_queue_closed":0,
    "skipped_queue_timeout":0,
    "truncated_by_limit":false,
    "truncated_by_duration":true
  },
  "queue_snapshot":{
    "queue_capacity":1000,
    "queued":0,
    "active":0,
    "workers":4,
    "queue_full":0,
    "queue_send_timeout":0,
    "compensation_pending":0,
    "compensation_running":0
  },
  "failure_reason":null
}"#;

const MANUAL_TRANSITION_CONTROL_RESPONSE: &str = r#"{
  "status":"completed",
  "mode":"enqueue_only\nspoofed",
  "job_id":"11111111-1111-4111-8111-111111111111",
  "status_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111",
  "cancel_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111:cancel",
  "cancel_requested":false,
  "bucket":"photos",
  "prefix":"",
  "tier":null,
  "dry_run":true,
  "created_at_unix_nanos":100,
  "updated_at_unix_nanos":300,
  "completed_at_unix_nanos":300,
  "report":{
    "bucket":"photos",
    "prefix":"logs/\nnext",
    "tier":"COLD\tTIER",
    "dry_run":true,
    "lifecycle_config_found":true,
    "scanned":1,
    "eligible":1,
    "enqueued":0,
    "dry_run_eligible":1,
    "skipped_not_transition":0,
    "skipped_tier":0,
    "skipped_delete_marker":0,
    "skipped_directory":0,
    "skipped_replication":0,
    "skipped_already_transitioned":0,
    "skipped_already_in_flight":0,
    "skipped_queue_full":0,
    "skipped_queue_closed":0,
    "skipped_queue_timeout":0,
    "truncated_by_limit":false,
    "truncated_by_duration":false
  },
  "queue_snapshot":{
    "queue_capacity":1000,
    "queued":0,
    "active":0,
    "workers":4,
    "queue_full":0,
    "queue_send_timeout":0,
    "compensation_pending":0,
    "compensation_running":0
  },
  "failure_reason":null
}"#;

const MANUAL_TRANSITION_LEGACY_RESPONSE: &str = r#"{
  "status":"completed",
  "mode":"enqueue_only",
  "job_id":"11111111-1111-4111-8111-111111111111",
  "status_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111",
  "cancel_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111:cancel",
  "cancel_requested":false,
  "bucket":"photos",
  "prefix":"",
  "tier":null,
  "dry_run":true,
  "created_at_unix_nanos":100,
  "updated_at_unix_nanos":300,
  "completed_at_unix_nanos":300,
  "report":{
    "bucket":"photos",
    "prefix":"logs/",
    "tier":"COLDTIER",
    "dry_run":true,
    "lifecycle_config_found":true,
    "scanned":1,
    "eligible":1,
    "enqueued":0,
    "dry_run_eligible":1,
    "skipped_not_transition":0,
    "skipped_tier":0,
    "skipped_delete_marker":0,
    "skipped_directory":0,
    "skipped_replication":0,
    "skipped_already_in_flight":0,
    "skipped_queue_full":0,
    "skipped_queue_closed":0,
    "skipped_queue_timeout":0,
    "truncated_by_limit":false
  },
  "queue_snapshot":{
    "queue_capacity":1000,
    "queued":0,
    "active":0,
    "workers":4,
    "queue_full":0,
    "queue_send_timeout":0,
    "compensation_pending":0,
    "compensation_running":0
  },
  "failure_reason":null
}"#;

const JOB: &str =
    r#"{"name":"transitionJobs/11111111-1111-4111-8111-111111111111","etag":"\"job-revision\""}"#;
const JOB_PATH: &str = "/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111";

fn assert_detail(request: admin_support::CapturedAdminRequest) {
    assert_eq!(request.method, "GET");
    assert_eq!(request.target, format!("{JOB_PATH}?view=DETAIL"));
    assert!(request.body.is_empty());
}

fn assert_start(request: admin_support::CapturedAdminRequest, dry_run: bool) {
    assert_eq!(request.method, "POST");
    let id = request
        .target
        .strip_prefix("/rustfs/admin/v5/transitionJobs?requestId=")
        .unwrap();
    assert_eq!(id.len(), 36);
    let mut body = serde_json::json!({"bucket":"photos","prefix":"logs/","tier":"COLDTIER","mode":"ASYNC","dryRun":dry_run,"maxObjects":if dry_run{25}else{10000}});
    if dry_run {
        body["maxDurationSeconds"] = serde_json::json!(30)
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&request.body).unwrap(),
        body
    );
}

fn assert_cancel(receiver: &std::sync::mpsc::Receiver<admin_support::CapturedAdminRequest>) {
    let get = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(get.method, "GET");
    assert_eq!(get.target, JOB_PATH);
    let cancel = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(cancel.method, "POST");
    assert_eq!(cancel.target, format!("{JOB_PATH}:cancel"));
    let body: Value = serde_json::from_slice(&cancel.body).unwrap();
    assert_eq!(body["etag"], "\"job-revision\"");
    assert_eq!(body["requestId"].as_str().unwrap().len(), 36);
    assert_detail(receiver.recv_timeout(Duration::from_secs(5)).unwrap());
}

const MANUAL_TRANSITION_JOB_RUNNING_RESPONSE: &str = r#"{
  "status":"running",
  "mode":"durable_job",
  "job_id":"11111111-1111-4111-8111-111111111111",
  "status_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111",
  "cancel_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111:cancel",
  "cancel_requested":false,
  "bucket":"photos",
  "prefix":"logs/",
  "tier":"COLDTIER",
  "dry_run":false,
  "created_at_unix_nanos":100,
  "updated_at_unix_nanos":200,
  "completed_at_unix_nanos":null,
  "report":{
    "bucket":"photos",
    "prefix":"logs/",
    "tier":"COLDTIER",
    "dry_run":false,
    "lifecycle_config_found":true,
    "scanned":3,
    "eligible":2,
    "enqueued":2,
    "dry_run_eligible":0,
    "skipped_not_transition":1,
    "skipped_tier":0,
    "skipped_delete_marker":0,
    "skipped_directory":0,
    "skipped_replication":0,
    "skipped_already_transitioned":0,
    "skipped_already_in_flight":0,
    "skipped_queue_full":0,
    "skipped_queue_closed":0,
    "skipped_queue_timeout":0,
    "transition_completed":1,
    "transition_failed":0,
    "truncated_by_limit":false,
    "truncated_by_duration":false
  },
  "queue_snapshot":{
    "queue_capacity":1000,
    "queued":1,
    "active":1,
    "workers":4,
    "queue_full":0,
    "queue_send_timeout":0,
    "compensation_pending":0,
    "compensation_running":0
  },
  "failure_reason":null
}"#;

const MANUAL_TRANSITION_JOB_COMPLETED_RESPONSE: &str = r#"{
  "status":"completed",
  "mode":"durable_job",
  "job_id":"11111111-1111-4111-8111-111111111111",
  "status_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111",
  "cancel_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111:cancel",
  "cancel_requested":false,
  "bucket":"photos",
  "prefix":"logs/",
  "tier":"COLDTIER",
  "dry_run":false,
  "created_at_unix_nanos":100,
  "updated_at_unix_nanos":300,
  "completed_at_unix_nanos":300,
  "report":{
    "bucket":"photos",
    "prefix":"logs/",
    "tier":"COLDTIER",
    "dry_run":false,
    "lifecycle_config_found":true,
    "scanned":3,
    "eligible":2,
    "enqueued":2,
    "dry_run_eligible":0,
    "skipped_not_transition":1,
    "skipped_tier":0,
    "skipped_delete_marker":0,
    "skipped_directory":0,
    "skipped_replication":0,
    "skipped_already_transitioned":1,
    "skipped_already_in_flight":0,
    "skipped_queue_full":0,
    "skipped_queue_closed":0,
    "skipped_queue_timeout":0,
    "transition_completed":2,
    "transition_failed":0,
    "truncated_by_limit":false,
    "truncated_by_duration":false,
    "cancelled":false
  },
  "queue_snapshot":{
    "queue_capacity":1000,
    "queued":0,
    "active":0,
    "workers":4,
    "queue_full":0,
    "queue_send_timeout":0,
    "compensation_pending":0,
    "compensation_running":0
  },
  "failure_reason":null
}"#;

const MANUAL_TRANSITION_JOB_CANCELLED_RESPONSE: &str = r#"{
  "status":"cancelled",
  "mode":"durable_job",
  "job_id":"11111111-1111-4111-8111-111111111111",
  "status_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111",
  "cancel_endpoint":"/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111:cancel",
  "cancel_requested":true,
  "bucket":"photos",
  "prefix":"logs/\nspoof",
  "tier":"COLD\tTIER",
  "dry_run":false,
  "created_at_unix_nanos":100,
  "updated_at_unix_nanos":400,
  "completed_at_unix_nanos":400,
  "report":{
    "bucket":"photos",
    "prefix":"logs/\nspoof",
    "tier":"COLD\tTIER",
    "dry_run":false,
    "lifecycle_config_found":true,
    "scanned":1,
    "eligible":1,
    "enqueued":0,
    "dry_run_eligible":0,
    "skipped_not_transition":0,
    "skipped_tier":0,
    "skipped_delete_marker":0,
    "skipped_directory":0,
    "skipped_replication":0,
    "skipped_already_transitioned":0,
    "skipped_already_in_flight":0,
    "skipped_queue_full":0,
    "skipped_queue_closed":0,
    "skipped_queue_timeout":0,
    "transition_completed":0,
    "transition_failed":0,
    "truncated_by_limit":false,
    "truncated_by_duration":false,
    "cancelled":true
  },
  "queue_snapshot":{
    "queue_capacity":1000,
    "queued":0,
    "active":0,
    "workers":4,
    "queue_full":0,
    "queue_send_timeout":0,
    "compensation_pending":0,
    "compensation_running":0
  },
  "failure_reason":"operator requested cancellation\nnext"
}"#;

#[test]
fn ilm_transition_run_json_calls_manual_transition_endpoint() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("202 Accepted", JOB),
        ("200 OK", MANUAL_TRANSITION_RESPONSE),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "ilm",
            "transition",
            "run",
            "myalias",
            "photos",
            "--prefix",
            "logs/",
            "--tier",
            "COLDTIER",
            "--dry-run",
            "--max-objects",
            "25",
            "--max-duration-seconds",
            "30",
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
    assert_eq!(value["schema_version"], 3);
    assert_eq!(value["type"], "manual_transition_run");
    assert_eq!(value["data"]["state"], "completed");
    assert_eq!(value["data"]["report"]["dry_run_eligible"], 2);
    assert_eq!(value["data"]["report"]["skipped_already_transitioned"], 1);

    assert_start(receiver.recv().unwrap(), true);
    assert_detail(receiver.recv().unwrap());
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_run_human_output_exposes_counts_without_keys() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let mut response: Value = serde_json::from_str(MANUAL_TRANSITION_RESPONSE).unwrap();
    response["tier"] = Value::Null;
    response["mode"] = serde_json::json!("enqueue_only\u{1b}[31m");
    response["report"]["prefix"] = serde_json::json!("logs/\u{1b}[31m");
    let (endpoint, _receiver, handle) =
        admin_support::start_admin_binary_sequence_test_server(vec![
            ("202 Accepted", "application/json", JOB.as_bytes().to_vec()),
            (
                "200 OK",
                "application/json",
                response.to_string().into_bytes(),
            ),
        ]);
    let output = Command::new(rc_binary())
        .args([
            "admin",
            "ilm",
            "transition",
            "run",
            "myalias",
            "photos",
            "--prefix",
            "logs/",
            "--dry-run",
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
    assert!(stdout.contains("Manual Transition Run"), "stdout: {stdout}");
    assert!(stdout.contains("Eligible:       2"), "stdout: {stdout}");
    assert!(stdout.contains("Already moved:  1"), "stdout: {stdout}");
    assert!(stdout.contains("Duration hit:   true"), "stdout: {stdout}");
    assert!(!stdout.contains("next_marker"), "stdout: {stdout}");
    assert!(!stdout.contains("\x1b["), "stdout: {stdout}");
    assert!(stdout.contains("\\u{1b}"), "stdout: {stdout}");
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_run_human_output_sanitizes_server_text() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) = start_admin_sequence_test_server(vec![
        ("202 Accepted", JOB),
        ("200 OK", MANUAL_TRANSITION_CONTROL_RESPONSE),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "admin",
            "ilm",
            "transition",
            "run",
            "myalias",
            "photos",
            "--dry-run",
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
    assert!(
        stdout.contains("Mode:           enqueue_only\\nspoofed"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Prefix:         logs/\\nnext"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Tier:           COLD\\tTIER"),
        "stdout: {stdout}"
    );
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_run_accepts_legacy_response_without_duration_flag() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) = start_admin_sequence_test_server(vec![
        ("202 Accepted", JOB),
        ("200 OK", MANUAL_TRANSITION_LEGACY_RESPONSE),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "admin",
            "ilm",
            "transition",
            "run",
            "myalias",
            "photos",
            "--dry-run",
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
    assert!(stdout.contains("Already moved:  0"), "stdout: {stdout}");
    assert!(stdout.contains("Duration hit:   false"), "stdout: {stdout}");
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_run_async_json_exposes_job_endpoints() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("202 Accepted", JOB),
        ("200 OK", MANUAL_TRANSITION_JOB_RUNNING_RESPONSE),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "ilm",
            "transition",
            "run",
            "myalias",
            "photos",
            "--prefix",
            "logs/",
            "--tier",
            "COLDTIER",
            "--async",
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
    assert_eq!(value["type"], "manual_transition_run");
    assert_eq!(value["data"]["state"], "accepted");
    assert_eq!(value["data"]["mode"], "durable_job");
    assert_eq!(
        value["data"]["job_id"],
        "11111111-1111-4111-8111-111111111111"
    );
    assert_eq!(
        value["data"]["status_endpoint"],
        format!("{JOB_PATH}?view=DETAIL")
    );
    assert_eq!(
        value["data"]["cancel_endpoint"],
        "/rustfs/admin/v5/transitionJobs/11111111-1111-4111-8111-111111111111:cancel"
    );

    assert_start(receiver.recv().unwrap(), false);
    assert_detail(receiver.recv().unwrap());
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_status_json_calls_job_endpoint() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_response_test_server(
        "200 OK",
        "application/json",
        MANUAL_TRANSITION_JOB_RUNNING_RESPONSE.to_string(),
    );

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "ilm",
            "transition",
            "status",
            "myalias",
            "11111111-1111-4111-8111-111111111111",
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
    assert_eq!(value["schema_version"], 3);
    assert_eq!(value["type"], "manual_transition_job_status");
    assert_eq!(value["data"]["status"], "running");
    assert_eq!(value["data"]["queue_snapshot"]["queued"], 1);

    assert_detail(receiver.recv().unwrap());
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_cancel_human_sanitizes_job_text() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", JOB),
        ("200 OK", JOB),
        ("200 OK", MANUAL_TRANSITION_JOB_CANCELLED_RESPONSE),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "admin",
            "ilm",
            "transition",
            "cancel",
            "myalias",
            "11111111-1111-4111-8111-111111111111",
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
    assert!(
        stdout.contains("Status:         cancelled"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("Cancel asked:   true"), "stdout: {stdout}");
    assert!(
        stdout.contains("Prefix:         logs/\\nspoof"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Tier:           COLD\\tTIER"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Failure:        operator requested cancellation\\nnext"),
        "stdout: {stdout}"
    );

    assert_cancel(&receiver);
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_wait_polls_until_terminal_state() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", MANUAL_TRANSITION_JOB_RUNNING_RESPONSE),
        ("200 OK", MANUAL_TRANSITION_JOB_COMPLETED_RESPONSE),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "ilm",
            "transition",
            "wait",
            "myalias",
            "11111111-1111-4111-8111-111111111111",
            "--poll-interval-seconds",
            "1",
            "--timeout-seconds",
            "10",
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
    assert_eq!(value["type"], "manual_transition_job_wait");
    assert_eq!(value["data"]["status"], "completed");

    let first = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured first status request");
    let second = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured second status request");
    assert_eq!(first.method, "GET");
    assert_eq!(second.method, "GET");
    assert_eq!(first.target, second.target);
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_wait_times_out_before_terminal_state() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", MANUAL_TRANSITION_JOB_RUNNING_RESPONSE),
        ("200 OK", MANUAL_TRANSITION_JOB_RUNNING_RESPONSE),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "ilm",
            "transition",
            "wait",
            "myalias",
            "11111111-1111-4111-8111-111111111111",
            "--poll-interval-seconds",
            "1",
            "--timeout-seconds",
            "1",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty());
    let value: Value = serde_json::from_slice(&output.stderr).expect("stderr should be JSON");
    assert_eq!(value["type"], "manual_transition_job_wait");
    assert_eq!(value["status"], "error");
    assert!(
        value["error"]["message"]
            .as_str()
            .expect("error should be a string")
            .contains("Timed out waiting for manual transition job"),
        "stderr: {value}"
    );

    let first = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured first status request");
    let second = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured second status request");
    assert_eq!(first.method, "GET");
    assert_eq!(second.method, "GET");
    assert_eq!(first.target, second.target);
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_async_job_commands_follow_backend_contract() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("202 Accepted", JOB),
        ("200 OK", MANUAL_TRANSITION_JOB_RUNNING_RESPONSE),
        ("200 OK", MANUAL_TRANSITION_JOB_RUNNING_RESPONSE),
        ("200 OK", JOB),
        ("200 OK", JOB),
        ("200 OK", MANUAL_TRANSITION_JOB_CANCELLED_RESPONSE),
        ("200 OK", MANUAL_TRANSITION_JOB_COMPLETED_RESPONSE),
    ]);
    let job_id = "11111111-1111-4111-8111-111111111111";

    let run_output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "ilm",
            "transition",
            "run",
            "myalias",
            "photos",
            "--prefix",
            "logs/",
            "--tier",
            "COLDTIER",
            "--async",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run async transition command");
    assert!(
        run_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&run_output.stderr)
    );
    let run_value: Value =
        serde_json::from_slice(&run_output.stdout).expect("run stdout should be JSON");
    assert_eq!(run_value["type"], "manual_transition_run");
    assert_eq!(run_value["data"]["job_id"], job_id);

    let status_output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "ilm",
            "transition",
            "status",
            "myalias",
            job_id,
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run transition status command");
    assert!(
        status_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status_output.stderr)
    );
    let status_value: Value =
        serde_json::from_slice(&status_output.stdout).expect("status stdout should be JSON");
    assert_eq!(status_value["type"], "manual_transition_job_status");
    assert_eq!(status_value["data"]["status"], "running");

    let cancel_output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "ilm",
            "transition",
            "cancel",
            "myalias",
            job_id,
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run transition cancel command");
    assert!(
        cancel_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cancel_output.stderr)
    );
    let cancel_value: Value =
        serde_json::from_slice(&cancel_output.stdout).expect("cancel stdout should be JSON");
    assert_eq!(cancel_value["type"], "manual_transition_job_cancel");
    assert_eq!(cancel_value["data"]["status"], "cancelled");

    let wait_output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "ilm",
            "transition",
            "wait",
            "myalias",
            job_id,
            "--poll-interval-seconds",
            "1",
            "--timeout-seconds",
            "10",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run transition wait command");
    assert!(
        wait_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&wait_output.stderr)
    );
    let wait_value: Value =
        serde_json::from_slice(&wait_output.stdout).expect("wait stdout should be JSON");
    assert_eq!(wait_value["type"], "manual_transition_job_wait");
    assert_eq!(wait_value["data"]["status"], "completed");

    assert_start(receiver.recv().unwrap(), false);
    assert_detail(receiver.recv().unwrap());
    assert_detail(receiver.recv().unwrap());
    assert_cancel(&receiver);
    assert_detail(receiver.recv().unwrap());
    handle.join().expect("admin test server finished");
}

#[test]
fn ilm_transition_job_errors_preserve_exit_classes() {
    for (status, expected_code) in [
        ("403 Forbidden", 4),
        ("404 Not Found", 5),
        ("409 Conflict", 6),
        ("501 Not Implemented", 7),
    ] {
        let config_dir = tempfile::tempdir().expect("create config dir");
        let (endpoint, _receiver, handle) = start_admin_response_test_server(
            status,
            "application/xml",
            "<Error><Code>NoSuchKey</Code><Message>job unavailable</Message></Error>".to_string(),
        );

        let output = Command::new(rc_binary())
            .args([
                "--json",
                "admin",
                "ilm",
                "transition",
                "status",
                "myalias",
                "11111111-1111-4111-8111-111111111111",
            ])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run rc command");

        assert_eq!(
            output.status.code(),
            Some(expected_code),
            "status {status}, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        handle.join().expect("admin test server finished");
    }
}

const TIER_MUTATION_ID: &str = "ea11f9c5-a96d-41ed-aca2-f3860dfb8e48";

#[test]
fn tier_mutation_commands_use_the_escaped_tier_and_exact_id_and_preserve_status() {
    for (command, by_id, state) in [
        ("status", false, "RUNNING"),
        ("status", true, "FAILED"),
        ("cancel", true, "CANCELLING"),
        ("cancel", true, "CANCELLED"),
    ] {
        let config = tempfile::tempdir().unwrap();
        let tier = "COLD+ARCHIVE";
        let name = format!("tiers/COLD%2BARCHIVE/mutations/{TIER_MUTATION_ID}");
        let payload =
            serde_json::json!({"name":name,"etag":"\"tier-revision\"","progress":{"state":state}});
        let mut replies = vec![(
            "200 OK",
            "application/json",
            payload.to_string().into_bytes(),
        )];
        if command == "cancel" {
            replies.push((
                "200 OK",
                "application/json",
                payload.to_string().into_bytes(),
            ));
        }
        let (endpoint, receiver, handle) =
            admin_support::start_admin_binary_sequence_test_server(replies);
        let mut args = vec!["--json", "ilm", "tier", command, tier, "local"];
        if by_id {
            args.extend(["--mutation-id", TIER_MUTATION_ID]);
        }
        let output = Command::new(rc_binary())
            .args(args)
            .env("RC_CONFIG_DIR", config.path())
            .env("RC_HOST_local", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_local", &endpoint)
            .output()
            .expect("run tier mutation command");
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout: Value = serde_json::from_slice(&output.stdout).expect("read status JSON");
        assert_eq!(stdout, payload);
        let request = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("capture tier mutation request");
        let expected = if by_id {
            name.clone()
        } else {
            "tiers/COLD%2BARCHIVE/latestMutation".to_owned()
        };
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, format!("/rustfs/admin/v5/{expected}"));
        assert!(request.body.is_empty());
        if command == "cancel" {
            let post = receiver.recv().unwrap();
            assert_eq!(post.method, "POST");
            assert_eq!(post.target, format!("/rustfs/admin/v5/{name}:cancel"));
            assert_eq!(
                serde_json::from_slice::<Value>(&post.body).unwrap()["etag"],
                "\"tier-revision\""
            );
        }
        handle.join().expect("finish mock server");
    }
}

#[test]
fn tier_mutation_commands_reject_bad_ids_before_resolving_the_alias() {
    let config = tempfile::tempdir().expect("create config dir");
    for (command, id) in [
        ("cancel", None),
        ("cancel", Some("00000000-0000-0000-0000-000000000000")),
        ("cancel", Some("../other")),
        ("status", Some("ea11f9c5a96d41edaca2f3860dfb8e48")),
    ] {
        let mut args = vec![
            "ilm",
            "tier",
            command,
            "COLD",
            "an-alias-that-does-not-exist",
        ];
        if let Some(id) = id {
            args.extend(["--mutation-id", id]);
        }
        let output = Command::new(rc_binary())
            .args(args)
            .env("RC_CONFIG_DIR", config.path())
            .output()
            .expect("validate tier mutation arguments");
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("--mutation-id"));
    }
}

#[test]
fn tier_cancel_propagates_commit_conflict_without_selecting_another_id() {
    let config = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        (
            "200 OK",
            r#"{"name":"tiers/COLD/mutations/ea11f9c5-a96d-41ed-aca2-f3860dfb8e48","etag":"\"tier-revision\""}"#,
        ),
        ("409 Conflict", "{}"),
    ]);
    let output = Command::new(rc_binary())
        .args([
            "ilm",
            "tier",
            "cancel",
            "COLD",
            "local",
            "--mutation-id",
            TIER_MUTATION_ID,
        ])
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_local", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_local", &endpoint)
        .output()
        .expect("run tier cancel");
    assert_eq!(output.status.code(), Some(6));
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("capture cancel request");
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.target,
        format!("/rustfs/admin/v5/tiers/COLD/mutations/{TIER_MUTATION_ID}")
    );
    let cancel = receiver.recv().unwrap();
    assert_eq!(cancel.method, "POST");
    assert_eq!(cancel.target, format!("{}:cancel", request.target));
    assert!(String::from_utf8_lossy(&output.stderr).contains("conflict"));
    handle.join().expect("finish mock server");
}

#[test]
fn tier_status_propagates_not_found_and_rejects_mismatched_receipts() {
    for (status, content_type, body, exit_code) in [
        (
            "404 Not Found",
            "application/xml",
            "<Error><Code>TierMutationNotFound</Code><Message>no matching tier mutation</Message></Error>",
            5,
        ),
        (
            "200 OK",
            "application/json",
            r#"{"name":"tiers/COLD/mutations/ea11f9c5-a96d-41ed-aca2-f3860dfb8e49","etag":"\"wrong\""}"#,
            1,
        ),
    ] {
        let config = tempfile::tempdir().expect("create config dir");
        let (endpoint, receiver, handle) =
            start_admin_response_test_server(status, content_type, body.to_string());
        let output = Command::new(rc_binary())
            .args([
                "ilm",
                "tier",
                "status",
                "COLD",
                "local",
                "--mutation-id",
                TIER_MUTATION_ID,
            ])
            .env("RC_CONFIG_DIR", config.path())
            .env("RC_HOST_local", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_local", &endpoint)
            .output()
            .expect("run tier status");
        assert_eq!(
            output.status.code(),
            Some(exit_code),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let request = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("capture status request");
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.target,
            format!("/rustfs/admin/v5/tiers/COLD/mutations/{TIER_MUTATION_ID}")
        );
        assert!(output.stdout.is_empty());
        handle.join().expect("finish mock server");
    }
}

#[test]
fn tier_info_accepts_directory_names_and_decimal_inventory() {
    let config = tempfile::tempdir().unwrap();
    let replies = [
        serde_json::json!({"tiers":[{"name":"COLD","provider":"s3","endpoint":"https://s3.example.org","bucket":"archive","etag":"\"v1\""}]}),
        serde_json::json!({"name":"tierStats","entries":[{"prefix":"COLD","objects":"19","sizeBytes":"330"}],"sampleTime":"2026-02-01T00:00:00Z"}),
    ];
    let (endpoint, rx, handle) = admin_support::start_admin_binary_sequence_test_server(
        replies
            .into_iter()
            .map(|r| ("200 OK", "application/json", r.to_string().into_bytes()))
            .collect(),
    );
    let output = Command::new(rc_binary())
        .args(["--json", "ilm", "tier", "info", "COLD", "local"])
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_local", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_local", &endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let view: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(view["config"]["s3"]["bucket"], "archive");
    assert_eq!(
        view["stats"]["inventory"],
        serde_json::json!({"totalSize":330,"numObjects":19})
    );
    assert_eq!(
        view["stats"]["inventoryStatus"]["updatedAt"],
        "2026-02-01T00:00:00Z"
    );
    for path in ["tiers?view=WITH_STATS", "tierStats?tier=COLD"] {
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(3)).unwrap().target,
            format!("/rustfs/admin/v5/{path}")
        );
    }
    handle.join().unwrap();
}

#[test]
fn tier_writes_bind_request_id_and_target_without_replaying() {
    for (action, wrong, force) in [
        ("add", false, false),
        ("edit", false, false),
        ("remove", false, false),
        ("remove", false, true),
        ("edit", true, false),
        ("remove", true, false),
        ("remove", true, true),
    ] {
        let config = tempfile::tempdir().unwrap();
        let (endpoint, rx) = admin_support::start_routed_test_server(move |req| {
            let body = match req.method.as_str() {
                "GET" => {
                    serde_json::json!({"tiers":[{"name":"COLD","provider":"s3","etag":"\"prior\""}]})
                }
                "DELETE" => {
                    let id = if wrong {
                        "other"
                    } else {
                        req.target.split("requestId=").nth(1).unwrap_or_default()
                    };
                    serde_json::json!({"name":format!("operations/tier-change-{id}"),"metadata":{"state":"SUCCEEDED","target":"tiers"},"done":true,"response":{}})
                }
                _ => {
                    serde_json::json!({"name":if wrong{"tiers/OTHER"}else{"tiers/COLD"},"state":"ACTIVE","credentialsConfigured":true,"etag":"\"new\""})
                }
            };
            ("200 OK", body.to_string())
        });
        let mut args = vec!["--json", "ilm", "tier", action];
        if action == "add" {
            args.push("s3");
        }
        args.extend(["COLD", "local"]);
        if action == "add" {
            args.extend([
                "--endpoint",
                "https://s3.example.org",
                "--bucket",
                "archive",
            ]);
        }
        if force {
            args.push("--force");
        }
        if action != "remove" {
            args.extend([
                "--access-key",
                "test-access",
                "--secret-key",
                "fixture-secret",
            ]);
        }
        let out = Command::new(rc_binary())
            .args(args)
            .env("RC_CONFIG_DIR", config.path())
            .env("RC_HOST_local", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_local", &endpoint)
            .env("NO_PROXY", "*")
            .env("no_proxy", "*")
            .output()
            .unwrap();
        let calls = rx.try_iter().collect::<Vec<_>>();
        assert_eq!(calls.len(), if action == "add" { 1 } else { 2 }, "{action}");
        if action != "add" {
            assert_eq!(calls[0].target, "/rustfs/admin/v5/tiers?view=WITH_STATS");
        }
        let req = calls.last().unwrap();
        let (method, path) = match action {
            "add" => ("POST", "tiers?tierId=COLD"),
            "edit" => ("PATCH", "tiers/COLD?updateMask=credentials"),
            "remove" if force => ("DELETE", "tiers/COLD?etag=%22prior%22&force=true"),
            _ => ("DELETE", "tiers/COLD?etag=%22prior%22"),
        };
        assert_eq!(req.method, method);
        let id = req
            .target
            .strip_prefix(&format!("/rustfs/admin/v5/{path}&requestId="))
            .unwrap();
        rc_core::admin::recovery::validate_recovery_uuid(id).unwrap();
        assert_eq!(&id[14..15], "4");
        if action == "edit" {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["etag"], "\"prior\"");
            assert_eq!(body["name"], "tiers/COLD");
        }
        assert_eq!(
            out.status.success(),
            !wrong,
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        if wrong {
            assert!(String::from_utf8_lossy(&out.stderr).contains("outcome is unknown"));
        }
    }
}

#[test]
fn tier_removal_only_renders_the_typed_reference_conflict() {
    for reason in ["TIER_IN_USE", "ETAG_MISMATCH"] {
        let config = tempfile::tempdir().unwrap();
        let (endpoint, rx) = admin_support::start_routed_test_server(move |req| {
            if req.method == "GET" {
                return ("200 OK", serde_json::json!({"tiers":[{"name":"COLD","provider":"s3","etag":"\"prior\""}]}).to_string());
            }
            ("409 Conflict", serde_json::json!({"error":{
                "code":409,"status":"FAILED_PRECONDITION","message":"remote details must stay private",
                "details":[{"domain":"admin.rustfs.com","reason":reason}]
            }}).to_string())
        });
        let out = Command::new(rc_binary())
            .args(["ilm", "tier", "remove", "COLD", "local"])
            .env("RC_CONFIG_DIR", config.path())
            .env("RC_HOST_local", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_local", &endpoint)
            .env("NO_PROXY", "*")
            .env("no_proxy", "*")
            .output()
            .unwrap();
        assert!(!out.status.success());
        let message = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            message.contains("tier is still in use"),
            reason == "TIER_IN_USE",
            "{message}"
        );
        assert!(!message.contains("remote details"));
        assert_eq!(rx.try_iter().count(), 2);
    }
}

#[test]
fn tier_add_only_reports_confirmed_credential_errors() {
    for reason in ["TIER_INVALID_CREDENTIALS", "INVALID_REQUEST"] {
        let config = tempfile::tempdir().unwrap();
        let (endpoint, rx) = admin_support::start_routed_test_server(move |_| {
            ("400 Bad Request", serde_json::json!({"error":{
                "code":400,"status":"INVALID_ARGUMENT","message":"remote details must stay private",
                "details":[{"domain":"admin.rustfs.com","reason":reason}]
            }}).to_string())
        });
        let out = Command::new(rc_binary())
            .args([
                "ilm",
                "tier",
                "add",
                "rustfs",
                "COLD",
                "local",
                "--endpoint",
                "https://example.org",
                "--bucket",
                "cold",
                "--access-key",
                "test-key",
                "--secret-key",
                "test-secret",
            ])
            .env("RC_CONFIG_DIR", config.path())
            .env("RC_HOST_local", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_local", &endpoint)
            .env("NO_PROXY", "*")
            .env("no_proxy", "*")
            .output()
            .unwrap();
        assert!(!out.status.success());
        let message = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            message.contains("tier credentials were rejected"),
            reason == "TIER_INVALID_CREDENTIALS",
            "{message}"
        );
        assert!(!message.contains("remote details"));
        assert_eq!(rx.try_iter().count(), 1);
    }
}
