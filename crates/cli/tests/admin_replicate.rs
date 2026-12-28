#![cfg(not(windows))]
mod admin_support;
use admin_support::{
    CapturedAdminRequest, rc_binary, rc_host_alias, start_admin_sequence_test_server,
    start_admin_test_server, start_routed_test_server,
};
use serde_json::{Value, json};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const REPAIR_OPERATION_ID: &str = "550e8400-e29b-41d4-a716-446655440000";
const REPAIR_PREFLIGHT_TOKEN: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGH012345678";
const RESOURCE: &str = "siteReplication";
const DONE: &str = r#"{"name":"operations/add","done":true,"metadata":{"state":"SUCCEEDED"}}"#;
const TOPOLOGY: &str = r#"{"name":"siteReplication","enabled":true,"localSite":"replicationSites/primary","etag":"\"rev1\"","sites":[{"name":"replicationSites/primary","displayName":"primary","s3Endpoint":"https://primary.example.test","etag":"\"site1\""},{"name":"replicationSites/secondary","displayName":"secondary","s3Endpoint":"https://secondary.example.test","etag":"\"site2\""}]}"#;
const JOB: &str = r#"{"name":"siteResyncs/job","site":"replicationSites/secondary","etag":"\"job1\"","progress":{"state":"RUNNING","completed":"1","total":"3"},"pendingBuckets":"2","runningBuckets":"1","failedBuckets":"0","canceledBuckets":"0","replicatedObjects":"1","replicatedBytes":"1024","failedObjects":"0","failedBytes":"0","buckets":[]}"#;

fn value(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}
fn body(r: &CapturedAdminRequest) -> Value {
    serde_json::from_slice(&r.body).unwrap()
}
fn check(r: &CapturedAdminRequest, method: &str, path: &str) {
    assert_eq!(r.method, method);
    assert_eq!(r.target, format!("/rustfs/admin/v5/{path}"));
    assert!(
        r.headers
            .to_ascii_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
}
fn execute(
    json: bool,
    args: &[&str],
    steps: Vec<(&'static str, Value)>,
    code: i32,
) -> (String, Vec<CapturedAdminRequest>) {
    let dir = tempfile::tempdir().unwrap();
    let n = steps.len();
    let index = AtomicUsize::new(0);
    let (admin, rx) =
        start_routed_test_server(
            move |_| match steps.get(index.fetch_add(1, Ordering::SeqCst)) {
                Some((status, response)) => (*status, response.to_string()),
                None => ("500 Internal Server Error", String::new()),
            },
        );
    let mut cmd = Command::new(rc_binary());
    if json {
        cmd.arg("--json");
    }
    let out = cmd
        .args(["admin", "replicate"])
        .args(args)
        .env("RC_CONFIG_DIR", dir.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", admin)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .output()
        .unwrap();
    let requests = rx.try_iter().collect::<Vec<_>>();
    let stderr = String::from_utf8(out.stderr).unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?} {stderr} {stdout}");
    assert_eq!(requests.len(), n, "{args:?} {stderr} {stdout}");
    for r in &requests {
        assert!(r.target.starts_with("/rustfs/admin/v5/"));
        assert!(r.headers.contains("AWS4-HMAC-SHA256"));
    }
    let text = format!("{stdout}{stderr}");
    assert!(!text.contains("MUST-NOT-ECHO"));
    (if stdout.is_empty() { stderr } else { stdout }, requests)
}
fn ok(s: &str) -> (&'static str, Value) {
    ("200 OK", value(s))
}
fn topology() -> (&'static str, Value) {
    ok(TOPOLOGY)
}
fn success(args: &[&str], steps: Vec<(&'static str, Value)>) -> (Value, Vec<CapturedAdminRequest>) {
    let (stdout, requests) = execute(true, args, steps, 0);
    (value(&stdout), requests)
}
#[test]
fn replicate_info_dispatches_to_site_replication_info() {
    let (v, r) = success(&["info", "myalias"], vec![topology()]);
    check(&r[0], "GET", RESOURCE);
    assert_eq!(v["sites"][1]["displayName"], "secondary");
    assert_eq!(v["enabled"], true);
}
#[test]
fn replicate_info_human_output_lists_sites() {
    let (text, _) = execute(false, &["info", "myalias"], vec![topology()], 0);
    assert!(text.contains("primary") && text.contains("https://secondary.example.test"));
}
#[test]
fn replicate_info_json_uses_safe_projection() {
    let mut data = value(TOPOLOGY);
    data["serviceAccountAccessKey"] = "MUST-NOT-ECHO".into();
    data["sites"][1]["futurePeer"] = json!({"sessionToken":"MUST-NOT-ECHO"});
    let (v, _) = success(&["info", "myalias"], vec![("200 OK", data)]);
    assert_eq!(v["sites"][1]["name"], "replicationSites/secondary");
    assert!(v["sites"][1].get("futurePeer").is_none());
}
#[test]
fn replicate_status_collects_all_drift_pages() {
    let (v, r) = success(
        &["status", "myalias"],
        vec![
            (
                "200 OK",
                json!({"name":"siteReplication/status","state":"READY","drift":[{"reason":"ONE"}],"nextPageToken":"a+b"}),
            ),
            (
                "200 OK",
                json!({"name":"siteReplication/status","state":"READY","drift":[{"reason":"TWO"}]}),
            ),
        ],
    );
    check(&r[0], "GET", "siteReplication/status");
    check(&r[1], "GET", "siteReplication/status?pageToken=a%2Bb");
    assert_eq!(v["drift"].as_array().unwrap().len(), 2);
}
#[test]
fn replicate_status_uses_the_same_v5_report_for_sections() {
    let (v, r) = success(
        &["status", "myalias", "--buckets", "--metrics"],
        vec![(
            "200 OK",
            json!({"name":"siteReplication/status","state":"READY","drift":[]}),
        )],
    );
    check(&r[0], "GET", "siteReplication/status");
    assert_eq!(v["state"], "READY");
}
#[test]
fn replicate_status_forwards_v5_exact_filter_flags_across_pages() {
    let (v, r) = success(
        &[
            "status",
            "myalias",
            "--site",
            "replicationSites/west",
            "--bucket",
            "photos",
            "--policy",
            "read+only",
            "--user",
            "alice",
            "--group",
            "ops",
        ],
        vec![
            (
                "200 OK",
                json!({"name":"siteReplication/status","state":"DRIFT","drift":[{"reason":"ONE"}],"nextPageToken":"p/2"}),
            ),
            (
                "200 OK",
                json!({"name":"siteReplication/status","state":"DRIFT","drift":[{"reason":"TWO"}]}),
            ),
        ],
    );
    check(
        &r[0],
        "GET",
        "siteReplication/status?site=replicationSites%2Fwest&bucket=photos&policy=read%2Bonly&user=alice&group=ops",
    );
    check(
        &r[1],
        "GET",
        "siteReplication/status?site=replicationSites%2Fwest&bucket=photos&policy=read%2Bonly&user=alice&group=ops&pageToken=p%2F2",
    );
    assert_eq!(v["drift"].as_array().unwrap().len(), 2);
}

const SITE_A_ID: &str = "550e8400-e29b-41d4-a716-446655440001";
const SITE_B_ID: &str = "550e8400-e29b-41d4-a716-446655440002";
const SITE_A_METAINFO: &str = r#"{"deploymentId":"550e8400-e29b-41d4-a716-446655440001"}"#;
const SITE_B_METAINFO: &str = r#"{"deploymentId":"550e8400-e29b-41d4-a716-446655440002"}"#;
const SITE_A_REGISTRATION: &str =
    r#"{"deploymentId":"550e8400-e29b-41d4-a716-446655440001","revision":1}"#;
const SITE_B_REGISTRATION: &str =
    r#"{"deploymentId":"550e8400-e29b-41d4-a716-446655440002","revision":1}"#;
const REGISTRATION_NOT_FOUND: &str = r#"{"code":"NoSuchKey"}"#;
const SITE_B_TOPOLOGY: &str = r#"{"name":"siteReplication","enabled":true,"etag":"\"e1\"","sites":[{"name":"replicationSites/550e8400-e29b-41d4-a716-446655440002","displayName":"siteb","s3Endpoint":"http://site-b-data.example.test:9100","etag":"\"e2\""}]}"#;
const SITE_A_DATA: &str = "http://site-a-data.example.test:9100";
const SITE_B_DATA: &str = "http://site-b-data.example.test:9100";

fn add_sites(result: &'static str, code: i32) {
    let dir = tempfile::tempdir().unwrap();
    let (endpoint, requests, handle) =
        start_admin_sequence_test_server(vec![("200 OK", TOPOLOGY), ("200 OK", result)]);
    let output = Command::new(rc_binary())
        .args(["--json", "admin", "replicate", "add", "sitea", "siteb"])
        .env("RC_CONFIG_DIR", dir.path())
        .env("RC_HOST_sitea", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_sitea", &endpoint)
        .env("RC_HOST_siteb", rc_host_alias("http://127.0.0.1:2"))
        .env("RC_ADMIN_ENDPOINT_siteb", "http://127.0.0.1:2")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let req = requests.try_iter().collect::<Vec<_>>();
    assert_eq!(req.len(), 2);
    check(&req[0], "GET", RESOURCE);
    check(&req[1], "POST", "siteReplication:addSites");
    let b = body(&req[1]);
    assert_eq!(b["sites"][0]["displayName"], "sitea");
    assert_eq!(b["sites"][1]["displayName"], "siteb");
    assert!(b["sites"][1]["credentials"]["secretKey"].is_string());
    assert_eq!(b["etag"], "\"rev1\"");
    assert!(b["requestId"].is_string());
    handle.join().unwrap();
}
#[test]
fn replicate_add_dispatches_with_resolved_alias_sites() {
    add_sites(DONE, 0);
}
#[test]
fn replicate_add_does_not_report_success_for_incomplete_initial_sync() {
    add_sites(
        r#"{"name":"operations/add","done":true,"metadata":{"state":"PARTIAL"},"response":{"failed":"1"}}"#,
        1,
    );
}
#[test]
fn replicate_add_registers_both_origins_at_every_site_before_add() {
    check_split_site_add(&[]);
}
#[test]
fn replicate_add_enables_expiry_with_the_fresh_revision() {
    check_split_site_add(&["--replicate-ilm-expiry"]);
}
fn check_split_site_add(flags: &[&str]) {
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
    site_a_responses.extend([("200 OK", TOPOLOGY), ("200 OK", DONE)]);
    if !flags.is_empty() {
        site_a_responses.extend([("200 OK", SITE_B_TOPOLOGY), ("200 OK", SITE_B_TOPOLOGY)]);
    }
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
        assert_eq!(identity.target, "/rustfs/admin/v5/cluster");
        let mut reads = [
            receiver.recv().expect("first binding lookup"),
            receiver.recv().expect("second binding lookup"),
        ];
        reads.sort_by(|left, right| left.target.cmp(&right.target));
        for (lookup, id) in reads.into_iter().zip([SITE_A_ID, SITE_B_ID]) {
            assert_eq!(lookup.method, "GET");
            assert_eq!(
                lookup.target,
                format!("/rustfs/admin/v5/siteReplication/adminEndpoint?deploymentId={id}")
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
                "/rustfs/admin/v5/siteReplication/adminEndpoint"
            );
            let payload: serde_json::Value =
                serde_json::from_slice(&registration.body).expect("registration JSON");
            assert_eq!(payload["expectedDeploymentId"], id);
            assert_eq!(payload["expectedRevision"], 0);
            assert_eq!(payload["dataEndpoint"], data);
            assert_eq!(payload["adminEndpoint"], admin.as_str());
        }
    }
    let rest = a_requests.try_iter().collect::<Vec<_>>();
    assert_eq!(rest.len(), if flags.is_empty() { 2 } else { 4 });
    check(&rest[0], "GET", RESOURCE);
    check(&rest[1], "POST", "siteReplication:addSites");
    let peers = body(&rest[1]);
    for (i, (data, admin)) in [(SITE_A_DATA, site_a), (SITE_B_DATA, site_b)]
        .into_iter()
        .enumerate()
    {
        assert_eq!(peers["sites"][i]["s3Endpoint"], data);
        assert_eq!(peers["sites"][i]["adminEndpoint"], admin);
    }
    if !flags.is_empty() {
        check(&rest[2], "GET", RESOURCE);
        check(
            &rest[3],
            "PATCH",
            "siteReplication?updateMask=replicateIlmExpiry",
        );
        assert_eq!(
            body(&rest[3]),
            json!({"name":"siteReplication","replicateIlmExpiry":true,"etag":"\"e1\""})
        );
    }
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
            "/rustfs/admin/v5/siteReplication/adminEndpoint"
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
    assert!(
        payload["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--yes")
    );
}
#[test]
fn replicate_repair_rejects_legacy_tokens_before_capability_or_mutation() {
    for token in ["truncated", REPAIR_PREFLIGHT_TOKEN] {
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
                token,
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
        assert_eq!(payload["details"]["type"], "usage_error");
        assert!(
            payload["error"]
                .as_str()
                .unwrap()
                .contains("preflight tokens")
        );
        assert!(!String::from_utf8_lossy(&output.stderr).contains(token));
    }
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
fn replicate_remove_all_validates_then_applies_the_exact_plan() {
    let (v, r) = success(
        &["remove", "myalias", "--all"],
        vec![
            topology(),
            (
                "200 OK",
                json!({"name":"operations/preview","done":true,"metadata":{"state":"SUCCEEDED"},"response":{"planId":"plan"}}),
            ),
            ok(DONE),
        ],
    );
    assert_eq!(v["done"], true);
    check(&r[0], "GET", RESOURCE);
    for req in &r[1..] {
        check(req, "POST", "siteReplication:removeSites");
    }
    let mut expected = json!({"etag":"\"rev1\"","sites":["replicationSites/primary","replicationSites/secondary"],"validateOnly":true});
    assert_eq!(body(&r[1]), expected);
    expected["validateOnly"] = false.into();
    expected["planId"] = "plan".into();
    let mut actual = body(&r[2]);
    let request_id = actual.as_object_mut().unwrap().remove("requestId").unwrap();
    assert_eq!(request_id.as_str().unwrap().len(), 36);
    assert_eq!(actual, expected);
}
#[test]
fn replicate_force_remove_does_not_emit_retired_mutations() {
    let (text, _) = execute(
        true,
        &[
            "remove",
            "myalias",
            "--site",
            "secondary",
            "--force",
            "--yes",
        ],
        vec![],
        2,
    );
    assert!(text.contains("Forced retirement"));
}
#[test]
fn replicate_remove_refuses_to_apply_without_a_valid_preview() {
    execute(
        true,
        &["remove", "myalias", "--site", "secondary"],
        vec![topology(), ("404 Not Found", json!({}))],
        5,
    );
}
#[test]
fn replicate_remove_never_replays_an_unconfirmed_write() {
    let (_, r) = execute(
        true,
        &["remove", "myalias", "--site", "secondary"],
        vec![
            topology(),
            (
                "200 OK",
                json!({"name":"operations/preview","done":true,"metadata":{"state":"SUCCEEDED"},"response":{"planId":"plan"}}),
            ),
            (
                "500 Internal Server Error",
                json!({"message":"MUST-NOT-ECHO"}),
            ),
        ],
        3,
    );
    assert_eq!(body(&r[2])["sites"], json!(["replicationSites/secondary"]));
    assert!(body(&r[2])["requestId"].is_string());
}
fn edit(
    selector: &str,
    flags: &[&str],
    steps: Vec<(&'static str, Value)>,
    code: i32,
) -> (String, Vec<CapturedAdminRequest>) {
    let mut args = vec!["edit", "myalias", "--site", selector, "--yes"];
    args.extend(flags);
    execute(true, &args, steps, code)
}
#[test]
fn replicate_edit_only_writes_fields_in_the_mask() {
    let (text, r) = edit(
        "secondary",
        &["--endpoint", "https://new.example.test"],
        vec![
            topology(),
            (
                "200 OK",
                json!({"name":"replicationSites/secondary","etag":"\"e3\""}),
            ),
        ],
        0,
    );
    assert_eq!(value(&text)["data"]["operations"][0]["changed"], true);
    check(
        &r[1],
        "PATCH",
        "replicationSites/secondary?updateMask=displayName%2Cs3Endpoint",
    );
    assert_eq!(
        body(&r[1]),
        json!({"name":"replicationSites/secondary","s3Endpoint":"https://new.example.test","displayName":"secondary","etag":"\"site2\""})
    );
}
#[test]
fn replicate_edit_maps_typed_state_change_to_conflict_exit_code() {
    let (_, r) = edit(
        "secondary",
        &["--name", "new-site"],
        vec![
            topology(),
            (
                "412 Precondition Failed",
                json!({"message":"MUST-NOT-ECHO"}),
            ),
        ],
        6,
    );
    assert_eq!(body(&r[1])["etag"], "\"site2\"");
}
#[test]
fn replicate_edit_rejects_unregistered_tls_settings() {
    for flag in ["--skip-tls-verify", "--verify-tls", "--clear-ca-cert"] {
        edit("secondary", &[flag], vec![], 2);
    }
}
#[test]
fn replicate_edit_reports_not_found_for_non_exact_site() {
    edit("second", &["--name", "other"], vec![topology()], 5);
}
#[test]
fn replicate_edit_rejects_no_effective_change_as_usage() {
    edit("secondary", &["--name", "secondary"], vec![topology()], 2);
}
#[test]
fn replicate_edit_rejects_ca_whitespace_only_change_without_patch() {
    let cert = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(
        cert.path(),
        format!("\n{}\n", include_str!("../../core/src/admin/test_ca.pem")),
    )
    .unwrap();
    edit(
        "secondary",
        &["--ca-cert", cert.path().to_str().unwrap()],
        vec![],
        2,
    );
}
#[test]
fn replicate_edit_reports_ambiguous_exact_name_as_conflict() {
    let mut data = value(TOPOLOGY);
    data["sites"][0]["displayName"] = "duplicate".into();
    data["sites"][1]["displayName"] = "duplicate".into();
    edit("duplicate", &["--name", "other"], vec![("200 OK", data)], 6);
}
#[test]
fn replicate_edit_renames_local_deployment_by_id() {
    let (_, r) = edit(
        "primary",
        &["--name", "other"],
        vec![
            topology(),
            (
                "200 OK",
                json!({"name":"replicationSites/primary","etag":"\"e3\""}),
            ),
        ],
        0,
    );
    assert_eq!(body(&r[1])["name"], "replicationSites/primary");
    assert_eq!(body(&r[1])["displayName"], "other");
}
#[test]
fn replicate_edit_rejects_malformed_selected_peer_before_patch() {
    let mut bad = value(TOPOLOGY);
    bad["sites"][1]["etag"] = Value::Null;
    edit("secondary", &["--name", "other"], vec![("200 OK", bad)], 1);
}
#[test]
fn replicate_edit_rejects_oversized_certificate_before_network() {
    let cert = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(cert.path(), vec![b'x'; 1024 * 1024 + 1]).unwrap();
    edit(
        "secondary",
        &["--ca-cert", cert.path().to_str().unwrap()],
        vec![],
        2,
    );
}
#[test]
fn replicate_edit_rejects_http_final_state_with_active_tls_values() {
    edit(
        "secondary",
        &["--endpoint", "http://new.example.test", "--skip-tls-verify"],
        vec![],
        2,
    );
}
fn resync(
    action: &str,
    selector: &str,
    steps: Vec<(&'static str, Value)>,
    code: i32,
) -> (String, Vec<CapturedAdminRequest>) {
    let mut args = vec!["resync", action, "myalias", "--site", selector];
    if action != "status" {
        args.push("--yes");
    }
    execute(true, &args, steps, code)
}
#[test]
fn replicate_resync_start_sends_the_selected_site_resource() {
    let (out, r) = resync("start", "secondary", vec![topology(), ok(JOB)], 0);
    check(&r[0], "GET", RESOURCE);
    check(&r[1], "POST", "siteResyncs");
    assert_eq!(body(&r[1]), json!({"site":"replicationSites/secondary"}));
    assert_eq!(value(&out)["name"], "siteResyncs/job");
}
#[test]
fn replicate_resync_start_rejects_a_peer_without_an_identity() {
    let mut sites = value(TOPOLOGY);
    sites["sites"][1].as_object_mut().unwrap().remove("name");
    resync("start", "secondary", vec![("200 OK", sites)], 1);
}
fn failed_job() -> Value {
    let mut job = value(JOB);
    job["progress"]["state"] = "FAILED".into();
    job["failedBuckets"] = "1".into();
    job["buckets"] = json!([{"bucket":"logs","state":"FAILED","reason":"REPLICATION_FAILED","replicatedObjects":"0","replicatedBytes":"0","failedObjects":"1","failedBytes":"123"}]);
    job
}
#[test]
fn replicate_resync_status_is_a_persisted_snapshot_and_retains_bucket_failures() {
    let (out, r) = resync("status", "job", vec![("200 OK", failed_job())], 1);
    check(&r[0], "GET", "siteResyncs/job");
    assert_eq!(value(&out)["buckets"][0]["failedBytes"], "123");
    assert_eq!(value(&out)["buckets"][0]["reason"], "REPLICATION_FAILED");
}
#[test]
fn replicate_resync_status_without_a_snapshot_returns_not_found() {
    let (_, r) = resync("status", "job", vec![("404 Not Found", json!({}))], 5);
    check(&r[0], "GET", "siteResyncs/job");
}
#[test]
fn replicate_resync_cancel_returns_success_and_reuses_server_operation_id() {
    let mut job = value(JOB);
    job["progress"]["state"] = "CANCELLED".into();
    let (out, r) = resync("cancel", "job", vec![ok(JOB), ("200 OK", job)], 0);
    check(&r[0], "GET", "siteResyncs/job");
    check(&r[1], "POST", "siteResyncs/job:cancel");
    assert_eq!(body(&r[1]), json!({"etag":"\"job1\""}));
    assert_eq!(value(&out)["name"], "siteResyncs/job");
    assert_eq!(value(&out)["progress"]["state"], "CANCELLED");
}
#[test]
fn replicate_resync_cancel_partial_failure_keeps_every_bucket_and_exits_general() {
    let mut first = failed_job();
    first["nextPageToken"] = "next+".into();
    let mut next = failed_job();
    next["buckets"][0]["bucket"] = "media".into();
    let (out, r) = resync(
        "cancel",
        "job",
        vec![ok(JOB), ("200 OK", first), ("200 OK", next)],
        1,
    );
    check(&r[2], "GET", "siteResyncs/job?pageToken=next%2B");
    assert_eq!(value(&out)["buckets"].as_array().unwrap().len(), 2);
    assert_eq!(value(&out)["buckets"][1]["bucket"], "media");
}
#[test]
fn replicate_resync_human_output_includes_operation_id_and_error_detail() {
    let (out, _) = execute(
        false,
        &["resync", "status", "myalias", "--site", "job"],
        vec![("200 OK", failed_job())],
        1,
    );
    assert!(out.contains("siteResyncs/job"));
    assert!(out.contains("REPLICATION_FAILED"));
}
#[test]
fn replicate_resync_human_mutation_server_error_warns_against_blind_retry() {
    let (out, _) = execute(
        false,
        &["resync", "start", "myalias", "--site", "secondary", "--yes"],
        vec![
            topology(),
            (
                "500 Internal Server Error",
                json!({"error":"MUST-NOT-ECHO"}),
            ),
        ],
        3,
    );
    assert!(out.contains("outcome is unknown"));
}
#[test]
fn replicate_resync_cancel_without_server_state_returns_conflict() {
    let (_, r) = resync(
        "cancel",
        "job",
        vec![ok(JOB), ("409 Conflict", json!({}))],
        6,
    );
    check(&r[1], "POST", "siteResyncs/job:cancel");
}
#[test]
fn replicate_resync_start_rejects_self_before_mutation() {
    let (_, r) = resync("start", "primary", vec![topology()], 2);
    check(&r[0], "GET", RESOURCE);
}
#[test]
fn replicate_resync_on_split_endpoints_uses_resource_identity_for_local_site() {
    let mut current = value(TOPOLOGY);
    current["sites"][0]["displayName"] = "other-name".into();
    resync("start", "other-name", vec![("200 OK", current)], 2);
}
#[test]
fn replicate_resync_status_selects_the_exact_job_without_topology_discovery() {
    let (_, r) = resync("status", "siteResyncs/job", vec![ok(JOB)], 0);
    check(&r[0], "GET", "siteResyncs/job");
}
#[test]
fn replicate_resync_start_returns_not_found_without_a_post() {
    resync("start", "unknown", vec![topology()], 5);
}
#[test]
fn replicate_resync_start_rejects_an_ambiguous_exact_name_before_mutation() {
    let mut current = value(TOPOLOGY);
    current["sites"][0]["displayName"] = "secondary".into();
    resync("start", "secondary", vec![("200 OK", current)], 6);
}
fn repair(
    action: &str,
    steps: Vec<(&'static str, Value)>,
    code: i32,
) -> (String, Vec<CapturedAdminRequest>) {
    let mut args = vec!["repair", action, "myalias"];
    if action != "dry-run" {
        args.extend(["--operation-id", REPAIR_OPERATION_ID]);
    }
    if action == "execute" {
        args.push("--yes");
    }
    let (out, r) = execute(true, &args, steps, code);
    if action == "status" {
        check(
            &r[0],
            "GET",
            &format!("operations/repair-site-replication-{REPAIR_OPERATION_ID}"),
        );
    } else {
        check(&r[0], "GET", "siteReplication?view=HEALTH");
        if r.len() > 1 {
            check(&r[1], "POST", "siteReplication:repair");
            let b = body(&r[1]);
            assert_eq!(b["sites"], json!(["replicationSites/secondary"]));
            assert_eq!(b["validateOnly"], action == "dry-run");
            assert!(b.get("preflightToken").is_none());
            if action == "execute" {
                assert_eq!(b["requestId"], REPAIR_OPERATION_ID);
            } else {
                assert!(b.get("requestId").is_none());
            }
        }
    }
    (out, r)
}
fn operation(state: &str) -> (&'static str, Value) {
    (
        "200 OK",
        json!({"name":format!("operations/repair-site-replication-{REPAIR_OPERATION_ID}"),"done":state!="RUNNING","metadata":{"state":state,"target":"siteReplication","resultsAvailable":true,"cancelable":false}}),
    )
}
#[test]
fn replicate_repair_dry_run_does_not_execute() {
    let (out, _) = repair("dry-run", vec![topology(), operation("SUCCEEDED")], 0);
    assert_eq!(value(&out)["done"], true);
}
#[test]
fn replicate_repair_stops_if_health_is_unavailable() {
    repair(
        "dry-run",
        vec![("403 Forbidden", json!({"message":"MUST-NOT-ECHO"}))],
        4,
    );
}
#[test]
fn replicate_repair_partial_execute_retains_the_operation_id_and_exits_nonzero() {
    let (out, _) = repair("execute", vec![topology(), operation("PARTIAL")], 1);
    assert!(out.contains(REPAIR_OPERATION_ID), "{out}");
}
#[test]
fn replicate_repair_status_uses_only_the_durable_operation_id() {
    let (out, _) = repair("status", vec![operation("PARTIAL")], 1);
    assert_eq!(value(&out)["metadata"]["state"], "PARTIAL");
}
#[test]
fn replicate_repair_same_id_resume_sends_the_same_exact_scope() {
    let (_, first) = repair("execute", vec![topology(), operation("SUCCEEDED")], 0);
    let (_, second) = repair("execute", vec![topology(), operation("SUCCEEDED")], 0);
    assert_eq!(body(&first[1]), body(&second[1]));
}
#[test]
fn replicate_repair_running_status_remains_authoritative() {
    let (out, _) = repair("status", vec![operation("RUNNING")], 0);
    assert_eq!(value(&out)["done"], false);
    assert_eq!(value(&out)["metadata"]["state"], "RUNNING");
}

#[test]
fn replicate_status_human_output_reports_v5_peer_health_and_drift() {
    for state in ["HEALTHY", "DRIFT", "DEGRADED"] {
        let mut report = json!({
            "name":"siteReplication/status","state":state,
            "sampleTime":"2026-01-01T00:00:00Z",
            "peers":[{"site":"replicationSites/east","state":"REACHABLE"}],
            "drift":[],"unreachable":[]
        });
        if state == "DEGRADED" {
            report["peers"].as_array_mut().unwrap().push(json!({"site":"replicationSites/west","state":"UNREACHABLE","lastError":{"field":"site","reason":"PEER_UNREACHABLE"}}));
            report["unreachable"] = json!(["replicationSites/west"]);
        }
        if state == "DRIFT" {
            report["drift"] = json!([{"field":"users/alice","reason":"USER_MISMATCH"}]);
        }
        let (text, requests) = execute(false, &["status", "myalias"], vec![("200 OK", report)], 0);
        check(&requests[0], "GET", "siteReplication/status");
        assert!(text.contains(state), "{text}");
        assert!(!text.contains("not configured"), "{text}");
        assert!(
            text.contains("replicationSites/east") && text.contains("REACHABLE"),
            "{text}"
        );
        if state == "DEGRADED" {
            assert!(
                text.contains("replicationSites/west") && text.contains("UNREACHABLE"),
                "{text}"
            );
        }
        if state == "DRIFT" {
            assert!(
                text.contains("users/alice") && text.contains("USER_MISMATCH"),
                "{text}"
            );
        }
    }
    let (text, _) = execute(
        false,
        &["status", "myalias"],
        vec![(
            "200 OK",
            json!({"name":"siteReplication/status","state":"DISABLED"}),
        )],
        0,
    );
    assert!(text.contains("not configured"), "{text}");
}

#[test]
fn replicate_status_human_sections_use_only_returned_v5_metrics_and_selected_drift() {
    let report = json!({
        "name":"siteReplication/status","state":"DRIFT","unreachable":[],
        "peers":[
            {"site":"replicationSites/east","state":"REACHABLE","queue":{"pendingCount":"2","failedCount":"1"},"credentials":"MUST-NOT-ECHO"},
            {"site":"replicationSites/west","state":"REACHABLE"}
        ],
        "drift":[{"field":"users/alice","reason":"USER_MISMATCH"},{"field":"buckets/photos","reason":"BUCKET_MISMATCH"}]
    });
    let args = &["status", "myalias", "--buckets", "--metrics"];
    let (text, requests) = execute(false, args, vec![("200 OK", report.clone())], 0);
    check(&requests[0], "GET", "siteReplication/status");
    assert!(
        text.contains("buckets/photos") && !text.contains("users/alice"),
        "{text}"
    );
    assert!(
        text.contains("pending=2") && text.contains("failed=1"),
        "{text}"
    );
    assert_eq!(text.matches("pending=").count(), 1, "{text}");
    assert_eq!(text.matches("failed=").count(), 1, "{text}");
    let (text, _) = execute(
        false,
        &["status", "myalias", "--users"],
        vec![("200 OK", report.clone())],
        0,
    );
    assert!(
        text.contains("users/alice") && !text.contains("buckets/photos"),
        "{text}"
    );
    assert!(!text.contains("pending="), "{text}");
    let mut no_metrics = report;
    no_metrics["peers"][0]
        .as_object_mut()
        .unwrap()
        .remove("queue");
    let (text, _) = execute(
        false,
        &["status", "myalias", "--metrics"],
        vec![("200 OK", no_metrics)],
        0,
    );
    assert!(
        !text.contains("pending=") && !text.contains("failed="),
        "{text}"
    );
    assert!(
        !text.contains("users/alice") && !text.contains("buckets/photos"),
        "{text}"
    );
}
