#![cfg(not(windows))]

mod admin_support;

use std::process::Command;
use std::time::Duration;

use admin_support::{
    rc_binary, rc_host_alias, start_admin_sequence_test_server, start_admin_test_server,
    start_admin_test_server_with_endpoint_response,
};

const EDIT_INFO_RESPONSE: &str = r#"{
    "enabled":true,
    "name":"primary",
    "sites":[{
        "endpoint":"https://secondary.example.test",
        "name":"secondary",
        "deploymentID":"deployment-2",
        "sync":"future-sync-mode",
        "defaultbandwidth":{"futureShape":[1,{"safe":true}]},
        "replicate-ilm-expiry":true,
        "objectNamingMode":"path",
        "skipTlsVerify":false,
        "caCertPem":"ORIGINAL-CA-MUST-NOT-PRINT",
        "apiVersion":"v1",
        "futurePeer":{"mode":"preserved","sessionToken":"OPAQUE-TOKEN-MUST-NOT-PRINT"}
    }],
    "serviceAccountAccessKey":"DISCARDED-SERVICE-KEY",
    "apiVersion":"v1"
}"#;

const EDIT_SUCCESS_RESPONSE: &str =
    r#"{"success":true,"status":"updated","errorDetail":"","apiVersion":"v1"}"#;

const SITE_A_ID: &str = "550e8400-e29b-41d4-a716-446655440001";
const SITE_B_ID: &str = "550e8400-e29b-41d4-a716-446655440002";
const SITE_A_METAINFO: &str = r#"{"deploymentID":"550e8400-e29b-41d4-a716-446655440001"}"#;
const SITE_B_METAINFO: &str = r#"{"deploymentID":"550e8400-e29b-41d4-a716-446655440002"}"#;
const SITE_A_REGISTRATION: &str =
    r#"{"deploymentId":"550e8400-e29b-41d4-a716-446655440001","revision":1}"#;
const SITE_B_REGISTRATION: &str =
    r#"{"deploymentId":"550e8400-e29b-41d4-a716-446655440002","revision":1}"#;
const REGISTRATION_NOT_FOUND: &str = r#"{"code":"NoSuchKey"}"#;
const SITE_B_TOPOLOGY: &str = r#"{"enabled":true,"name":"sitea","sites":[{
    "endpoint":"http://site-b-data.example.test:9100",
    "name":"siteb",
    "deploymentID":"550e8400-e29b-41d4-a716-446655440002"
}]}"#;
const SITE_A_DATA: &str = "http://site-a-data.example.test:9100";
const SITE_B_DATA: &str = "http://site-b-data.example.test:9100";

const RESYNC_INFO_RESPONSE: &str = r#"{
    "enabled":true,
    "name":"primary",
    "sites":[{
        "endpoints":"https://secondary.example.test",
        "name":"secondary",
        "deploymentID":"deployment-2",
        "sync":"enable",
        "futurePeer":{"mode":"preserved"}
    }]
}"#;

const RESYNC_START_RESPONSE: &str = r#"{
    "op":"start",
    "id":"resync-123",
    "status":"success",
    "buckets":[{"bucket":"photos","status":"started"}],
    "generation":7,
    "sessionToken":"MUST-NOT-PRINT"
}"#;

const RESYNC_DATA_ENDPOINT: &str = "http://local-data.example.test:9000";

const REPAIR_OPERATION_ID: &str = "550e8400-e29b-41d4-a716-446655440000";
const REPAIR_PREFLIGHT_TOKEN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGH012345678";
const REPAIR_CAPABILITY_RESPONSE: &str = r#"{
  "summary":{
    "observability":{"state":"supported"},
    "userspace_profiling":{"state":"supported"},
    "memory_sampling":{"state":"supported"},
    "platform":{"state":"supported"},
    "topology":{"state":"supported"},
    "cluster_snapshot":{"state":"supported"}
  },
  "site_replication_repair":{
    "contract_version":1,
    "status":{"state":"supported"},
    "modes":["dry-run","execute"],
    "execute_route":"/rustfs/admin/v3/site-replication/repair",
    "status_route":"/rustfs/admin/v3/site-replication/repair/status",
    "preflight_token_contract":"hmac-sha256-v1",
    "operation_id_format":"uuid",
    "max_retained_successful_operations":32,
    "disabled_by_default":false
  },
  "cluster_snapshot_path":"/rustfs/admin/v4/cluster/snapshot",
  "cluster_snapshot_summary":null,
  "topology_status":{"state":"supported"}
}"#;
const REPAIR_PREFLIGHT_RESPONSE: &str = r#"{
  "mode":"dry-run",
  "status":"planned",
  "preflightToken":"abcdefghijklmnopqrstuvwxyzABCDEFGH012345678",
  "retryEvents":2,
  "sites":{
    "dep-2":{
      "deploymentId":"dep-2",
      "name":"secondary",
      "families":{
        "iam":{
          "planned":1,
          "succeeded":0,
          "failed":0,
          "retryEvents":2,
          "tasks":[{"taskId":"abcdefghijklmnopqrstuvwxyzABCDEFGH012345678","status":"planned"}]
        }
      }
    }
  }
}"#;
const REPAIR_PARTIAL_RESPONSE: &str = r#"{
  "mode":"execute",
  "operationId":"550e8400-e29b-41d4-a716-446655440000",
  "status":"partial",
  "sites":{
    "dep-2":{
      "deploymentId":"dep-2",
      "name":"secondary",
      "families":{
        "iam":{
          "planned":2,
          "succeeded":1,
          "failed":1,
          "retryEvents":1,
          "tasks":[
            {"taskId":"abcdefghijklmnopqrstuvwxyzABCDEFGH012345678","status":"succeeded"},
            {"taskId":"bbcdefghijklmnopqrstuvwxyzABCDEFGH012345678","status":"failed","error":"remote-operation-failed"}
          ],
          "errors":["remote-operation-failed"]
        }
      }
    }
  },
  "createdAt":"2026-07-25T00:00:00Z",
  "updatedAt":"2026-07-25T00:01:00Z"
}"#;
const REPAIR_RETRY_SUCCESS_RESPONSE: &str = r#"{
  "mode":"execute",
  "operationId":"550e8400-e29b-41d4-a716-446655440000",
  "status":"success",
  "sites":{
    "dep-2":{
      "deploymentId":"dep-2",
      "name":"secondary",
      "families":{
        "iam":{
          "planned":2,
          "succeeded":2,
          "failed":0,
          "retryEvents":2,
          "tasks":[
            {"taskId":"abcdefghijklmnopqrstuvwxyzABCDEFGH012345678","status":"skipped"},
            {"taskId":"bbcdefghijklmnopqrstuvwxyzABCDEFGH012345678","status":"succeeded"}
          ]
        }
      }
    }
  },
  "createdAt":"2026-07-25T00:00:00Z",
  "updatedAt":"2026-07-25T00:02:00Z",
  "completedAt":"2026-07-25T00:02:00Z"
}"#;
const REPAIR_RUNNING_RESPONSE: &str = r#"{
  "mode":"execute",
  "operationId":"550e8400-e29b-41d4-a716-446655440000",
  "status":"running",
  "sites":{
    "dep-2":{
      "deploymentId":"dep-2",
      "name":"secondary",
      "families":{
        "iam":{
          "planned":1,
          "succeeded":0,
          "failed":0,
          "retryEvents":0,
          "tasks":[
            {"taskId":"abcdefghijklmnopqrstuvwxyzABCDEFGH012345678","status":"running"}
          ]
        }
      }
    }
  },
  "createdAt":"2026-07-25T00:00:00Z",
  "updatedAt":"2026-07-25T00:01:00Z"
}"#;

fn run_resync_command(
    operation: &str,
    info: &'static str,
    response_status: &'static str,
    response: &'static str,
    confirm: bool,
) -> (
    std::process::Output,
    Vec<admin_support::CapturedAdminRequest>,
) {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", info), (response_status, response)]);
    let mut command = Command::new(rc_binary());
    command.args([
        "--json",
        "admin",
        "replicate",
        "resync",
        operation,
        "myalias",
        "--site",
        "secondary",
    ]);
    if confirm {
        command.arg("--yes");
    }
    let output = command
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(RESYNC_DATA_ENDPOINT))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");
    let requests = (0..2)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured resync request")
        })
        .collect();
    handle.join().expect("admin test server finished");
    (output, requests)
}

fn run_edit_and_capture_body(info: &'static str, options: &[String]) -> serde_json::Value {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", info), ("200 OK", EDIT_SUCCESS_RESPONSE)]);
    let mut command = Command::new(rc_binary());
    command.args([
        "--json",
        "admin",
        "replicate",
        "edit",
        "myalias",
        "--site",
        "deployment-2",
        "--yes",
    ]);
    command.args(options);
    let output = command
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
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    let edit_request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured edit request");
    handle.join().expect("admin test server finished");
    serde_json::from_slice(&edit_request.body).expect("edit request JSON")
}

fn first_system_certificate() -> String {
    include_str!("../../core/src/admin/test_ca.pem").to_string()
}

#[test]
fn replicate_info_dispatches_to_site_replication_info() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(r#"{"enabled":false}"#);

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "replicate", "info", "myalias"])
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
    assert_eq!(payload["schema_version"], 3);
    assert_eq!(payload["type"], "admin_operations");
    assert_eq!(payload["data"]["operations"][0]["changed"], false);
    assert_eq!(payload["data"]["operations"][0]["result"]["enabled"], false);

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "GET");
    assert_eq!(request.target, "/rustfs/admin/v3/site-replication/info");

    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_info_human_output_lists_sites() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(
        r#"{"enabled":true,"name":"site1","sites":[{"name":"site1","endpoint":"http://10.0.0.5:9000"},{"name":"site2","endpoint":"http://10.0.0.6:9000"}]}"#,
    );

    let output = Command::new(rc_binary())
        .args(["admin", "replicate", "info", "myalias"])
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
    assert!(stdout.contains("site1"), "stdout: {stdout}");
    assert!(stdout.contains("http://10.0.0.6:9000"), "stdout: {stdout}");

    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_status_requests_default_summary_sections() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(
        r#"{"enabled":true,"MaxBuckets":2,"MaxUsers":1,"MaxGroups":0,"MaxPolicies":5,"Sites":{"dep-1":{"name":"site1","endpoint":"http://10.0.0.5:9000"}}}"#,
    );

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "replicate", "status", "myalias"])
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
    assert_eq!(payload["enabled"], true);
    assert_eq!(payload["MaxBuckets"], 2);

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.target,
        "/rustfs/admin/v3/site-replication/status?buckets=true&users=true&groups=true&policies=true"
    );

    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_status_forwards_selected_section_flags() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(r#"{"enabled":true}"#);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "status",
            "myalias",
            "--buckets",
            "--metrics",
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

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(
        request.target,
        "/rustfs/admin/v3/site-replication/status?buckets=true&metrics=true"
    );

    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_add_dispatches_with_resolved_alias_sites() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(
        r#"{"success":true,"status":"Requested sites were configured for replication successfully."}"#,
    );

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "replicate", "add", "sitea", "siteb"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_sitea", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_sitea", &endpoint)
        .env("RC_HOST_siteb", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_siteb", &endpoint)
        .output()
        .expect("run rc command");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON output");
    assert_eq!(payload["success"], true);

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "PUT");
    assert_eq!(request.target, "/rustfs/admin/v3/site-replication/add");

    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_add_does_not_report_success_for_incomplete_initial_sync() {
    for (response, expected) in [
        (
            r#"{"success":true,"initialSyncErrorMessage":"REMOTE-DETAIL-MUST-NOT-PRINT"}"#,
            "initial synchronization reported errors",
        ),
        (
            r#"{"success":false,"errorDetail":"REMOTE-DETAIL-MUST-NOT-PRINT"}"#,
            "site replication add failed",
        ),
        (
            r#"{"status":"REMOTE-DETAIL-MUST-NOT-PRINT"}"#,
            "did not confirm",
        ),
    ] {
        let config = tempfile::tempdir().expect("config directory");
        let (endpoint, receiver, server) = start_admin_test_server(response);
        let output = Command::new(rc_binary())
            .args(["--json", "admin", "replicate", "add", "sitea", "siteb"])
            .env("RC_CONFIG_DIR", config.path())
            .env("RC_HOST_sitea", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_sitea", &endpoint)
            .env("RC_HOST_siteb", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_siteb", &endpoint)
            .output()
            .expect("run rc command");
        assert!(!output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).expect("JSON error");
        assert!(stderr.contains(expected), "{stderr}");
        assert!(!stderr.contains("REMOTE-DETAIL-MUST-NOT-PRINT"), "{stderr}");
        assert_eq!(
            receiver.recv().expect("site add").target,
            "/rustfs/admin/v3/site-replication/add"
        );
        server.join().expect("site finished");
    }
}

#[test]
fn replicate_add_registers_both_origins_at_every_site_before_add() {
    check_split_site_add(&[], "/rustfs/admin/v3/site-replication/add");
}

#[test]
fn replicate_add_requests_ilm_expiry_only_on_the_add_request() {
    check_split_site_add(
        &["--replicate-ilm-expiry"],
        "/rustfs/admin/v3/site-replication/add?replicateILMExpiry=true",
    );
}

fn check_split_site_add(flags: &[&str], expected_target: &str) {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let responses = |identity| {
        vec![
            ("200 OK", identity),
            ("404 Not Found", REGISTRATION_NOT_FOUND),
            ("404 Not Found", REGISTRATION_NOT_FOUND),
            ("200 OK", SITE_A_REGISTRATION),
            ("200 OK", SITE_B_REGISTRATION),
        ]
    };
    let mut site_a_responses = responses(SITE_A_METAINFO);
    site_a_responses.push(("200 OK", EDIT_SUCCESS_RESPONSE));
    let (site_a, a_requests, a_server) = start_admin_sequence_test_server(site_a_responses);
    let (site_b, b_requests, b_server) =
        start_admin_sequence_test_server(responses(SITE_B_METAINFO));

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "replicate", "add", "sitea", "siteb"])
        .args(flags)
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_sitea", rc_host_alias(SITE_A_DATA))
        .env("RC_ADMIN_ENDPOINT_sitea", &site_a)
        .env("RC_HOST_siteb", rc_host_alias(SITE_B_DATA))
        .env("RC_ADMIN_ENDPOINT_siteb", &site_b)
        .output()
        .expect("run rc command");
    assert!(output.status.success(), "{output:?}");

    for receiver in [&a_requests, &b_requests] {
        let identity = receiver.recv().expect("identity request");
        assert_eq!(identity.method, "GET");
        assert_eq!(
            identity.target,
            "/rustfs/admin/v3/site-replication/metainfo?peer-state=true"
        );
        let mut reads = [
            receiver.recv().expect("first binding lookup"),
            receiver.recv().expect("second binding lookup"),
        ];
        reads.sort_by(|left, right| left.target.cmp(&right.target));
        for (lookup, id) in reads.into_iter().zip([SITE_A_ID, SITE_B_ID]) {
            assert_eq!(lookup.method, "GET");
            assert_eq!(
                lookup.target,
                format!("/rustfs/admin/v3/site-replication/admin-endpoint?deploymentId={id}")
            );
        }
        for (id, data, admin) in [
            (SITE_A_ID, SITE_A_DATA, &site_a),
            (SITE_B_ID, SITE_B_DATA, &site_b),
        ] {
            let registration = receiver.recv().expect("binding registration");
            assert_eq!(registration.method, "PUT");
            assert_eq!(
                registration.target,
                "/rustfs/admin/v3/site-replication/admin-endpoint"
            );
            let payload: serde_json::Value =
                serde_json::from_slice(&registration.body).expect("registration JSON");
            assert_eq!(payload["expectedDeploymentId"], id);
            assert_eq!(payload["expectedRevision"], 0);
            assert_eq!(payload["dataEndpoint"], data);
            assert_eq!(payload["adminEndpoint"], admin.as_str());
        }
    }
    let add = a_requests.recv().expect("add after registrations");
    assert_eq!(add.method, "PUT");
    assert_eq!(add.target, expected_target);
    let peers: serde_json::Value = serde_json::from_slice(&add.body).expect("peer list");
    assert_eq!(peers[0]["endpoints"], SITE_A_DATA);
    assert_eq!(peers[1]["endpoints"], SITE_B_DATA);
    a_server.join().expect("site A finished");
    b_server.join().expect("site B finished");
}

#[test]
fn replicate_edit_rejects_management_alias_for_other_deployment() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (site_a, a_requests, a_server) = start_admin_test_server(SITE_B_TOPOLOGY);
    let (wrong_site, wrong_requests, wrong_server) = start_admin_test_server(SITE_A_METAINFO);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "sitea",
            "--site",
            "siteb",
            "--peer-alias",
            "wrong",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_sitea", rc_host_alias(SITE_A_DATA))
        .env("RC_ADMIN_ENDPOINT_sitea", &site_a)
        .env("RC_HOST_wrong", rc_host_alias(SITE_B_DATA))
        .env("RC_ADMIN_ENDPOINT_wrong", &wrong_site)
        .output()
        .expect("run rc command");
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).expect("JSON error");
    assert!(stderr.contains("different deployment"), "{stderr}");
    assert_eq!(a_requests.recv().expect("topology lookup").method, "GET");
    assert_eq!(
        wrong_requests.recv().expect("identity lookup").method,
        "GET"
    );
    a_server.join().expect("site A finished");
    wrong_server.join().expect("wrong site finished");
}

#[test]
fn replicate_edit_replaces_management_origin_using_each_sites_revision() {
    const EXISTING_BINDING: &str = r#"{"deploymentId":"550e8400-e29b-41d4-a716-446655440002",
        "dataEndpoint":"http://site-b-data.example.test:9100",
        "adminEndpoint":"http://site-b-admin-old.example.test:9101","revision":4}"#;
    const UPDATED_BINDING: &str =
        r#"{"deploymentId":"550e8400-e29b-41d4-a716-446655440002","revision":5}"#;
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (site_a, a_requests, a_server) = start_admin_sequence_test_server(vec![
        ("200 OK", SITE_B_TOPOLOGY),
        ("200 OK", SITE_A_METAINFO),
        ("200 OK", EXISTING_BINDING),
        ("200 OK", UPDATED_BINDING),
    ]);
    let (site_b, b_requests, b_server) = start_admin_sequence_test_server(vec![
        ("200 OK", SITE_B_METAINFO),
        ("404 Not Found", REGISTRATION_NOT_FOUND),
        ("200 OK", SITE_B_REGISTRATION),
    ]);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "sitea",
            "--site",
            "siteb",
            "--peer-alias",
            "siteb",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_sitea", rc_host_alias(SITE_A_DATA))
        .env("RC_ADMIN_ENDPOINT_sitea", &site_a)
        .env("RC_HOST_siteb", rc_host_alias(SITE_B_DATA))
        .env("RC_ADMIN_ENDPOINT_siteb", &site_b)
        .output()
        .expect("run rc command");
    assert!(output.status.success(), "{output:?}");

    a_server.join().expect("site A finished");
    b_server.join().expect("site B finished");
    for (receiver, previous_revision) in [(a_requests, 4), (b_requests, 0)] {
        let mut writes = receiver
            .try_iter()
            .filter(|request| request.method == "PUT");
        let registration = writes.next().expect("registration write");
        assert_eq!(
            registration.target,
            "/rustfs/admin/v3/site-replication/admin-endpoint"
        );
        let payload: serde_json::Value =
            serde_json::from_slice(&registration.body).expect("registration JSON");
        assert_eq!(payload["expectedRevision"], previous_revision);
        assert_eq!(payload["dataEndpoint"], SITE_B_DATA);
        assert_eq!(payload["adminEndpoint"], site_b.as_str());
        assert!(writes.next().is_none());
    }
}

#[test]
fn replicate_add_rejects_single_alias() {
    let config_dir = tempfile::tempdir().expect("create config dir");

    let output = Command::new(rc_binary())
        .args(["admin", "replicate", "add", "onlyone"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert!(!output.status.success());
}

#[test]
fn replicate_remove_all_dispatches_to_site_replication_remove() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(
        r#"{"status":"Requested site(s) were removed from cluster replication successfully."}"#,
    );

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "replicate", "remove", "myalias", "--all"])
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

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured admin request");
    assert_eq!(request.method, "PUT");
    assert_eq!(request.target, "/rustfs/admin/v3/site-replication/remove");

    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_remove_requires_site_or_all() {
    let config_dir = tempfile::tempdir().expect("create config dir");

    let output = Command::new(rc_binary())
        .args(["admin", "replicate", "remove", "myalias"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn replicate_remove_force_requires_explicit_confirmation_and_all_exclusions() {
    for args in [
        vec!["--site", "secondary", "--force"],
        vec!["--all", "--force", "--yes"],
    ] {
        let output = Command::new(rc_binary())
            .args(["admin", "replicate", "remove", "myalias"])
            .args(args)
            .output()
            .expect("run validation");
        assert_eq!(output.status.code(), Some(2));
    }
}

const REMOVE_V2_PREVIEW: &str = r#"{"contractVersion":2,"operationId":"550e8400-e29b-41d4-a716-446655440000","status":"planned","preflightToken":"preview-token","removedDeploymentIds":["secondary-dep"],"decommissionedDeploymentIds":["secondary-dep"],"pendingPeers":[],"localCleanupComplete":false,"errors":[]}"#;
const REMOVE_V2_SUCCESS: &str = r#"{"contractVersion":2,"operationId":"550e8400-e29b-41d4-a716-446655440000","status":"success","preflightToken":"preview-token","removedDeploymentIds":["secondary-dep"],"decommissionedDeploymentIds":["secondary-dep"],"pendingPeers":[],"localCleanupComplete":true,"errors":[]}"#;
const REMOVE_V2_PARTIAL: &str = r#"{"contractVersion":2,"operationId":"550e8400-e29b-41d4-a716-446655440000","status":"Partial","preflightToken":"preview-token","removedDeploymentIds":["secondary-dep"],"decommissionedDeploymentIds":["secondary-dep"],"pendingPeers":["third-dep"],"localCleanupComplete":true,"errors":["peer unavailable"]}"#;

#[test]
fn replicate_remove_force_uses_preview_and_v2_without_legacy_fallback() {
    for (response, exit) in [(REMOVE_V2_SUCCESS, 0), (REMOVE_V2_PARTIAL, 6)] {
        let (endpoint, requests, server) = start_admin_sequence_test_server(vec![
            ("200 OK", REMOVE_V2_PREVIEW),
            ("200 OK", response),
        ]);
        let config = tempfile::tempdir().expect("config");
        let output = Command::new(rc_binary())
            .args([
                "--json",
                "admin",
                "replicate",
                "remove",
                "myalias",
                "--site",
                "secondary",
                "--force",
                "--yes",
            ])
            .env("RC_CONFIG_DIR", config.path())
            .env("RC_HOST_myalias", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run decommission");
        assert_eq!(
            output.status.code(),
            Some(exit),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        for mode in ["dry-run", "execute"] {
            let request = requests
                .recv_timeout(Duration::from_secs(5))
                .expect("request");
            assert_eq!(
                request.target,
                "/rustfs/admin/v3/site-replication/remove-v2"
            );
            let body: serde_json::Value = serde_json::from_slice(&request.body).expect("JSON");
            assert_eq!(body["mode"], mode);
            assert_eq!(body["sites"], serde_json::json!(["secondary"]));
            if mode == "execute" {
                assert_eq!(body["preflightToken"], "preview-token");
            }
        }
        let result: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("JSON output");
        assert_eq!(
            result["status"],
            if exit == 0 { "success" } else { "Partial" }
        );
        server.join().expect("server finished");
    }
}

#[test]
fn replicate_remove_force_rejects_old_server_without_sending_legacy_remove() {
    let (endpoint, requests, server) =
        start_admin_sequence_test_server(vec![("404 Not Found", "{}")]);
    let config = tempfile::tempdir().expect("config");
    let output = Command::new(rc_binary())
        .args([
            "admin",
            "replicate",
            "remove",
            "myalias",
            "--site",
            "secondary",
            "--force",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run");
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(
        requests
            .recv_timeout(Duration::from_secs(5))
            .expect("request")
            .target,
        "/rustfs/admin/v3/site-replication/remove-v2"
    );
    server.join().expect("server finished");
}

#[test]
fn replicate_remove_force_retains_operation_id_when_execute_response_is_invalid() {
    for json in [false, true] {
        let (endpoint, requests, server) = start_admin_sequence_test_server(vec![
            ("200 OK", REMOVE_V2_PREVIEW),
            ("200 OK", "invalid JSON"),
        ]);
        let config = tempfile::tempdir().expect("config");
        let mut command = Command::new(rc_binary());
        if json {
            command.arg("--json");
        }
        let output = command
            .args([
                "admin",
                "replicate",
                "remove",
                "myalias",
                "--site",
                "secondary",
                "--force",
                "--yes",
            ])
            .env("RC_CONFIG_DIR", config.path())
            .env("RC_HOST_myalias", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run");
        assert!(!output.status.success());
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains("550e8400-e29b-41d4-a716-446655440000"),
            "{text}"
        );
        assert!(text.contains("outcome is unknown"), "{text}");
        assert!(text.contains("--operation-id"), "{text}");
        if !json {
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(stdout.contains("Removal deployments: secondary-dep"));
            assert!(stdout.contains("Decommissioned deployments: secondary-dep"));
        }
        requests
            .recv_timeout(Duration::from_secs(5))
            .expect("preview");
        requests
            .recv_timeout(Duration::from_secs(5))
            .expect("execute");
        server.join().expect("server finished");
    }
}

#[test]
fn replicate_info_json_uses_safe_projection() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) = start_admin_test_server(EDIT_INFO_RESPONSE);

    let output = Command::new(rc_binary())
        .args(["--json", "admin", "replicate", "info", "myalias"])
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
    assert_eq!(
        payload["data"]["operations"][0]["result"]["sites"][0]["hasCustomCA"],
        true
    );
    assert_eq!(
        payload["data"]["operations"][0]["result"]["sites"][0]["sync"],
        "future-sync-mode"
    );
    for sensitive in [
        "serviceAccountAccessKey",
        "DISCARDED-SERVICE-KEY",
        "caCertPem",
        "ORIGINAL-CA-MUST-NOT-PRINT",
        "sessionToken",
        "OPAQUE-TOKEN-MUST-NOT-PRINT",
    ] {
        assert!(
            !stdout.contains(sensitive),
            "stdout leaked {sensitive}: {stdout}"
        );
    }
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_overlays_endpoint_and_preserves_peer_document() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", EDIT_INFO_RESPONSE),
        ("200 OK", EDIT_SUCCESS_RESPONSE),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "deployment-2",
            "--endpoint",
            "https://new.example.test",
            "--yes",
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
    let payload: serde_json::Value = serde_json::from_str(&stdout).expect("JSON output");
    assert_eq!(payload["schema_version"], 3);
    assert_eq!(payload["type"], "admin_operations");
    assert_eq!(payload["data"]["operations"][0]["state"], "succeeded");
    assert_eq!(payload["data"]["operations"][0]["changed"], true);
    assert!(!stdout.contains("ORIGINAL-CA-MUST-NOT-PRINT"));
    assert!(!stdout.contains("DISCARDED-SERVICE-KEY"));

    let info_request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    assert_eq!(info_request.method, "GET");
    let edit_request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured edit request");
    assert_eq!(edit_request.method, "PUT");
    let body: serde_json::Value =
        serde_json::from_slice(&edit_request.body).expect("edit request JSON");
    assert_eq!(body["endpoint"], "https://new.example.test");
    assert_eq!(body["caCertPem"], "ORIGINAL-CA-MUST-NOT-PRINT");
    assert_eq!(body["sync"], "future-sync-mode");
    assert_eq!(body["defaultbandwidth"]["futureShape"][1]["safe"], true);
    assert_eq!(body["futurePeer"]["mode"], "preserved");
    assert_eq!(
        body["futurePeer"]["sessionToken"],
        "OPAQUE-TOKEN-MUST-NOT-PRINT"
    );
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_maps_typed_state_change_to_conflict_exit_code() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", EDIT_INFO_RESPONSE),
        (
            "200 OK",
            r#"{"success":false,"status":"site replication state changed","errorDetail":"","apiVersion":"v1"}"#,
        ),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "deployment-2",
            "--endpoint",
            "https://new.example.test",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(6));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    let payload: serde_json::Value = serde_json::from_str(&stderr).expect("JSON error");
    assert_eq!(payload["error"]["type"], "conflict");
    assert!(!stderr.contains("site replication state changed"));
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured edit request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_put_encodes_tls_and_ca_tristate() {
    const INSECURE_INFO: &str = r#"{
        "enabled":true,
        "sites":[{
            "endpoint":"https://secondary.example.test",
            "name":"secondary",
            "deploymentID":"deployment-2",
            "skipTlsVerify":true,
            "caCertPem":"ORIGINAL-CA"
        }]
    }"#;

    let verified = run_edit_and_capture_body(INSECURE_INFO, &["--verify-tls".into()]);
    assert_eq!(verified["skipTlsVerify"], false);
    assert_eq!(verified["caCertPem"], "ORIGINAL-CA");

    let insecure = run_edit_and_capture_body(EDIT_INFO_RESPONSE, &["--skip-tls-verify".into()]);
    assert_eq!(insecure["skipTlsVerify"], true);
    assert_eq!(insecure["caCertPem"], "");

    let cleared = run_edit_and_capture_body(EDIT_INFO_RESPONSE, &["--clear-ca-cert".into()]);
    assert_eq!(cleared["skipTlsVerify"], false);
    assert_eq!(cleared["caCertPem"], "");

    let temp_dir = tempfile::tempdir().expect("create certificate temp dir");
    let ca_path = temp_dir.path().join("ca.pem");
    let certificate = first_system_certificate();
    std::fs::write(&ca_path, &certificate).expect("write test CA certificate");
    let ca_set = run_edit_and_capture_body(
        EDIT_INFO_RESPONSE,
        &["--ca-cert".into(), ca_path.to_string_lossy().into_owned()],
    );
    assert_eq!(ca_set["skipTlsVerify"], false);
    assert_eq!(ca_set["caCertPem"], certificate);

    let renamed =
        run_edit_and_capture_body(EDIT_INFO_RESPONSE, &["--name".into(), "renamed".into()]);
    assert_eq!(renamed["deploymentID"], "deployment-2");
    assert_eq!(renamed["name"], "renamed");

    let converted_to_http = run_edit_and_capture_body(
        EDIT_INFO_RESPONSE,
        &[
            "--endpoint".into(),
            "http://secondary.example.test".into(),
            "--clear-ca-cert".into(),
        ],
    );
    assert_eq!(
        converted_to_http["endpoint"],
        "http://secondary.example.test"
    );
    assert_eq!(converted_to_http["skipTlsVerify"], false);
    assert_eq!(converted_to_http["caCertPem"], "");

    const HTTP_INACTIVE_TLS_INFO: &str = r#"{
        "enabled":true,
        "sites":[{
            "endpoint":"http://old.example.test",
            "name":"secondary",
            "deploymentID":"deployment-2",
            "skipTlsVerify":false,
            "caCertPem":""
        }]
    }"#;
    let http_edit = run_edit_and_capture_body(
        HTTP_INACTIVE_TLS_INFO,
        &["--endpoint".into(), "http://new.example.test".into()],
    );
    assert_eq!(http_edit["endpoint"], "http://new.example.test");
}

#[test]
fn replicate_edit_requires_confirmation_before_alias_lookup() {
    let config_dir = tempfile::tempdir().expect("create config dir");

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "missing-alias",
            "--site",
            "deployment-2",
            "--endpoint",
            "https://new.example.test",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    let payload: serde_json::Value = serde_json::from_str(&stderr).expect("JSON error");
    assert_eq!(payload["schema_version"], 3);
    assert_eq!(payload["type"], "admin_operations");
    assert_eq!(payload["error"]["type"], "usage_error");
    assert!(
        payload["error"]["message"]
            .as_str()
            .expect("message")
            .contains("--yes")
    );
    assert!(!stderr.contains("Alias 'missing-alias' not found"));
}

#[test]
fn replicate_edit_requires_at_least_one_edit_flag_before_alias_lookup() {
    let config_dir = tempfile::tempdir().expect("create config dir");

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "missing-alias",
            "--site",
            "deployment-2",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(
        stderr.contains("at least one edit option"),
        "stderr: {stderr}"
    );
    assert!(!stderr.contains("missing-alias"));
}

#[test]
fn replicate_edit_rejects_conflicting_tls_flags_in_clap() {
    let config_dir = tempfile::tempdir().expect("create config dir");

    let output = Command::new(rc_binary())
        .args([
            "admin",
            "replicate",
            "edit",
            "missing-alias",
            "--site",
            "deployment-2",
            "--skip-tls-verify",
            "--verify-tls",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(stderr.contains("cannot be used with"), "stderr: {stderr}");

    let output = Command::new(rc_binary())
        .args([
            "admin",
            "replicate",
            "edit",
            "missing-alias",
            "--site",
            "deployment-2",
            "--skip-tls-verify",
            "--ca-cert",
            "ca.pem",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(stderr.contains("cannot be used with"), "stderr: {stderr}");
}

#[test]
fn replicate_edit_rejects_conflicting_ca_flags_in_clap() {
    let config_dir = tempfile::tempdir().expect("create config dir");

    let output = Command::new(rc_binary())
        .args([
            "admin",
            "replicate",
            "edit",
            "missing-alias",
            "--site",
            "deployment-2",
            "--ca-cert",
            "ca.pem",
            "--clear-ca-cert",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(stderr.contains("cannot be used with"), "stderr: {stderr}");
}

#[test]
fn replicate_edit_reports_not_found_for_non_exact_site() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(EDIT_INFO_RESPONSE);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "second",
            "--endpoint",
            "https://new.example.test",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(5));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    let payload: serde_json::Value = serde_json::from_str(&stderr).expect("JSON error");
    assert_eq!(payload["error"]["type"], "not_found");
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    assert_eq!(request.method, "GET");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_rejects_no_effective_change_as_usage() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(EDIT_INFO_RESPONSE);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "deployment-2",
            "--endpoint",
            "https://secondary.example.test/",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    let payload: serde_json::Value = serde_json::from_str(&stderr).expect("JSON error");
    assert_eq!(payload["error"]["type"], "usage_error");
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_rejects_ca_whitespace_only_change_without_put() {
    let certificate = first_system_certificate();
    let info = serde_json::json!({
        "enabled": true,
        "sites": [{
            "endpoint": "https://secondary.example.test",
            "name": "secondary",
            "deploymentID": "deployment-2",
            "skipTlsVerify": false,
            "caCertPem": certificate,
        }]
    })
    .to_string();
    let info: &'static str = Box::leak(info.into_boxed_str());
    let config_dir = tempfile::tempdir().expect("create config dir");
    let temp_dir = tempfile::tempdir().expect("create certificate temp dir");
    let ca_path = temp_dir.path().join("ca.pem");
    std::fs::write(&ca_path, format!("{certificate}\n   \n")).expect("write whitespace-variant CA");
    let (endpoint, receiver, handle) = start_admin_test_server(info);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "deployment-2",
            "--ca-cert",
        ])
        .arg(&ca_path)
        .arg("--yes")
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_reports_ambiguous_exact_name_as_conflict() {
    const AMBIGUOUS_INFO: &str = r#"{
        "enabled":true,
        "name":"primary",
        "sites":[
            {"endpoint":"https://one.example.test","name":"duplicate","deploymentID":"one"},
            {"endpoint":"https://two.example.test","name":"duplicate","deploymentID":"two"}
        ]
    }"#;
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(AMBIGUOUS_INFO);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "duplicate",
            "--endpoint",
            "https://new.example.test",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(6));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    let payload: serde_json::Value = serde_json::from_str(&stderr).expect("JSON error");
    assert_eq!(payload["error"]["type"], "conflict");
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_renames_local_deployment_by_id() {
    const LOCAL_INFO: &str = r#"{
        "enabled":true,
        "name":"primary",
        "sites":[{
            "endpoint":"https://primary.example.test",
            "name":"primary",
            "deploymentID":"local-deployment",
            "skipTlsVerify":false,
            "caCertPem":""
        }]
    }"#;
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", LOCAL_INFO),
        ("200 OK", EDIT_SUCCESS_RESPONSE),
    ]);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "local-deployment",
            "--name",
            "primary-renamed",
            "--yes",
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
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    let edit = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured edit request");
    let body: serde_json::Value = serde_json::from_slice(&edit.body).expect("edit request JSON");
    assert_eq!(body["deploymentID"], "local-deployment");
    assert_eq!(body["name"], "primary-renamed");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_rejects_malformed_selected_peer_before_put() {
    const MALFORMED_INFO: &str = r#"{
        "enabled":true,
        "sites":[{
            "endpoint":"https://secondary.example.test",
            "deploymentID":"deployment-2"
        }]
    }"#;
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(MALFORMED_INFO);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "deployment-2",
            "--endpoint",
            "https://new.example.test",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(1));
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_oversized_local_request_is_not_reported_as_attempted() {
    let oversized_ca = "x".repeat(rc_core::admin::MAX_SITE_REPLICATION_REQUEST_BYTES + 1);
    let info = serde_json::json!({
        "enabled": true,
        "sites": [{
            "endpoint": "https://secondary.example.test",
            "name": "secondary",
            "deploymentID": "deployment-2",
            "caCertPem": oversized_ca
        }]
    })
    .to_string();
    let info: &'static str = Box::leak(info.into_boxed_str());
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(info);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "deployment-2",
            "--name",
            "secondary-renamed",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    let payload: serde_json::Value = serde_json::from_str(&stderr).expect("JSON error");
    assert_eq!(payload["error"]["type"], "general_error");
    assert_eq!(payload["error"]["retryable"], false);
    assert!(payload["error"]["suggestion"].is_null());
    assert!(
        payload["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("exceeds"))
    );
    assert!(
        !stderr.contains("outcome may be unknown"),
        "stderr: {stderr}"
    );
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_edit_rejects_http_final_state_with_active_tls_values() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(EDIT_INFO_RESPONSE);

    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "edit",
            "myalias",
            "--site",
            "deployment-2",
            "--endpoint",
            "http://secondary.example.test",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_resync_start_requires_confirmation_before_alias_setup() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "resync",
            "start",
            "missing-alias",
            "--site",
            "secondary",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(stderr.contains("--yes"), "stderr: {stderr}");
    assert!(!stderr.contains("missing-alias"), "stderr: {stderr}");
}

#[test]
fn replicate_resync_cancel_requires_confirmation_before_alias_setup() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "resync",
            "cancel",
            "missing-alias",
            "--site",
            "secondary",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(stderr.contains("--yes"), "stderr: {stderr}");
    assert!(!stderr.contains("missing-alias"), "stderr: {stderr}");
}

#[test]
fn replicate_resync_start_sends_complete_peer_with_legacy_endpoint_fallback() {
    let (output, requests) = run_resync_command(
        "start",
        RESYNC_INFO_RESPONSE,
        "200 OK",
        RESYNC_START_RESPONSE,
        true,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/rustfs/admin/v3/site-replication/info");
    assert_eq!(requests[1].method, "PUT");
    assert_eq!(
        requests[1].target,
        "/rustfs/admin/v3/site-replication/resync/op?operation=start"
    );
    let body: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("resync request JSON");
    assert_eq!(body["endpoint"], "https://secondary.example.test");
    assert_eq!(body["endpoints"], "https://secondary.example.test");
    assert_eq!(body["deploymentID"], "deployment-2");
    assert_eq!(body["futurePeer"]["mode"], "preserved");

    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("resync output JSON");
    let operation = &payload["data"]["operations"][0];
    assert_eq!(operation["operation"], "site_replication_resync_start");
    assert_eq!(operation["state"], "succeeded");
    assert_eq!(operation["operation_id"], "resync-123");
    assert_eq!(operation["changed"], true);
    assert_eq!(operation["result"]["snapshot_kind"], "mutation_response");
    assert_eq!(operation["result"]["future"]["generation"], 7);
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    assert!(!stdout.contains("MUST-NOT-PRINT"), "stdout: {stdout}");
}

#[test]
fn replicate_resync_start_accepts_legacy_peer_without_deployment_id() {
    const LEGACY_INFO: &str = r#"{
        "enabled":true,
        "sites":[{
            "endpoints":"https://legacy.example.test",
            "name":"secondary",
            "sync":"enable",
            "futurePeer":{"mode":"preserved"}
        }]
    }"#;
    let (output, requests) =
        run_resync_command("start", LEGACY_INFO, "200 OK", RESYNC_START_RESPONSE, true);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let body: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("resync request JSON");
    assert_eq!(body["endpoint"], "https://legacy.example.test");
    assert!(body.get("deploymentID").is_none());
    assert_eq!(body["futurePeer"]["mode"], "preserved");
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("resync output JSON");
    assert_eq!(
        payload["data"]["operations"][0]["resource"],
        "https://legacy.example.test"
    );
}

#[test]
fn replicate_resync_status_is_a_persisted_snapshot_and_retains_bucket_failures() {
    const PARTIAL_STATUS: &str = r#"{
        "op":"start",
        "id":"resync-partial",
        "status":"success",
        "buckets":[
            {"bucket":"photos","status":"started","updatedAt":"2026-07-22T00:00:00Z"},
            {"bucket":"archive","status":"failed","errorDetail":"target unavailable","accessToken":"MUST-NOT-PRINT"}
        ],
        "errorDetail":"partial failure in starting site resync",
        "updatedAt":"2026-07-22T00:00:01Z",
        "secretKey":"MUST-NOT-PRINT"
    }"#;
    let (output, requests) = run_resync_command(
        "status",
        RESYNC_INFO_RESPONSE,
        "200 OK",
        PARTIAL_STATUS,
        false,
    );

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        requests[1].target,
        "/rustfs/admin/v3/site-replication/resync/op?operation=status"
    );
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("resync output JSON");
    let operation = &payload["data"]["operations"][0];
    assert_eq!(operation["state"], "unknown");
    assert_eq!(operation["changed"], false);
    assert_eq!(operation["operation_id"], "resync-partial");
    assert_eq!(
        operation["result"]["snapshot_kind"],
        "persisted_last_operation"
    );
    assert_eq!(operation["result"]["lifecycle_state"], "unknown");
    assert_eq!(operation["result"]["server_operation"], "start");
    assert_eq!(operation["result"]["server_status"], "success");
    assert_eq!(operation["result"]["buckets"][1]["bucket"], "archive");
    assert_eq!(
        operation["result"]["buckets"][1]["error_detail"],
        "target unavailable"
    );
    assert_eq!(
        operation["result"]["future"]["updatedAt"],
        "2026-07-22T00:00:01Z"
    );
    assert_eq!(
        operation["result"]["buckets"][0]["future"]["updatedAt"],
        "2026-07-22T00:00:00Z"
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    assert!(!stdout.contains("MUST-NOT-PRINT"), "stdout: {stdout}");
}

#[test]
fn replicate_resync_status_without_a_snapshot_returns_conflict() {
    let (output, requests) = run_resync_command(
        "status",
        RESYNC_INFO_RESPONSE,
        "200 OK",
        r#"{"op":"status","status":"not-found"}"#,
        false,
    );

    assert_eq!(output.status.code(), Some(6));
    assert_eq!(requests.len(), 2);
}

#[test]
fn replicate_resync_cancel_returns_success_and_reuses_server_operation_id() {
    let (output, requests) = run_resync_command(
        "cancel",
        RESYNC_INFO_RESPONSE,
        "200 OK",
        r#"{"op":"cancel","id":"resync-123","status":"success","buckets":[{"bucket":"photos","status":"canceled"}]}"#,
        true,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        requests[1].target,
        "/rustfs/admin/v3/site-replication/resync/op?operation=cancel"
    );
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("resync output JSON");
    let operation = &payload["data"]["operations"][0];
    assert_eq!(operation["operation"], "site_replication_resync_cancel");
    assert_eq!(operation["state"], "succeeded");
    assert_eq!(operation["operation_id"], "resync-123");
    assert_eq!(operation["changed"], true);
}

#[test]
fn replicate_resync_cancel_partial_failure_keeps_every_bucket_and_exits_general() {
    let (output, _) = run_resync_command(
        "cancel",
        RESYNC_INFO_RESPONSE,
        "200 OK",
        r#"{
            "op":"cancel",
            "id":"resync-123",
            "status":"success",
            "buckets":[
                {"bucket":"photos","status":"canceled"},
                {"bucket":"archive","status":"failed","errorDetail":"target unavailable"}
            ],
            "errorDetail":"partial failure in canceling site resync"
        }"#,
        true,
    );

    assert_eq!(output.status.code(), Some(1));
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("resync output JSON");
    let operation = &payload["data"]["operations"][0];
    assert_eq!(operation["state"], "failed");
    assert_eq!(operation["changed"], true);
    assert_eq!(
        operation["result"]["buckets"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(operation["result"]["buckets"][1]["bucket"], "archive");
    assert_eq!(
        operation["result"]["buckets"][1]["error_detail"],
        "target unavailable"
    );
}

#[test]
fn replicate_resync_human_output_includes_operation_id_and_top_error_detail() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", RESYNC_INFO_RESPONSE),
        (
            "200 OK",
            r#"{
                "op":"cancel",
                "id":"resync-human-123",
                "status":"failed",
                "errorDetail":"snapshot save failed"
            }"#,
        ),
    ]);
    let output = Command::new(rc_binary())
        .args([
            "admin",
            "replicate",
            "resync",
            "cancel",
            "myalias",
            "--site",
            "secondary",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    assert!(
        stdout.contains("Operation ID: resync-human-123"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("Error detail: snapshot save failed"),
        "stdout: {stdout}"
    );
    for _ in 0..2 {
        receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("captured resync request");
    }
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_resync_human_mutation_server_error_warns_against_blind_retry() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", RESYNC_INFO_RESPONSE),
        (
            "500 Internal Server Error",
            r#"{"message":"snapshot save failed"}"#,
        ),
    ]);
    let output = Command::new(rc_binary())
        .args([
            "admin",
            "replicate",
            "resync",
            "start",
            "myalias",
            "--site",
            "secondary",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(3));
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
    assert!(stderr.contains("outcome is unknown"), "stderr: {stderr}");
    assert!(stderr.contains("do not retry blindly"), "stderr: {stderr}");
    assert!(!stderr.contains("snapshot save failed"), "stderr: {stderr}");
    for _ in 0..2 {
        receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("captured resync request");
    }
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_resync_cancel_without_server_state_returns_conflict() {
    let (output, requests) = run_resync_command(
        "cancel",
        RESYNC_INFO_RESPONSE,
        "400 Bad Request",
        r#"{"Code":"InvalidRequest","Message":"no resync in progress"}"#,
        true,
    );

    assert_eq!(output.status.code(), Some(6));
    assert_eq!(requests.len(), 2);
}

#[test]
fn replicate_repair_dry_run_is_capability_gated_and_never_executes() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", REPAIR_CAPABILITY_RESPONSE),
        ("200 OK", REPAIR_PREFLIGHT_RESPONSE),
    ]);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "repair",
            "dry-run",
            "myalias",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run repair dry-run");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = (0..2)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured repair request")
        })
        .collect::<Vec<_>>();
    handle.join().expect("admin test server finished");
    assert_eq!(requests[0].target, "/rustfs/admin/v4/runtime/capabilities");
    assert_eq!(
        requests[1].target,
        "/rustfs/admin/v3/site-replication/repair"
    );
    let request: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("repair request JSON");
    assert_eq!(request, serde_json::json!({"mode":"dry-run"}));
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("repair output JSON");
    assert_eq!(
        payload["data"]["operations"][0]["result"]["preflightToken"],
        REPAIR_PREFLIGHT_TOKEN
    );
    assert_eq!(
        payload["data"]["operations"][0]["result"]["sites"]["dep-2"]["families"]["iam"]["retryEvents"],
        2
    );
}

#[test]
fn replicate_repair_execute_requires_confirmation_before_alias_or_network() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "repair",
            "execute",
            "missing",
            "--preflight-token",
            REPAIR_PREFLIGHT_TOKEN,
            "--operation-id",
            REPAIR_OPERATION_ID,
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run repair execute without confirmation");
    assert_eq!(output.status.code(), Some(2));
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("usage error JSON");
    assert_eq!(payload["error"]["type"], "usage_error");
}

#[test]
fn replicate_repair_rejects_invalid_token_before_capability_or_mutation() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "repair",
            "execute",
            "missing",
            "--preflight-token",
            "truncated",
            "--operation-id",
            REPAIR_OPERATION_ID,
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run repair execute with invalid token");
    assert_eq!(output.status.code(), Some(2));
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("validation error JSON");
    assert_eq!(payload["error"]["type"], "usage_error");
    assert!(!String::from_utf8_lossy(&output.stderr).contains(REPAIR_PREFLIGHT_TOKEN));
}

#[test]
fn replicate_repair_status_rejects_invalid_operation_id_before_alias_or_network() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "repair",
            "status",
            "missing",
            "--operation-id",
            "not-a-uuid",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .output()
        .expect("run repair status with invalid operation id");
    assert_eq!(output.status.code(), Some(2));
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("validation error JSON");
    assert_eq!(payload["error"]["type"], "usage_error");
}

#[test]
fn replicate_repair_older_server_stops_after_capability_gate() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let unsupported = r#"{
      "summary":{
        "observability":{"state":"supported"},
        "userspace_profiling":{"state":"supported"},
        "memory_sampling":{"state":"supported"},
        "platform":{"state":"supported"},
        "topology":{"state":"supported"},
        "cluster_snapshot":{"state":"supported"}
      },
      "cluster_snapshot_path":"/rustfs/admin/v4/cluster/snapshot",
      "cluster_snapshot_summary":null,
      "topology_status":{"state":"supported"}
    }"#;
    let (endpoint, receiver, handle) = start_admin_test_server(unsupported);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "repair",
            "dry-run",
            "myalias",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run unsupported repair");
    assert_eq!(output.status.code(), Some(7));
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured capability request");
    handle.join().expect("admin test server finished");
    assert_eq!(request.target, "/rustfs/admin/v4/runtime/capabilities");
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("unsupported JSON");
    assert_eq!(payload["error"]["type"], "unsupported_feature");
}

#[test]
fn replicate_repair_partial_execute_retains_all_checkpoints_and_exits_nonzero() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", REPAIR_CAPABILITY_RESPONSE),
        ("200 OK", REPAIR_PARTIAL_RESPONSE),
    ]);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "repair",
            "execute",
            "myalias",
            "--preflight-token",
            REPAIR_PREFLIGHT_TOKEN,
            "--operation-id",
            REPAIR_OPERATION_ID,
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run partial repair execute");
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty(), "partial JSON belongs on stdout");
    let requests = (0..2)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured repair request")
        })
        .collect::<Vec<_>>();
    handle.join().expect("admin test server finished");
    let request: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("repair request JSON");
    assert_eq!(request["mode"], "execute");
    assert_eq!(request["preflightToken"], REPAIR_PREFLIGHT_TOKEN);
    assert_eq!(request["operationId"], REPAIR_OPERATION_ID);
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("partial repair JSON");
    let operation = &payload["data"]["operations"][0];
    assert_eq!(operation["state"], "failed");
    assert_eq!(operation["operation_id"], REPAIR_OPERATION_ID);
    assert_eq!(
        operation["result"]["sites"]["dep-2"]["families"]["iam"]["tasks"]
            .as_array()
            .expect("all task checkpoints")
            .len(),
        2
    );
}

#[test]
fn replicate_repair_status_uses_only_the_durable_operation_id() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", REPAIR_CAPABILITY_RESPONSE),
        ("200 OK", REPAIR_PARTIAL_RESPONSE),
    ]);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "repair",
            "status",
            "myalias",
            "--operation-id",
            REPAIR_OPERATION_ID,
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run repair status");
    assert_eq!(output.status.code(), Some(1));
    let requests = (0..2)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured repair request")
        })
        .collect::<Vec<_>>();
    handle.join().expect("admin test server finished");
    assert_eq!(requests[1].method, "GET");
    assert_eq!(
        requests[1].target,
        format!(
            "/rustfs/admin/v3/site-replication/repair/status?operation-id={REPAIR_OPERATION_ID}"
        )
    );
    assert!(requests[1].body.is_empty());
}

#[test]
fn replicate_repair_same_id_retry_preserves_skip_and_retries_only_failed_task() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", REPAIR_CAPABILITY_RESPONSE),
        ("200 OK", REPAIR_PARTIAL_RESPONSE),
        ("200 OK", REPAIR_CAPABILITY_RESPONSE),
        ("200 OK", REPAIR_RETRY_SUCCESS_RESPONSE),
    ]);
    let run = || {
        Command::new(rc_binary())
            .args([
                "--json",
                "admin",
                "replicate",
                "repair",
                "execute",
                "myalias",
                "--preflight-token",
                REPAIR_PREFLIGHT_TOKEN,
                "--operation-id",
                REPAIR_OPERATION_ID,
                "--yes",
            ])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias(&endpoint))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run repair execute")
    };

    let partial = run();
    let retried = run();
    assert_eq!(partial.status.code(), Some(1));
    assert!(retried.status.success());
    let requests = (0..4)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured retry lifecycle request")
        })
        .collect::<Vec<_>>();
    handle.join().expect("admin test server finished");
    for request in [&requests[1], &requests[3]] {
        let body: serde_json::Value = serde_json::from_slice(&request.body).expect("execute JSON");
        assert_eq!(body["operationId"], REPAIR_OPERATION_ID);
        assert_eq!(body["preflightToken"], REPAIR_PREFLIGHT_TOKEN);
    }
    let payload: serde_json::Value =
        serde_json::from_slice(&retried.stdout).expect("retry success JSON");
    let family = &payload["data"]["operations"][0]["result"]["sites"]["dep-2"]["families"]["iam"];
    assert_eq!(family["tasks"][0]["status"], "skipped");
    assert_eq!(family["tasks"][1]["status"], "succeeded");
    assert_eq!(family["retryEvents"], 2);
}

#[test]
fn replicate_repair_running_status_remains_authoritative() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", REPAIR_CAPABILITY_RESPONSE),
        ("200 OK", REPAIR_RUNNING_RESPONSE),
    ]);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "repair",
            "status",
            "myalias",
            "--operation-id",
            REPAIR_OPERATION_ID,
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run repair running status");
    assert!(output.status.success());
    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("running status JSON");
    assert_eq!(payload["data"]["operations"][0]["state"], "running");
    assert_eq!(
        payload["data"]["operations"][0]["result"]["status"],
        "running"
    );
    for _ in 0..2 {
        receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("captured status lifecycle request");
    }
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_resync_start_rejects_self_before_mutation() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let listener_response = r#"{
        "enabled":true,
        "sites":[{
            "endpoint":"SELF_ENDPOINT",
            "name":"self",
            "deploymentID":"local-deployment"
        }]
    }"#;
    let (endpoint, receiver, handle) =
        start_admin_test_server_with_endpoint_response(listener_response);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "resync",
            "start",
            "myalias",
            "--site",
            "self",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(6));
    receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_resync_mutations_reject_local_site_on_split_endpoints() {
    let legacy_info = r#"{
        "enabled":true,
        "sites":[{"endpoints":"https://LOCAL-DATA.example.test:9000/","name":"self"}]
    }"#;
    let named_info = r#"{
        "enabled":true,
        "name":"self",
        "sites":[
            {"endpoint":"https://registered-data.example.test","name":"self","deploymentID":"local-deployment"},
            {"endpoint":"https://remote-data.example.test","name":"remote","deploymentID":"remote-deployment"}
        ]
    }"#;
    for (operation, selector, info) in [
        ("start", "self", legacy_info),
        ("cancel", "local-deployment", named_info),
    ] {
        let config_dir = tempfile::tempdir().expect("create config dir");
        let (endpoint, receiver, handle) = start_admin_test_server(info);
        let output = Command::new(rc_binary())
            .args([
                "--json",
                "admin",
                "replicate",
                "resync",
                operation,
                "myalias",
                "--site",
                selector,
                "--yes",
            ])
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_myalias", rc_host_alias(RESYNC_DATA_ENDPOINT))
            .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
            .output()
            .expect("run rc command");

        assert_eq!(output.status.code(), Some(6));
        let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");
        assert!(stderr.contains("Cannot resync a site replication peer to itself"));
        let request = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("captured info request");
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/rustfs/admin/v3/site-replication/info");
        handle.join().expect("admin test server finished");
    }
}

#[test]
fn replicate_resync_status_leaves_local_selection_to_the_server() {
    let local_info = r#"{
        "enabled":true,
        "name":"secondary",
        "sites":[{"endpoint":"http://local-data.example.test:9000","name":"secondary","deploymentID":"local-deployment"}]
    }"#;
    let (output, requests) = run_resync_command(
        "status",
        local_info,
        "200 OK",
        r#"{"op":"start","id":"resync-123","status":"success"}"#,
        false,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        requests[1].target,
        "/rustfs/admin/v3/site-replication/resync/op?operation=status"
    );
    let body: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("resync request JSON");
    assert_eq!(body["deploymentID"], "local-deployment");
    assert_eq!(body["endpoint"], RESYNC_DATA_ENDPOINT);
}

#[test]
fn replicate_resync_start_returns_not_found_without_a_put() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(RESYNC_INFO_RESPONSE);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "resync",
            "start",
            "myalias",
            "--site",
            "missing",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(5));
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    assert_eq!(request.method, "GET");
    handle.join().expect("admin test server finished");
}

#[test]
fn replicate_resync_cancel_rejects_an_ambiguous_exact_name_without_a_put() {
    const AMBIGUOUS_INFO: &str = r#"{
        "enabled":true,
        "sites":[
            {"endpoint":"https://one.example.test","name":"secondary","deploymentID":"deployment-1"},
            {"endpoint":"https://two.example.test","name":"secondary","deploymentID":"deployment-2"}
        ]
    }"#;
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(AMBIGUOUS_INFO);
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "replicate",
            "resync",
            "cancel",
            "myalias",
            "--site",
            "secondary",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(6));
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured info request");
    assert_eq!(request.method, "GET");
    handle.join().expect("admin test server finished");
}
