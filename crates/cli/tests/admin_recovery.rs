#![cfg(not(windows))]

mod admin_support;

use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

use admin_support::{
    CapturedAdminRequest, rc_binary, rc_host_alias, start_admin_binary_sequence_test_server,
    start_admin_response_test_server, start_routed_test_server,
};
use jsonschema::Validator;
use serde_json::{Value, json};

const ID: &str = "11111111-1111-4111-8111-111111111111";
const INCARNATION: &str = "22222222-2222-4222-8222-222222222222";
const NODE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const REQUEST_ID: &str = "33333333-3333-4333-8333-333333333333";
const DEPLOYMENT: &str = "44444444-4444-4444-8444-444444444444";
const DEPLOYMENT_RESPONSE: &str =
    "200 OK\r\nx-rustfs-deployment-id: 44444444-4444-4444-8444-444444444444";
const DIGEST: &str = "q6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6s=";

fn validator() -> Validator {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/output_v3.json");
    let schema: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    jsonschema::validator_for(&schema).unwrap()
}

fn command(endpoint: &str, config: &Path, args: &[&str]) -> Output {
    Command::new(rc_binary())
        .arg("--json")
        .args(args)
        .env("RC_CONFIG_DIR", config)
        .env("RC_HOST_local", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_local", endpoint)
        .env("RC_HOST_second", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_second", endpoint)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .output()
        .expect("run recovery command")
}

fn record(output: &Output, code: i32) -> Value {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = if output.stdout.is_empty() {
        &output.stderr
    } else {
        assert!(output.stderr.is_empty(), "unexpected second JSON record");
        &output.stdout
    };
    let mut value: Value = serde_json::from_slice(bytes).expect("one JSON record");
    // Workspace feature unification may enable serde_json/preserve_order.
    // Object field order is not part of the JSON contract or these snapshots.
    value.sort_all_objects();
    let errors: Vec<_> = validator()
        .iter_errors(&value)
        .map(|error| error.to_string())
        .collect();
    assert!(errors.is_empty(), "schema errors: {errors:?}\n{value}");
    let encoded = value.to_string();
    assert!(!encoded.contains("ACCESS_KEY"));
    assert!(!encoded.contains("SECRET_KEY"));
    assert!(!encoded.contains("DO-NOT-ECHO"));
    value
}

fn inspect(fingerprint: &str) -> Value {
    json!({"name":"deleteResidues/opaque","etag":format!("\"{NODE}\""),"bucket":"bucket","object":"a +/b?","pool":0,"set":1,"incarnation":INCARNATION,
        "complete":true,"reason":"discard_eligible","participants":[{"slot":0,"diskId":ID,"discovery":"complete"}],
        "transactions":[{"id":ID,"copies":[{"slot":0,"state":"legacy_ambiguous","currentMetadataPresent":false,"backupPresent":true,
        "journalPresent":false,"fingerprint":fingerprint}]}],"fingerprint":fingerprint,"reclaimed":0})
}

fn receipt(action: Value, request_id: &str, revision: &str) -> Value {
    observation(
        json!({"result":"receipt","receipt":{"contractVersion":1,"responsibilityId":ID,"requestId":request_id,"expectedRevision":revision,"action":action}}),
    )
}

fn run(
    args: &[&str],
    status: &'static str,
    mut body: Value,
    code: i32,
) -> (Value, CapturedAdminRequest) {
    let root = tempfile::tempdir().unwrap();
    let discard = args.get(3) == Some(&"discard");
    let pause = args.get(2) == Some(&"pause");
    let recheck = args.get(3) == Some(&"recheck");
    let observed = recheck && !args.contains(&"--expected-revision");
    let fingerprint = args.last().unwrap().to_string();
    if args.get(3) == Some(&"inspect") && status == "200 OK" {
        body["name"] = json!("deleteResidues/opaque");
        body["etag"] = json!(format!("\"{NODE}\""));
    }
    let (endpoint, receiver) = start_routed_test_server(move |req| {
        if discard && req.method == "GET" {
            assert!(
                req.target
                    .starts_with("/rustfs/admin/v5/deleteResidueInspection?")
            );
            return ("200 OK", inspect(&fingerprint).to_string());
        }
        if pause && req.method == "GET" {
            let mut job = body.clone();
            job["etag"] = json!(format!("\"{NODE}\""));
            return ("200 OK", job.to_string());
        }
        if recheck && req.method == "GET" {
            if req.target.contains("view=RECEIPT") {
                let id = req
                    .target
                    .split("requestId=")
                    .nth(1)
                    .expect("receipt ID")
                    .split('&')
                    .next()
                    .unwrap();
                return (
                    "200 OK",
                    receipt(body["nodes"][0]["reply"]["action"].clone(), id, NODE).to_string(),
                );
            }
            assert!(observed && req.target.contains("view=DETAIL"));
            let row = observation(
                json!({"result":"get","observation":{"contractVersion":1,"observedAtMs":10,"revision":NODE,"responsibility":{"responsibilityId":ID,"bucket":"bucket","object":"object","status":"held","bucketIncarnationId":INCARNATION}}}),
            );
            return ("200 OK", row.to_string());
        }
        if recheck && status == "200 OK" {
            return (
                "200 OK",
                json!({"accepted":true,"state":"ACTIVE"}).to_string(),
            );
        }
        if pause {
            return ("200 OK", json!({"accepted":true}).to_string());
        }
        (status, body.to_string())
    });
    let output = command(&endpoint, root.path(), args);
    let requests: Vec<_> = receiver.try_iter().collect();
    for req in &requests {
        assert!(req.target.starts_with("/rustfs/admin/v5/"));
        assert!(
            req.headers
                .to_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
    }
    let value = record(&output, code);
    assert_eq!(
        requests.len(),
        1 + usize::from(discard || observed)
            + usize::from(recheck && status == "200 OK")
            + if pause { 2 } else { 0 },
        "{args:?}"
    );
    let write = usize::from(discard || pause || observed);
    (value, requests.into_iter().nth(write).unwrap())
}

fn assert_signed_deployment(request: &CapturedAdminRequest) {
    let headers = request.headers.to_ascii_lowercase();
    assert!(headers.contains(&format!("x-rustfs-expected-deployment-id: {DEPLOYMENT}")));
    assert!(
        headers
            .lines()
            .any(|line| line.starts_with("authorization:")
                && line.contains("x-rustfs-expected-deployment-id"))
    );
}

fn observation(reply: Value) -> Value {
    json!({
        "contractVersion":1, "topologyFingerprint":"b".repeat(64),
        "observationStartedAtMs":10, "observationFinishedAtMs":20,
        "expectedNodes":1, "pageComplete":true, "nextCursor":null,
        "nodes":[{"nodeId":NODE,"host":"node-a","state":"ok","reply":reply}]
    })
}

fn summary() -> Value {
    json!({"result":"summary","summary":{
        "contractVersion":1,"sampledAtMs":9,"checkpointReadable":true,
        "checkpointOwner":ID,"checkpointSequence":1,"activeResponsibilityCount":0,
        "heldCount":2,"legacyGenerationUnknownCount":1,"bucketIncarnationChangedCount":0,
        "operatorAcceptedCount":1,"bestEffortQueueDepth":0,"responsibilityBytes":200
    }})
}

fn inventory() -> Value {
    json!({"observed_at":"2026-11-13T00:00:00Z","bucket_incarnation":INCARNATION,
        "items":[{"key":"object","version_id":"null","size":128,"protection":"legacy",
            "audit_unsupported":null,"source_fingerprint":"inventory-source","observation_error":null}],
        "is_truncated":false,"next_key_marker":null,"next_version_marker":null})
}

fn job(mode: &str, state: &str, item_state: &str) -> Value {
    let observed = item_state != "pending";
    json!({"format_version":1,"id":ID,"bucket":"bucket","bucket_incarnation":INCARNATION,
        "request":{"mode":mode,"items":[{"key":"object","version_id":"null",
            "expected_sha256":DIGEST,"target_key":(mode=="migrate").then_some("protected-copy")}],
            "bytes_per_second":65536,"max_object_bytes":1024},
        "state":state,"revision":1,
        "results":[{"state":item_state,"source_fingerprint":observed.then_some("executed-source"),
            "expected_sha256":observed.then_some(DIGEST),"evidence_source":observed.then_some("administrator_supplied_sha256"),
            "source_size":observed.then_some(128),"target_version_id":null,"detail":null}],"last_error":null})
}

fn readiness() -> Value {
    json!({"local_reader_supported":true,"write_requested":true,"fleet_operator_attested":true,
        "new_writes_enabled_here":true,"fleet_capability_verified":false,
        "unverified_requirements":["peer_reader_writer_and_repair_capabilities",
            "old_process_storage_admission","deployment_failure_and_performance_qualification"]})
}

fn write_selection(root: &Path, mode: &str) {
    std::fs::write(
        root.join("inventory.json"),
        json!({"bucket":"bucket","inventory":inventory()}).to_string(),
    )
    .unwrap();
    let mut items = job(mode, "paused", "pending")["request"]["items"].clone();
    items[0]["expected_sha256"] = json!("ab".repeat(32));
    std::fs::write(root.join("manifest.json"), items.to_string()).unwrap();
}

fn create_args<'a>(
    mode: &'a str,
    manifest: &'a str,
    inventory: &'a str,
    receipt: &'a str,
) -> Vec<&'a str> {
    vec![
        "admin",
        "integrity",
        mode,
        "local",
        "bucket",
        "--manifest",
        manifest,
        "--inventory-file",
        inventory,
        "--receipt",
        receipt,
        "--bytes-per-second",
        "65536",
        "--max-object-bytes",
        "1024",
        "--digest-source-reference",
        "backup/original-3177",
    ]
}

#[test]
fn mrf_json_preserves_unverified_summary_partial_coverage_and_absence() {
    let (value, request) = run(
        &["admin", "heal", "mrf", "status", "local"],
        "200 OK",
        observation(summary()),
        0,
    );
    assert_eq!(
        request.target,
        "/rustfs/admin/v5/healResponsibilities?view=SUMMARY"
    );
    insta::assert_json_snapshot!("recovery_mrf_summary", value);
    let (value, _) = run(
        &["admin", "heal", "mrf", "list", "local", "--limit", "1"],
        "200 OK",
        observation(json!({"result":"list","observedAtMs":15,"snapshot":{
        "contractVersion":2,"nodeLocal":true,"nextCursor":null,"responsibilities":[{
            "responsibilityId":ID,"bucket":"bucket","object":"object",
            "sourceBucketIncarnationId":null,"bucketIncarnationId":INCARNATION,
            "versionId":null,"status":"legacy_generation_unknown","accepted":null
        }]}})),
        0,
    );
    assert!(value["data"]["nodes"][0]["reply"]["snapshot"]["responsibilities"][0]["sourceBucketIncarnationId"].is_null());
    let mut partial = observation(summary());
    partial["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"nodeId":"c".repeat(64),"host":"node-b","state":"unavailable","reply":null}));
    let mut unreadable = summary();
    unreadable["summary"]["checkpointReadable"] = json!(false);
    partial["nodes"].as_array_mut().unwrap().push(json!({
        "nodeId":"d".repeat(64),"host":"node-c","state":"error","reply":unreadable
    }));
    partial["expectedNodes"] = json!(3);
    partial["pageComplete"] = json!(false);
    let (value, _) = run(
        &["admin", "heal", "mrf", "status", "local"],
        "200 OK",
        partial,
        1,
    );
    assert_eq!(value["status"], "partial");
    assert!(value["data"]["nodes"][1]["reply"].is_null());
    assert_eq!(
        value["data"]["nodes"][2]["reply"]["summary"]["checkpointReadable"],
        false
    );
    assert_eq!(
        value["data"]["nodes"][2]["reply"]["summary"]["heldCount"],
        2
    );
    let (value, _) = run(
        &[
            "admin",
            "heal",
            "mrf",
            "get",
            "local",
            "--node-id",
            NODE,
            "--responsibility-id",
            ID,
        ],
        "200 OK",
        observation(
            json!({"result":"get","observation":{"contractVersion":1,"observedAtMs":12,"responsibility":null}}),
        ),
        1,
    );
    assert_eq!(value["status"], "not_observed");
    let mut invalid = value.clone();
    invalid["status"] = json!("verified");
    assert!(!validator().is_valid(&invalid));
}

#[test]
fn mrf_actions_distinguish_retained_acknowledgment_unknown_and_authentication_errors() {
    let args = [
        "admin",
        "heal",
        "mrf",
        "recheck",
        "local",
        "--node-id",
        NODE,
        "--responsibility-id",
        ID,
        "--expected-bucket-incarnation",
        INCARNATION,
    ];
    let (value, request) = run(
        &args,
        "200 OK",
        observation(json!({"result":"action","action":{
        "responsibilityId":ID,"state":"active","dataVerified":false,"durableResponsibilityRetained":true}})),
        0,
    );
    assert_eq!(value["status"], "accepted");
    assert_eq!(request.method, "POST");
    assert_eq!(
        serde_json::from_slice::<Value>(&request.body).unwrap()["expectedBucketIncarnationId"],
        INCARNATION
    );
    let mut invalid = value;
    invalid["data"]["nodes"][0]["reply"]["action"]["dataVerified"] = json!(true);
    assert!(!validator().is_valid(&invalid));
    let (value, _) = run(
        &args,
        "503 Service Unavailable",
        json!({"Message":"DO-NOT-ECHO"}),
        1,
    );
    assert_eq!(value["status"], "unknown");
    assert_eq!(value["error"]["automatic_retry"], false);
    insta::assert_json_snapshot!("recovery_unknown_action", value);
    let (value, _) = run(
        &args,
        "403 Forbidden",
        json!({"Code":"AccessDenied","Message":"DO-NOT-ECHO"}),
        4,
    );
    assert_eq!(value["status"], "error");
    insta::assert_json_snapshot!("recovery_auth_error", value);
}

#[test]
fn versioned_disposition_transmits_revision_and_writes_reconciliation_package() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("mrf-reconciliation.json");
    let request_id = "33333333-3333-4333-8333-333333333333";
    let revision = "c".repeat(64);
    let get = observation(json!({"result":"get","observation":{
        "contractVersion":1,"observedAtMs":10,"revision":revision,
        "responsibility":{"responsibilityId":ID,"bucket":"bucket","object":"object","status":"held","bucketIncarnationId":INCARNATION}
    }}));
    let action = observation(json!({"result":"action","action":{
        "responsibilityId":ID, "state":"active", "dataVerified":false, "durableResponsibilityRetained":true
    }}));
    let (endpoint, receiver, server) = start_admin_binary_sequence_test_server(
        [
            get,
            json!({"accepted":true,"state":"ACTIVE"}),
            receipt(
                action["nodes"][0]["reply"]["action"].clone(),
                request_id,
                &revision,
            ),
        ]
        .into_iter()
        .map(|body| {
            (
                DEPLOYMENT_RESPONSE,
                "application/json",
                body.to_string().into_bytes(),
            )
        })
        .collect(),
    );
    let args = [
        "admin",
        "heal",
        "mrf",
        "recheck",
        "local",
        "--node-id",
        NODE,
        "--responsibility-id",
        ID,
        "--expected-bucket-incarnation",
        INCARNATION,
        "--request-id",
        request_id,
        "--expected-revision",
        revision.as_str(),
        "--receipt",
        path.to_str().unwrap(),
    ];
    let value = record(&command(&endpoint, root.path(), &args), 0);
    assert_eq!(value["status"], "accepted");
    let probe = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(probe.method, "GET");
    assert_eq!(
        probe.target,
        format!("/rustfs/admin/v5/nodes/{NODE}/healResponsibilities/{ID}?view=DETAIL")
    );
    assert!(
        !probe
            .headers
            .to_lowercase()
            .contains("x-rustfs-expected-deployment-id")
    );
    let request = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    server.join().unwrap();
    let readback = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(readback.target.contains("view=RECEIPT"));
    assert!(readback.target.contains(&format!("requestId={request_id}")));
    assert_eq!(request.method, "POST");
    assert_signed_deployment(&request);
    assert_eq!(request.target, MRF_ACTION);
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["requestId"], request_id);
    assert_eq!(body["expectedRevision"], revision);
    let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["kind"], "mrf-reconciliation");
    assert_eq!(saved["formatVersion"], 2);
    assert_eq!(saved["endpoint"], "http://127.0.0.1:1/");
    assert_eq!(saved["adminEndpoint"], format!("{endpoint}/"));
    assert_eq!(saved["deploymentId"], DEPLOYMENT);
    assert_eq!(saved["nodeId"], NODE);
    assert_eq!(
        saved["request"],
        json!({"requestId":request_id,"action":"recheck","responsibilityId":ID,"expectedBucketIncarnationId":INCARNATION})
    );
    assert_eq!(
        body,
        json!({"requestId":request_id,"expectedRevision":revision,"expectedBucketIncarnationId":INCARNATION})
    );
}

#[test]
fn mrf_diagnostics_returns_terminal_evidence_without_a_disposition_or_payload_verdict() {
    let (value, request) = run(
        &[
            "admin",
            "heal",
            "mrf",
            "diagnostics",
            "local",
            "--node-id",
            NODE,
            "--responsibility-id",
            ID,
        ],
        "200 OK",
        observation(json!({"result":"diagnostics","diagnostics":{
            "contractVersion":1, "observedAtMs":8, "processEpoch":INCARNATION, "responsibilityId":ID,
            "attempts":[{"taskId":"canonical-task","source":"partial_write","admission":"merged",
                "observedAtMs":7,"taskSource":"read_repair","taskStatus":"running"},
                {"taskId":null,"source":"partial_write","admission":"full","observedAtMs":6}],
            "terminal":{"state":"repair_evidence","completedAtMs":7}
        }})),
        0,
    );
    assert_eq!(request.method, "GET");
    assert_eq!(
        request.target,
        format!("/rustfs/admin/v5/nodes/{NODE}/healResponsibilities/{ID}?view=DIAGNOSTICS")
    );
    assert_eq!(value["status"], "observed");
    let diagnostic = &value["data"]["nodes"][0]["reply"]["diagnostics"];
    assert_eq!(diagnostic["attempts"][0]["taskSource"], "read_repair");
    assert_eq!(diagnostic["attempts"][0]["taskStatus"], "running");
    assert!(diagnostic["attempts"][1].get("taskStatus").is_none());
    assert_eq!(diagnostic["terminal"]["state"], "repair_evidence");
    let mut invalid = value;
    invalid["data"]["nodes"][0]["reply"]["diagnostics"]["attempts"][0]["taskStatus"] = json!(false);
    assert!(!validator().is_valid(&invalid));
}

#[test]
fn mrf_diagnostics_text_includes_the_live_task_status() {
    let root = tempfile::tempdir().unwrap();
    let response = observation(json!({"result":"diagnostics","diagnostics":{
        "contractVersion":1, "observedAtMs":8, "processEpoch":INCARNATION, "responsibilityId":ID,
        "attempts":[{"taskId":"canonical-task","source":"mrf","admission":"accepted",
            "observedAtMs":7,"taskStatus":"running"}], "terminal":null
    }}));
    let (endpoint, receiver, server) =
        start_admin_response_test_server("200 OK", "application/json", response.to_string());
    let output = Command::new(rc_binary())
        .args([
            "admin",
            "heal",
            "mrf",
            "diagnostics",
            "local",
            "--node-id",
            NODE,
            "--responsibility-id",
            ID,
        ])
        .env("RC_CONFIG_DIR", root.path())
        .env("RC_HOST_local", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_local", &endpoint)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .output()
        .unwrap();
    receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    server.join().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Task status: running"));
}

#[test]
fn mrf_versioned_actions_distinguish_unsupported_rejected_and_unknown() {
    let args = [
        "admin",
        "heal",
        "mrf",
        "recheck",
        "local",
        "--node-id",
        NODE,
        "--responsibility-id",
        ID,
        "--expected-bucket-incarnation",
        INCARNATION,
        "--request-id",
        REQUEST_ID,
        "--expected-revision",
        NODE,
    ];
    for status in [
        "404 Not Found",
        "405 Method Not Allowed",
        "501 Not Implemented",
    ] {
        let (value, request) = run(&args, status, json!({}), 7);
        assert_eq!(request.method, "POST");
        assert_eq!(value["status"], "unsupported");
        assert_eq!(value["error"]["automatic_retry"], false);
    }
    for status in ["409 Conflict", "412 Precondition Failed"] {
        let (value, request) = run(
            &args,
            status,
            json!({"error":{"code": "ABORTED","message":"revision changed"}}),
            6,
        );
        assert_eq!(request.target, MRF_ACTION);
        assert_eq!(value["status"], "error");
        assert_eq!(value["error"]["automatic_retry"], false);
    }
    assert_eq!(
        run(
            &args,
            "200 OK",
            observation(json!({"result":"error","code":"persistence_failed"})),
            1
        )
        .0["status"],
        "unknown"
    );
    assert_eq!(
        run(&args, "503 Service Unavailable", json!({}), 1).0["status"],
        "unknown"
    );
}

#[test]
fn mrf_active_preserves_continuations_and_refuses_parked_rows() {
    let args = [
        "admin", "heal", "mrf", "active", "local", "--limit", "1", "--cursor", "start",
    ];
    let mut page = observation(json!({
        "result":"list", "observedAtMs":12,
        "snapshot":{"contractVersion":2, "nodeLocal":true, "responsibilities":[], "nextCursor":null}
    }));
    page["nextCursor"] = json!("more");
    let (value, request) = run(&args, "200 OK", page.clone(), 1);
    assert!(request.target.contains("active=true"));
    assert!(request.target.contains("cursor=start"));
    assert_eq!(value["status"], "partial");
    assert_eq!(value["data"]["nextCursor"], "more");
    page["nodes"][0]["reply"]["snapshot"]["responsibilities"] = json!([{
        "responsibilityId":ID, "bucket":"bucket", "object":"key", "status":"held_unverified_legacy"
    }]);
    assert_eq!(run(&args, "200 OK", page, 1).0["status"], "error");
}

#[test]
fn mrf_receipt_distinguishes_absence_from_a_different_request() {
    let args = [
        "admin",
        "heal",
        "mrf",
        "receipt",
        "local",
        "--node-id",
        NODE,
        "--responsibility-id",
        ID,
        "--request-id",
        REQUEST_ID,
    ];
    for (request_id, status) in [(REQUEST_ID, "not_observed"), (INCARNATION, "error")] {
        let response = observation(json!({"result":"receipt","receipt":{
            "contractVersion":1, "responsibilityId":ID, "requestId":request_id, "action":null
        }}));
        let (value, request) = run(&args, "200 OK", response, 1);
        assert_eq!(request.method, "GET");
        assert!(request.target.contains("view=RECEIPT"));
        assert!(request.target.contains(&format!("requestId={REQUEST_ID}")));
        assert_eq!(value["status"], status);
    }
}

#[test]
fn mrf_diagnostics_rejects_unrelated_responsibilities_and_invalid_process_epochs() {
    let args = [
        "admin",
        "heal",
        "mrf",
        "diagnostics",
        "local",
        "--node-id",
        NODE,
        "--responsibility-id",
        ID,
    ];
    for (id, epoch) in [(INCARNATION, REQUEST_ID), (ID, "invalid")] {
        let response = observation(json!({"result":"diagnostics","diagnostics":{
            "contractVersion":1, "observedAtMs":8, "processEpoch":epoch,
            "responsibilityId":id, "attempts":[], "terminal":null
        }}));
        assert_eq!(run(&args, "200 OK", response, 1).0["status"], "error");
    }
}

#[test]
fn inventory_and_readiness_are_observations_not_integrity_certificates() {
    let (value, _) = run(
        &["admin", "integrity", "readiness", "local"],
        "200 OK",
        readiness(),
        0,
    );
    assert_eq!(value["type"], "integrity_readiness");
    assert_eq!(value["data"]["fleet_capability_verified"], false);
    let mut page = inventory();
    page["is_truncated"] = json!(true);
    page["next_key_marker"] = json!("object");
    page["next_version_marker"] = json!("null");
    let (value, request) = run(
        &[
            "admin",
            "integrity",
            "inventory",
            "local",
            "bucket",
            "--limit",
            "1",
        ],
        "200 OK",
        page,
        1,
    );
    assert_eq!(value["status"], "partial");
    assert_eq!(value["data"]["inventory"]["items"][0]["version_id"], "null");
    assert!(
        request.target.contains("view=DETAIL")
            && request.target.contains("prefix=")
            && request.target.contains("limit=1")
    );
    let (value, _) = run(
        &["admin", "integrity", "job", "local", "bucket", ID],
        "403 Forbidden",
        json!({"Code":"AccessDenied","Message":"DO-NOT-ECHO"}),
        4,
    );
    assert_eq!(value["type"], "integrity");
    assert_eq!(value["status"], "error");
}

#[test]
fn audit_receipt_survives_a_new_client_and_is_required_before_explicit_resume() {
    let root = tempfile::tempdir().unwrap();
    write_selection(root.path(), "audit");
    let manifest = root.path().join("manifest.json");
    let inventory = root.path().join("inventory.json");
    let receipt = root.path().join("receipt.json");
    let export = root.path().join("result.json");
    let responses = [
        ("paused", "pending"),
        ("paused", "pending"),
        ("paused", "pending"),
        ("receipt", "pending"),
        ("running", "pending"),
        ("complete", "verified"),
    ]
    .into_iter()
    .map(|(state, item)| {
        (DEPLOYMENT_RESPONSE, "application/json", {
            let mut v = job("audit", state, item);
            v["etag"] = json!(format!("\"{NODE}\""));
            if state == "receipt" {
                v = json!({"accepted":true});
            }
            v.to_string().into_bytes()
        })
    })
    .collect();
    let (endpoint, receiver, server) = start_admin_binary_sequence_test_server(responses);
    let args = create_args(
        "audit",
        manifest.to_str().unwrap(),
        inventory.to_str().unwrap(),
        receipt.to_str().unwrap(),
    );
    let created = record(&command(&endpoint, root.path(), &args), 0);
    assert_eq!(created["status"], "paused_receipt_saved");
    let saved: Value = serde_json::from_slice(&std::fs::read(&receipt).unwrap()).unwrap();
    assert_eq!(created["data"], saved);
    assert_eq!(saved["format_version"], 2);
    assert_eq!(saved["admin_endpoint"], format!("{endpoint}/"));
    assert_eq!(saved["deployment_id"], DEPLOYMENT);
    assert_eq!(
        saved["job"]["request"]["items"][0]["expected_sha256"],
        DIGEST
    );
    assert_eq!(saved["estimate"]["stream_passes"], 1);
    assert_eq!(saved["estimate"]["minimum_stream_seconds"], 0.001953125);
    assert_eq!(saved["estimate"]["peak_payload_staging_budget"], 1024);
    let mut snapshot = created.clone();
    snapshot["data"]["endpoint"] = json!("http://server:9000/");
    snapshot["data"]["admin_endpoint"] = json!("http://server:9001/");
    snapshot["data"]["query_command"][8] = json!("receipt.json");
    snapshot["data"]["resume_command"][8] = json!("receipt.json");
    insta::assert_json_snapshot!("recovery_paused_receipt", snapshot);
    let resumed = record(
        &command(
            &endpoint,
            root.path(),
            &[
                "admin",
                "integrity",
                "resume",
                "second",
                "bucket",
                ID,
                "--receipt",
                receipt.to_str().unwrap(),
            ],
        ),
        0,
    );
    assert_eq!(resumed["status"], "accepted");
    let completed = record(
        &command(
            &endpoint,
            root.path(),
            &[
                "admin",
                "integrity",
                "job",
                "second",
                "bucket",
                ID,
                "--output",
                export.to_str().unwrap(),
            ],
        ),
        0,
    );
    assert!(completed["data"]["checked_at"].is_null());
    assert!(completed["data"]["retrieved_at"].is_string());
    assert_eq!(completed["data"]["source_responsibility_retained"], true);
    let exported: Value = serde_json::from_slice(&std::fs::read(export).unwrap()).unwrap();
    assert_eq!(exported, completed["data"]);
    let mut snapshot = completed.clone();
    snapshot["data"]["retrieved_at"] = json!("2026-11-13T00:00:01Z");
    insta::assert_json_snapshot!("recovery_verified_job", snapshot);
    server.join().unwrap();
    let requests: Vec<_> = receiver.try_iter().collect();
    assert_eq!(
        requests.len(),
        6,
        "create must not automatically resume or poll"
    );
    assert_eq!(
        requests[0].target,
        "/rustfs/admin/v5/buckets/bucket/integrityJobs:createFromManifest"
    );
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[2].method, "GET");
    assert!(requests[3].target.ends_with(":resume"));
    assert_signed_deployment(&requests[3]);
    let update: Value = serde_json::from_slice(&requests[3].body).unwrap();
    assert_eq!(update["etag"], format!("\"{NODE}\""));
    assert!(update["requestId"].is_string());
    assert_eq!(requests[4].method, "GET");
    assert_eq!(requests[5].method, "GET");
}

#[test]
fn completed_job_without_evidence_and_pending_control_have_nonzero_exits() {
    let mut result = job("audit", "complete", "verified");
    result["results"][0]["evidence_source"] = Value::Null;
    let (value, _) = run(
        &["admin", "integrity", "job", "local", "bucket", ID],
        "200 OK",
        result,
        1,
    );
    assert_eq!(value["status"], "not_verified");
    let (value, _) = run(
        &["admin", "integrity", "pause", "local", "bucket", ID],
        "200 OK",
        job("audit", "running", "pending"),
        1,
    );
    assert_eq!(value["status"], "incomplete");
}

#[test]
fn qualified_migration_receipt_keeps_external_attestation_separate_from_local_readiness() {
    let root = tempfile::tempdir().unwrap();
    write_selection(root.path(), "migrate");
    let manifest = root.path().join("manifest.json");
    let inventory = root.path().join("inventory.json");
    let receipt = root.path().join("receipt.json");
    let (endpoint, receiver, server) = start_admin_binary_sequence_test_server(vec![
        (
            "200 OK",
            "application/json",
            readiness().to_string().into_bytes(),
        ),
        (
            "200 OK",
            "application/json",
            job("migrate", "paused", "pending").to_string().into_bytes(),
        ),
    ]);
    let mut args = create_args(
        "migrate",
        manifest.to_str().unwrap(),
        inventory.to_str().unwrap(),
        receipt.to_str().unwrap(),
    );
    args.extend([
        "--deployment-id",
        "deployment-a",
        "--qualification-reference",
        "qualification-3177",
        "--acknowledge-qualified-deployment",
    ]);
    let created = record(&command(&endpoint, root.path(), &args), 0);
    assert_eq!(created["data"]["qualification"]["operator_attested"], true);
    assert_eq!(
        created["data"]["readiness"]["fleet_capability_verified"],
        false
    );
    assert_eq!(created["data"]["estimate"]["stream_passes"], 3);
    assert_eq!(
        created["data"]["estimate"]["minimum_stream_seconds"],
        0.005859375
    );
    assert_eq!(
        created["data"]["estimate"]["peak_payload_staging_budget"],
        1024
    );
    server.join().unwrap();
    assert_eq!(receiver.try_iter().count(), 2);
}

#[test]
fn delete_residue_list_preserves_page_coverage_and_reports_unsupported_servers() {
    let args = [
        "admin",
        "heal",
        "delete-residue",
        "list",
        "local",
        "--bucket",
        "bucket",
        "--limit",
        "1",
        "--cursor",
        ID,
    ];
    let page = json!({"bucket":"bucket","incarnation":INCARNATION,"source":{"pool":0,"set":1,"drive":2},
        "sourceStatus":"scanned","candidates":[{"object":"documents/a","transaction":ID}],"nextCursor":ID,"incompleteSources":0,"complete":false});
    let (value, request) = run(&args, "200 OK", page.clone(), 0);
    assert_eq!(value["data"], page);
    assert_eq!(request.method, "GET");
    assert!(request.target.contains("/v5/deleteResidues?view=DETAIL"));
    assert!(request.target.contains("limit=1"));
    assert!(request.target.contains(ID));
    let mut partial = page;
    partial["sourceStatus"] = json!("unavailable");
    partial["nextCursor"] = Value::Null;
    partial["candidates"] = json!([]);
    partial["incompleteSources"] = json!(1);
    assert_eq!(run(&args, "200 OK", partial, 1).0["status"], "partial");
    assert_eq!(
        run(&args, "404 Not Found", json!({}), 7).0["status"],
        "error"
    );
}

#[test]
fn delete_residue_inspect_and_discard_preserve_exact_identity_and_reject_stale_fingerprints() {
    let mut args = vec![
        "admin",
        "heal",
        "delete-residue",
        "inspect",
        "local",
        "--bucket",
        "bucket",
        "--object",
        "a +/b?",
        "--pool",
        "0",
        "--set",
        "1",
    ];
    let fingerprint = "ab".repeat(32);
    let mut detail = json!({"bucket":"bucket","object":"a +/b?","pool":0,"set":1,"incarnation":INCARNATION,
        "complete":true,"reason":"discard_eligible","participants":[{"slot":0,"diskId":ID,"discovery":"complete"}],
        "transactions":[{"id":ID,"copies":[{"slot":0,"state":"legacy_ambiguous","currentMetadataPresent":false,"backupPresent":true,
        "journalPresent":false,"fingerprint":fingerprint}]}],"fingerprint":fingerprint,"reclaimed":0});
    let (value, req) = run(&args, "200 OK", detail.clone(), 0);
    assert_eq!(value["data"], detail);
    assert_eq!(req.method, "GET");
    assert!(req.target.contains("object=a%20%2B%2Fb%3F"));
    let mut wrong = detail.clone();
    wrong["object"] = json!("another key");
    assert_eq!(run(&args, "200 OK", wrong, 1).0["status"], "error");
    let (denied, _) = run(&args, "403 Forbidden", json!({}), 4);
    assert_eq!(denied["status"], "error");

    args[3] = "discard";
    args.extend(["--expected-fingerprint", &fingerprint]);
    detail.as_object_mut().unwrap().remove("fingerprint");
    detail["reason"] = json!("discarded");
    detail["reclaimed"] = json!(1);
    let (result, req) = run(&args, "200 OK", detail, 0);
    assert_eq!(result["status"], "discarded");
    let mut invalid = result;
    invalid["data"]["reclaimed"] = json!(0);
    assert!(!validator().is_valid(&invalid));
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, format!("{DISCARD}?view=DETAIL"));
    let b: Value = serde_json::from_slice(&req.body).unwrap();
    assert_eq!(b["expectedFingerprint"], fingerprint);
    assert!(b["requestId"].is_string());
    assert!(b.get("object").is_none());
    let (stale, _) = run(&args, "412 Precondition Failed", json!({}), 6);
    assert_eq!(stale["error"]["automatic_retry"], false);
    let (unknown, _) = run(
        &args,
        "503 Service Unavailable",
        json!({"message":"DO-NOT-ECHO"}),
        3,
    );
    assert_eq!(unknown["status"], "unknown");
}

fn discard_args() -> Vec<&'static str> {
    vec![
        "admin",
        "heal",
        "delete-residue",
        "discard",
        "local",
        "--bucket",
        "bucket",
        "--object",
        "a +/b?",
        "--pool",
        "0",
        "--set",
        "1",
        "--expected-fingerprint",
        NODE,
    ]
}

fn assert_unknown_discard(output: &Output, json: bool) {
    let message = if json {
        let value = record(output, 3);
        assert_eq!(value["status"], "unknown");
        assert_eq!(value["error"]["automatic_retry"], false);
        value["error"]["message"].as_str().unwrap().to_owned()
    } else {
        assert_eq!(output.status.code(), Some(3));
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr.clone()).unwrap()
    };
    assert!(message.contains("outcome is unknown"), "{message}");
    assert!(
        message.contains("may already have been discarded"),
        "{message}"
    );
    assert!(message.contains("inspect the exact object"), "{message}");
    assert!(message.contains("before another discard"), "{message}");
    assert!(message.contains("automatic retry is disabled"), "{message}");
    assert!(!message.contains("DO-NOT-ECHO"));
    assert!(!message.contains("ACCESS_KEY"));
    assert!(!message.contains("SECRET_KEY"));
}

#[test]
fn delete_residue_text_error_requires_reconciliation_after_server_failure() {
    let root = tempfile::tempdir().unwrap();
    let (endpoint, receiver, server) = start_admin_binary_sequence_test_server(vec![
        (
            "200 OK",
            "application/json",
            inspect(NODE).to_string().into_bytes(),
        ),
        (
            "503 Service Unavailable",
            "application/json",
            b"DO-NOT-ECHO".to_vec(),
        ),
    ]);
    let output = Command::new(rc_binary())
        .args(discard_args())
        .env("RC_CONFIG_DIR", root.path())
        .env("RC_HOST_local", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_local", &endpoint)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .output()
        .unwrap();
    server.join().unwrap();
    assert_eq!(receiver.try_iter().count(), 2);
    assert_unknown_discard(&output, false);
}

const DISCARD: &str = "/rustfs/admin/v5/deleteResidues/opaque:discard";
const MRF_ACTION: &str = "/rustfs/admin/v5/nodes/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/healResponsibilities/11111111-1111-4111-8111-111111111111:recheck";
const MRF_REFRESH: &str = "/rustfs/admin/v5/nodes/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/healResponsibilities/11111111-1111-4111-8111-111111111111:refresh";

#[derive(Clone, Copy)]
enum RecoveryFault {
    RefusedStream,
    LostResponse,
}

struct RecoveryFaultServer {
    endpoint: String,
    certificate: reqwest::Certificate,
    root: tempfile::TempDir,
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<Vec<serde_json::Value>>,
}

impl RecoveryFaultServer {
    async fn start(fault: RecoveryFault, expected_path: &'static str) -> Self {
        use std::sync::Arc;
        use tokio_rustls::{TlsAcceptor, rustls};

        let certified = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let certificate = reqwest::Certificate::from_der(certified.cert.der()).unwrap();
        let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certified.cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der())
                .into(),
        )
        .unwrap();
        tls.alpn_protocols = vec![b"h2".to_vec()];
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let root = tempfile::tempdir().unwrap();
        let ca = root.path().join("ca.pem");
        std::fs::write(&ca, certified.cert.pem()).unwrap();
        let mut alias =
            rc_core::Alias::new("local", "http://127.0.0.1:1", "ACCESS_KEY", "SECRET_KEY");
        alias.admin_endpoint = Some(endpoint.clone());
        alias.ca_bundle = Some(ca.to_str().unwrap().into());
        rc_core::ConfigManager::with_path(root.path().join("config.toml"))
            .save(&rc_core::Config {
                aliases: vec![alias],
                ..Default::default()
            })
            .unwrap();
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    accepted = listener.accept() => {
                        let (stream, _) = accepted.unwrap();
                        let acceptor = acceptor.clone();
                        let requests = requests.clone();
                        connections.spawn(async move {
                            let stream = acceptor.accept(stream).await.unwrap();
                            assert_eq!(stream.get_ref().1.alpn_protocol(), Some(b"h2".as_slice()));
                            let mut connection = h2::server::handshake(stream).await.unwrap();
                            let mut fault_injected = false;
                            while let Some(request) = connection.accept().await {
                                let (request, mut response) = match request {
                                    Ok(request) => request,
                                    Err(error) if fault_injected && error.get_io().is_some_and(|error| matches!(
                                        error.kind(), std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                                    )) => return,
                                    Err(error) => panic!("fault server request failed before an expected client disconnect: {error}"),
                                };
                                let signed = request.headers()["authorization"].to_str().unwrap();
                                assert!(signed.starts_with("AWS4-HMAC-SHA256 "));
                                if request.method() == "GET" {
                                    let reply=match expected_path{
                                        MRF_REFRESH=>{
                                        assert_eq!(request.uri().path(),format!("/rustfs/admin/v5/nodes/{NODE}/healResponsibilities/{ID}"));
                                        observation(json!({"result":"get","observation":{"contractVersion":1,"observedAtMs":10,"responsibility":null}}))},
                                        DISCARD=>{assert_eq!(request.uri().path(),"/rustfs/admin/v5/deleteResidueInspection");inspect(NODE)},
                                        "/rustfs/admin/v5/account/mfa:enroll"=>{assert_eq!(request.uri().path(),"/rustfs/admin/v5/apiCapabilities");json!({"name":"apiCapabilities","apiVersion":"v5","methods":["EnrollAccountMfa"]})},
                                        _=>panic!("unexpected preflight")
                                    };
                                    let headers = http::Response::builder()
                                        .header("x-rustfs-deployment-id", DEPLOYMENT)
                                        .body(()).unwrap();
                                    response.send_response(headers, false).unwrap()
                                        .send_data(reply.to_string().into(), true).unwrap();
                                    continue;
                                }
                                assert_eq!(request.method(), "POST");
                                assert_eq!(request.uri().path(), expected_path);
                                if expected_path == MRF_REFRESH {
                                    assert_eq!(request.headers()["x-rustfs-expected-deployment-id"], DEPLOYMENT);
                                    assert!(signed.contains("x-rustfs-expected-deployment-id"));
                                }
                                let bytes = tokio::select! {
                                    bytes = async {
                                        let mut body = request.into_body();
                                        let mut bytes = Vec::new();
                                        while let Some(chunk) = body.data().await {
                                            bytes.extend_from_slice(&chunk.unwrap());
                                        }
                                        bytes
                                    } => bytes,
                                    extra = connection.accept() => panic!("unexpected stream before fault injection: {extra:?}"),
                                };
                                requests.lock().unwrap().push(serde_json::from_slice(&bytes).unwrap());
                                fault_injected = true;
                                match fault {
                                    RecoveryFault::RefusedStream => response.send_reset(h2::Reason::REFUSED_STREAM),
                                    RecoveryFault::LostResponse => return,
                                }
                            }
                        });
                    }
                }
            }
            // The client has completed, so no new request can now be issued.
            connections.abort_all();
            while let Some(result) = connections.join_next().await {
                if let Err(error) = result {
                    assert!(error.is_cancelled(), "fault server failed: {error}");
                }
            }
            Arc::try_unwrap(requests).unwrap().into_inner().unwrap()
        });
        Self {
            endpoint,
            certificate,
            root,
            stop,
            task,
        }
    }

    async fn finish(self) -> Vec<Value> {
        self.stop.send(()).unwrap();
        self.task.await.unwrap()
    }

    async fn run(&self, args: &[&str], json: bool) -> Output {
        let mut command = tokio::process::Command::new(rc_binary());
        if json {
            command.arg("--json");
        }
        let output = command
            .args(args)
            .env("RC_CONFIG_DIR", self.root.path())
            .env_remove("RC_HOST_local")
            .env_remove("RC_ADMIN_ENDPOINT_local")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("no_proxy", "127.0.0.1,localhost")
            .kill_on_drop(true)
            .output();
        tokio::time::timeout(Duration::from_secs(10), output)
            .await
            .unwrap()
            .unwrap()
    }
}

#[tokio::test]
async fn delete_residue_fault_fixture_triggers_default_http2_protocol_retries() {
    let server = RecoveryFaultServer::start(RecoveryFault::RefusedStream, DISCARD).await;
    let client = reqwest::Client::builder()
        .no_proxy()
        .tls_certs_merge([server.certificate.clone()])
        .build()
        .unwrap();
    let error = tokio::time::timeout(
        Duration::from_secs(10),
        client
            .post(format!(
                "{}/rustfs/admin/v5/deleteResidues/opaque:discard",
                server.endpoint
            ))
            .header("authorization", "AWS4-HMAC-SHA256 test-fixture")
            .json(&json!({"control":true}))
            .send(),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(error.is_request());
    assert!(
        server.finish().await.len() > 1,
        "the control must actually retry"
    );
}

#[tokio::test]
async fn delete_residue_discard_faults_report_unknown_without_a_second_post() {
    for fault in [RecoveryFault::RefusedStream, RecoveryFault::LostResponse] {
        for json in [true, false] {
            let server = RecoveryFaultServer::start(fault, DISCARD).await;
            let output = server.run(&discard_args(), json).await;
            let requests = server.finish().await;
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0]["expectedFingerprint"], NODE);
            assert!(requests[0]["requestId"].is_string());
            assert_unknown_discard(&output, json);
        }
    }
}

#[tokio::test]
async fn paused_job_creation_is_not_replayed_after_a_transport_fault() {
    for fault in [RecoveryFault::RefusedStream, RecoveryFault::LostResponse] {
        let server = RecoveryFaultServer::start(
            fault,
            "/rustfs/admin/v5/buckets/bucket/integrityJobs:createFromManifest",
        )
        .await;
        let root = server.root.path();
        write_selection(root, "audit");
        let manifest = root.join("manifest.json");
        let inventory = root.join("inventory.json");
        let receipt = root.join("paused.json");
        let args = create_args(
            "audit",
            manifest.to_str().unwrap(),
            inventory.to_str().unwrap(),
            receipt.to_str().unwrap(),
        );
        let output = server.run(&args, true).await;
        assert!(!receipt.exists());
        let requests = server.finish().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["mode"], "audit");
        let result = record(&output, 1);
        assert_eq!(result["status"], "unknown");
        assert_eq!(result["error"]["automatic_retry"], false);
    }
}

#[tokio::test]
async fn receipt_bound_mrf_action_is_not_replayed_after_a_transport_fault() {
    for fault in [RecoveryFault::RefusedStream, RecoveryFault::LostResponse] {
        let server = RecoveryFaultServer::start(fault, MRF_REFRESH).await;
        let receipt = server.root.path().join("reconcile.json");
        let args = [
            "admin",
            "heal",
            "mrf",
            "refresh",
            "local",
            "--node-id",
            NODE,
            "--responsibility-id",
            ID,
            "--request-id",
            REQUEST_ID,
            "--expected-revision",
            NODE,
            "--receipt",
            receipt.to_str().unwrap(),
        ];
        let output = server.run(&args, true).await;
        let saved: Value = serde_json::from_slice(&std::fs::read(receipt).unwrap()).unwrap();
        let requests = server.finish().await;
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["requestId"], saved["request"]["requestId"]);
        assert_eq!(requests[0]["expectedRevision"], NODE);
        assert_eq!(
            requests[0],
            json!({"expectedRevision":NODE,"requestId":REQUEST_ID})
        );
        assert_eq!(saved["deploymentId"], DEPLOYMENT);
        let result = record(&output, 1);
        assert_eq!(result["status"], "unknown");
        assert_eq!(result["error"]["automatic_retry"], false);
    }
}

#[tokio::test]
async fn account_enrollment_sends_only_one_signed_v5_post_on_transport_failure() {
    for fault in [RecoveryFault::RefusedStream, RecoveryFault::LostResponse] {
        let server = RecoveryFaultServer::start(fault, "/rustfs/admin/v5/account/mfa:enroll").await;
        let output = server
            .run(&["admin", "account", "mfa", "enroll", "local"], true)
            .await;
        assert!(!output.status.success());
        assert_eq!(server.finish().await, vec![json!({})]);
    }
}
