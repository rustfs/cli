#![cfg(not(windows))]

mod admin_support;

use admin_support::{CapturedAdminRequest, rc_binary, rc_host_alias, start_routed_test_server};
use serde_json::{Value, json};
use std::{
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const TAG: &str = r#""aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa""#;
const UPLOAD: &str = "kms-restore-00000000-0000-4000-8000-000000000001";
const RESTORE: &str = "create-kms-restore-00000000-0000-4000-8000-000000000002";

fn kms() -> Value {
    json!({"name":"kms","state":"RUNNING","provider":"vault-kv2","defaultKey":"kmsKeys/archive%2Fkey","etag":TAG})
}
fn status() -> Value {
    json!({"name":"kms/status","state":"RUNNING","provider":"vault-kv2","backendStatus":"healthy","cacheEnabled":true,"checks":[],"clusterConfig":{"consistent":true},"capabilities":{"encrypt":true,"decrypt":true,"generateDataKey":true,"rotate":true,"enableDisable":true,"scheduleDeletion":true,"versioning":true,"physicalDelete":true,"updateKeyMetadata":true,"rewrap":true,"productionSupported":true}})
}
fn key(id: &str) -> Value {
    json!({"name":format!("kmsKeys/{id}"),"state":"ENABLED","keyUsage":"ENCRYPT_DECRYPT","description":"Archive key","tags":[{"key":"environment","value":"prod"}],"etag":TAG})
}
fn op(name: &str) -> Value {
    json!({"name":format!("operations/{name}-00000000-0000-4000-8000-000000000001"),"done":false,"metadata":{"state":"RUNNING","resultsAvailable":false,"cancelable":false}})
}

struct Step<'a>(&'a str, &'a str, &'static str, Value);
fn get(path: &str, value: Value) -> Step<'_> {
    Step("GET", path, "200 OK", value)
}
fn capabilities() -> Step<'static> {
    get(
        "apiCapabilities",
        json!({"name":"apiCapabilities","apiVersion":"v5","methods":[]}),
    )
}
fn post(path: &str, value: Value) -> Step<'_> {
    Step("POST", path, "200 OK", value)
}
fn failure<'a>(method: &'a str, path: &'a str, status: &'static str) -> Step<'a> {
    Step(
        method,
        path,
        status,
        json!({"error":{"status":"FAILED_PRECONDITION","message":"MUST_NOT_APPEAR"}}),
    )
}

fn run(
    args: &[&str],
    steps: Vec<Step<'_>>,
    code: i32,
    human: bool,
) -> (Value, Vec<CapturedAdminRequest>) {
    let config = tempfile::tempdir().unwrap();
    let responses = steps
        .iter()
        .map(|Step(_, _, s, v)| (*s, v.to_string()))
        .collect::<Vec<_>>();
    let index = AtomicUsize::new(0);
    let (endpoint, rx) = start_routed_test_server(move |request| {
        let (status, body) = responses
            .get(index.fetch_add(1, Ordering::SeqCst))
            .cloned()
            .unwrap_or(("500 Internal Server Error", String::new()));
        if body.contains("__RESTORE_ID__") {
            let id = request
                .target
                .strip_prefix("/rustfs/admin/v5/kmsRestores?requestId=")
                .expect("restore request");
            (status, body.replace("__RESTORE_ID__", id))
        } else if body.contains("__UPLOAD_ID__") {
            let id = request
                .target
                .split_once("?requestId=")
                .or_else(|| request.target.split_once("/kms-restore-"))
                .expect("upload request")
                .1;
            (status, body.replace("__UPLOAD_ID__", id))
        } else if body.contains("__REQUEST_ID__") {
            let input: Value = serde_json::from_slice(&request.body).expect("request JSON");
            (
                status,
                body.replace(
                    "__REQUEST_ID__",
                    input["requestId"].as_str().expect("request ID"),
                ),
            )
        } else {
            (status, body)
        }
    });
    let mut command = Command::new(rc_binary());
    if !human {
        command.arg("--json");
    }
    let output = command
        .args(["admin", "kms"])
        .args(args)
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .output()
        .unwrap();
    let requests = rx.try_iter().collect::<Vec<_>>();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !stdout.contains("MUST_NOT_APPEAR") && !stderr.contains("MUST_NOT_APPEAR"),
        "{args:?} leaked a credential"
    );
    if human && code == 0 && args.first() == Some(&"reload") && stdout.contains("PARTIAL") {
        assert!(stderr.contains("locally") && stderr.contains("not confirmed"));
    }
    assert_eq!(output.status.code(), Some(code), "{args:?} {stderr}");
    assert_eq!(requests.len(), steps.len(), "{args:?} {stderr}");
    let mut upload_id = "";
    for (r, Step(method, path, _, _)) in requests.iter().zip(steps) {
        assert_eq!(r.method, method);
        let target = if path.starts_with("media/v5/") {
            format!("/rustfs/admin/{path}").replace("__UPLOAD_ID__", upload_id)
        } else {
            format!("/rustfs/admin/v5/{path}")
        };
        if path.ends_with("requestId=") {
            let id = r.target.strip_prefix(&target).expect("requestId query");
            assert_eq!(id.len(), 36);
            assert_eq!(&id[14..15], "4");
            if path == "uploads?requestId=" {
                upload_id = id;
            }
        } else {
            assert_eq!(r.target, target);
        }
        assert!(
            r.headers
                .to_ascii_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
    }
    let text = if code == 0 { stdout } else { stderr };
    let result = if human {
        Value::String(text)
    } else {
        serde_json::from_str(&text).expect("CLI JSON")
    };
    (result, requests)
}
fn ok(args: &[&str], steps: Vec<Step<'_>>) -> (Value, Vec<CapturedAdminRequest>) {
    let mut expected = steps.last().expect("expected a reply").3.clone();
    expected.as_object_mut().unwrap().remove("plaintext_key");
    if args[0] == "status" {
        expected.as_object_mut().unwrap().remove("secret_token");
        expected
            .as_object_mut()
            .unwrap()
            .extend(steps[0].3.as_object().unwrap().clone());
    }
    let (result, requests) = run(args, steps, 0, false);
    assert_eq!(result, expected, "{args:?}");
    (result, requests)
}
fn error(args: &[&str], steps: Vec<Step<'_>>, code: i32, kind: &str) {
    let (v, _) = run(args, steps, code, false);
    assert_eq!(v["code"], code);
    assert_eq!(v["details"]["type"], kind);
}
fn refused(args: &[&str]) {
    run(args, vec![], 2, true);
}
fn body(requests: &[CapturedAdminRequest]) -> Value {
    serde_json::from_slice(&requests.last().expect("mutation").body).expect("JSON body")
}

#[test]
fn kms_status_json_is_typed_and_redacts_unrecognized_secret_fields() {
    let mut diagnostics = status();
    diagnostics["secret_token"] = json!("MUST_NOT_APPEAR");
    let (v, _) = ok(
        &["status", "myalias"],
        vec![get("kms", kms()), get("kms/status", diagnostics)],
    );
    assert_eq!(v["state"], "RUNNING");
    assert_eq!(v["capabilities"]["rewrap"], true);
    assert_eq!(v["capabilities"]["productionSupported"], true);
    assert_eq!(v["defaultKey"], "kmsKeys/archive%2Fkey");
}

#[test]
fn kms_status_unconfigured_is_a_successful_human_result() {
    let (v, _) = run(
        &["status", "myalias"],
        vec![get(
            "kms",
            json!({"name":"kms","provider":"unknown","state":"NOT_CONFIGURED","etag":TAG}),
        )],
        0,
        true,
    );
    assert!(v.as_str().unwrap().contains("NOT_CONFIGURED"));
}

#[test]
fn kms_key_list_json_preserves_pagination_and_encoded_marker() {
    let result = json!({"kmsKeys":[key("archive%2Fkey")],"nextPageToken":"next/key"});
    let (v, _) = ok(
        &[
            "key",
            "list",
            "myalias",
            "--limit",
            "25",
            "--marker",
            "marker/with space",
        ],
        vec![get(
            "kmsKeys?pageSize=25&pageToken=marker%2Fwith%20space",
            result,
        )],
    );
    assert_eq!(v["nextPageToken"], "next/key");
    assert_eq!(v["kmsKeys"][0]["name"], "kmsKeys/archive%2Fkey");
}

#[test]
fn kms_key_status_resolves_default_key_without_exporting_key_material() {
    let mut k = key("archive%2Fkey");
    k["plaintext_key"] = json!("MUST_NOT_APPEAR");
    let (v, _) = ok(
        &["key", "status", "myalias"],
        vec![
            get("kms", kms()),
            capabilities(),
            get("kmsKeys/archive%2Fkey", k),
        ],
    );
    assert_eq!(v["name"], "kmsKeys/archive%2Fkey");
    assert_eq!(v["state"], "ENABLED");

    let bare_kms = json!({"name":"kms","state":"RUNNING","provider":"local","defaultKey":"rustfs-master-key","etag":TAG});
    let bare_key = key("rustfs-master-key");
    let (v, _) = ok(
        &["key", "status", "myalias"],
        vec![
            get("kms", bare_kms),
            get("kmsKeys/rustfs-master-key", bare_key),
        ],
    );
    assert_eq!(v["name"], "kmsKeys/rustfs-master-key");
    assert_eq!(v["state"], "ENABLED");
}

#[test]
fn kms_status_and_key_list_map_permission_and_route_absence() {
    for (args, path) in [
        (&["status", "myalias"][..], "kms"),
        (&["key", "list", "myalias"][..], "kmsKeys?pageSize=100"),
    ] {
        for (status, code, kind) in [
            ("403 Forbidden", 4, "auth_error"),
            ("404 Not Found", 5, "not_found"),
            ("501 Not Implemented", 7, "unsupported_feature"),
        ] {
            error(args, vec![failure("GET", path, status)], code, kind);
        }
    }
}

#[test]
fn kms_key_status_preserves_missing_key_and_malformed_exit_codes() {
    for (step, code) in [
        (failure("GET", "kmsKeys/missing-key", "404 Not Found"), 5),
        (get("kmsKeys/missing-key", json!({})), 1),
    ] {
        run(
            &["key", "status", "myalias", "missing-key"],
            vec![step],
            code,
            true,
        );
    }
}

#[test]
fn kms_key_create_posts_validated_metadata_and_emits_typed_result() {
    let mut k = key("key-123");
    k["plaintext_key"] = json!("MUST_NOT_APPEAR");
    let (v, r) = ok(
        &[
            "key",
            "create",
            "myalias",
            "--name",
            "archive",
            "--description",
            "Archive key",
            "--tag",
            "environment=prod",
        ],
        vec![post("kmsKeys?requestId=", k)],
    );
    assert_eq!(v["name"], "kmsKeys/key-123");
    assert_eq!(
        body(&r),
        json!({"description":"Archive key","tags":[{"key":"environment","value":"prod"},{"key":"name","value":"archive"}]})
    );
}

#[test]
fn kms_key_create_rejects_invalid_tags_and_maps_safe_typed_errors() {
    refused(&["key", "create", "myalias", "--tag", "missing-separator"]);
    for (s, c, t) in [
        ("409 Conflict", 6, "conflict"),
        ("403 Forbidden", 4, "auth_error"),
    ] {
        error(
            &["key", "create", "myalias"],
            vec![failure("POST", "kmsKeys?requestId=", s)],
            c,
            t,
        );
    }
}

#[test]
fn kms_key_delete_schedules_and_immediately_deletes_only_with_explicit_confirmation() {
    let args = ["key", "delete", "myalias", "key-123"];
    refused(&args);
    refused(&[&args[..], &["--immediate", "--yes"]].concat());
    refused(
        &[
            &args[..],
            &["--immediate", "--yes", "--confirm-key-id", "wrong-key"],
        ]
        .concat(),
    );
    let mut pending = key("key-123");
    pending["state"] = json!("PENDING_DELETION");
    let (v, r) = ok(
        &[&args[..], &["--pending-window-days", "7", "--yes"]].concat(),
        vec![
            get("kmsKeys/key-123", key("key-123")),
            post("kmsKeys/key-123:scheduleDeletion", pending),
        ],
    );
    assert_eq!(v["state"], "PENDING_DELETION");
    let b = body(&r);
    assert_eq!(b["pendingWindowInDays"], 7);
    assert_eq!(b["etag"], TAG);
    assert!(b["requestId"].is_string());
    assert!(b.get("confirmKeyId").is_none());
    let (_, r) = ok(
        &[&args[..], &["--immediate", "--yes", "--confirm-immediate"]].concat(),
        vec![
            get("kmsKeys/key-123", key("key-123")),
            post("kmsKeys/key-123:destroy", json!({})),
        ],
    );
    assert_eq!(body(&r), json!({"confirmKeyId":"key-123","etag":TAG}));
}

#[test]
fn kms_key_delete_preserves_missing_key_exit_code() {
    error(
        &["key", "delete", "myalias", "missing", "--yes"],
        vec![failure("GET", "kmsKeys/missing", "404 Not Found")],
        5,
        "not_found",
    );
}

#[test]
fn kms_key_cancel_deletion_posts_key_id_and_maps_unavailable_and_malformed() {
    let args = ["key", "cancel-deletion", "myalias", "key-123"];
    let prior = || get("kmsKeys/key-123", key("key-123"));
    error(
        &args,
        vec![
            prior(),
            failure(
                "POST",
                "kmsKeys/key-123:cancelDeletion",
                "412 Precondition Failed",
            ),
        ],
        6,
        "conflict",
    );
    let (v, r) = ok(
        &args,
        vec![
            prior(),
            post("kmsKeys/key-123:cancelDeletion", key("key-123")),
        ],
    );
    assert_eq!(v["state"], "ENABLED");
    let b = body(&r);
    assert_eq!(b["etag"], TAG);
    assert!(b["requestId"].is_string());
    error(
        &args,
        vec![
            prior(),
            failure("POST", "kmsKeys/key-123:cancelDeletion", "503 Unavailable"),
        ],
        3,
        "network_error",
    );
    error(
        &args,
        vec![get("kmsKeys/key-123", json!({"name":"kmsKeys/key-123"}))],
        1,
        "general_error",
    );
}

#[test]
fn kms_aws_capabilities_unreadable_keys_and_impact_satisfy_contract() {
    let mut aws = kms();
    aws["provider"] = json!("aws");
    let mut diag = status();
    diag["provider"] = json!("aws");
    diag["capabilities"]["rewrap"] = json!(false);
    let (human, _) = run(
        &["status", "myalias"],
        vec![get("kms", aws), get("kms/status", diag)],
        0,
        true,
    );
    let text = human.as_str().unwrap();
    assert!(text.contains("aws") && text.contains("rewrap") && text.contains("false"));
    let list = || {
        get(
            "kmsKeys?pageSize=100",
            json!({"kmsKeys":[],"unreadableKeyIds":["corrupt-key-a"]}),
        )
    };
    let (human, _) = run(&["key", "list", "myalias"], vec![list()], 0, true);
    let text = human.as_str().unwrap();
    assert!(
        text.contains("corrupt-key-a")
            && text.contains("unreadable")
            && !text.contains("No KMS keys found")
    );
    let (v, _) = ok(&["key", "list", "myalias"], vec![list()]);
    assert_eq!(v["unreadableKeyIds"][0], "corrupt-key-a");
    let mut impacted = key("key-1");
    impacted["impact"] =
        json!({"completeness":"exact","coverage":{"scanned":[],"notScanned":[]},"references":[]});
    let (v, _) = ok(
        &["key", "status", "myalias", "key-1", "--impact"],
        vec![get("kmsKeys/key-1?includeImpact=true", impacted)],
    );
    assert_eq!(v["impact"]["completeness"], "exact");
}

#[test]
fn kms_lifecycle_metadata_reload_clear_cache_backup_restore_and_rekey_use_v5() {
    let commands: &[(&[&str], &str, &str)] = &[
        (
            &["rotate", "myalias", "key-1"],
            "POST",
            "kmsKeys/key-1:rotate",
        ),
        (
            &["enable", "myalias", "key-1"],
            "POST",
            "kmsKeys/key-1:enable",
        ),
        (
            &["disable", "myalias", "key-1"],
            "POST",
            "kmsKeys/key-1:disable",
        ),
        (
            &[
                "set-description",
                "myalias",
                "key-1",
                "--description",
                "Archive",
            ],
            "PATCH",
            "kmsKeys/key-1?updateMask=description&requestId=",
        ),
        (
            &["tag", "myalias", "key-1", "--tag", "env=prod"],
            "POST",
            "kmsKeys/key-1:addTags",
        ),
        (
            &["untag", "myalias", "key-1", "--tag-key", "env"],
            "POST",
            "kmsKeys/key-1:removeTags",
        ),
    ];
    for (args, method, path) in commands {
        let response = if args[0] == "rotate" {
            op("rotate-kms-key")
        } else {
            key("key-1")
        };
        let (_, requests) = ok(
            &[&["key"][..], *args].concat(),
            vec![
                get("kmsKeys/key-1", key("key-1")),
                Step(method, path, "200 OK", response),
            ],
        );
        let b = body(&requests);
        assert_eq!(b["etag"], TAG);
        match args[0] {
            "set-description" => {
                assert_eq!(b["description"], "Archive");
                assert_eq!(b["name"], "kmsKeys/key-1");
            }
            "tag" => assert_eq!(b["tags"], json!([{"key":"env","value":"prod"}])),
            "untag" => assert_eq!(b["tagKeys"], json!(["env"])),
            _ => assert!(b["requestId"].is_string()),
        }
    }
    let (_, r) = ok(
        &["reload", "myalias"],
        vec![get("kms", kms()), post("kms:reload", op("reload-kms"))],
    );
    assert_eq!(body(&r)["etag"], TAG);
    ok(
        &["clear-cache", "myalias"],
        vec![post(
            "kms:clearCache",
            json!({"accepted":true,"state":"CLEARED"}),
        )],
    );
    ok(
        &["backup", "status", "myalias", "--artifact"],
        vec![get(
            "kms/backupStatus",
            json!({"name":"kms/backupStatus","state":"READY"}),
        )],
    );
    let (_, r) = ok(
        &[
            "backup",
            "create",
            "myalias",
            "--artifact",
            "--backup-id",
            "bundle-1",
        ],
        vec![post("kmsBackups?requestId=", op("create-kms-backup"))],
    );
    assert_eq!(body(&r), json!({"backupId":"bundle-1"}));
    let preview = || {
        post(
            "kmsRestores:validate",
            json!({"valid":true,"planId":"plan","changes":[{"field":"confirmBackupId","message":"bundle-1"},{"field":"confirmConflictPolicy","message":"RESTORE_INTO_EMPTY_TARGET"},{"field":"observedGeneration","message":"7"}]}),
        )
    };
    error(
        &[
            "restore",
            "myalias",
            UPLOAD,
            "--confirm-backup-id",
            "changed",
            "--confirm-conflict-policy",
            "restore-into-empty-target",
        ],
        vec![preview()],
        6,
        "conflict",
    );
    let (_, r) = ok(&["restore", "myalias", UPLOAD], vec![preview()]);
    assert_eq!(body(&r)["upload"], format!("uploads/{UPLOAD}"));
    let mut completed = archive_receipt("__RESTORE_ID__", "SUCCEEDED", "COMPLETED");
    completed["response"]["progress"]["private"] = json!("MUST_NOT_APPEAR");
    completed["metadata"]["private"] = json!("MUST_NOT_APPEAR");
    completed["diagnostic"] = json!("MUST_NOT_APPEAR");
    let (result, r) = run(
        &[
            "restore",
            "myalias",
            UPLOAD,
            "--confirm-backup-id",
            "bundle-1",
            "--confirm-conflict-policy",
            "restore-into-empty-target",
        ],
        vec![preview(), post(ARCHIVE_APPLY, completed)],
        0,
        false,
    );
    assert_eq!(
        result,
        archive_receipt(restore_id(&r), "SUCCEEDED", "COMPLETED")
    );
    let b = body(&r);
    assert_eq!(b["planId"], "plan");
    assert_eq!(b["observedGeneration"], "7");
    assert_eq!(b["confirmBackupId"], "bundle-1");
    let (_, r) = ok(
        &[
            "restore",
            "abort",
            "myalias",
            "--operation",
            RESTORE,
            "--confirm-target-key-dir",
            "/var/lib/kms",
        ],
        vec![
            get(&format!("operations/{RESTORE}"), archive_incomplete()),
            post(
                "kmsRestores/00000000-0000-4000-8000-000000000002:abort",
                archive_canceled(),
            ),
        ],
    );
    assert_eq!(body(&r)["confirmTargetKeyDir"], "/var/lib/kms");
    assert_eq!(body(&r)["etag"], TAG);
    let (_, r) = ok(
        &["rekey", "start", "myalias", "--bucket", "archive"],
        vec![post("kms:rekey", op("rekey-kms"))],
    );
    assert_eq!(body(&r)["buckets"], json!(["archive"]));
    let job =
        json!({"operation":"operations/rekey-kms-1","name":"kms/rekeyStatus","state":"RUNNING"});
    ok(
        &["rekey", "status", "myalias"],
        vec![get("kms/rekeyStatus?view=FULL", job.clone())],
    );
    ok(
        &["rekey", "cancel", "myalias"],
        vec![
            get("kms/rekeyStatus", job),
            post("operations/rekey-kms-1:cancel", json!({"accepted":true})),
        ],
    );
    refused(&["restore", "myalias", UPLOAD, "--yes"]);
    refused(&[
        "restore",
        "myalias",
        UPLOAD,
        "--confirm-backup-id",
        "bundle-1",
    ]);
    refused(&["restore", "abort", "myalias", "--operation", RESTORE]);
}

const PLAN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const LOCAL_VALIDATE: &str = "kmsLocalRestores:validate";
const LOCAL_APPLY: &str = "kmsLocalRestores?requestId=";
const LOCAL_ARGS: &[&str] = &[
    "restore",
    "myalias",
    "bundle-1",
    "--confirm-backup-id",
    "backup-1",
    "--confirm-conflict-policy",
    "restore-into-empty-target",
];

fn local_preview() -> Value {
    json!({"planId":PLAN,"report":{"backupId":"backup-1","targetDeploymentIdentity":"deployment-a","blockers":[],"conflicts":[],"externalMismatches":[]}})
}

#[test]
fn kms_local_backup_status_create_and_abort_use_the_original_arguments() {
    let status = json!({"serviceStatus":"Configured","backend":"local","responsibility":"full-material",
        "exportSupported":true,"deploymentIdentity":"deployment-a","backupRoot":"/backup","backupKekConfigured":true,
        "backupKekId":"kek-1","backupKekVersion":1,"targetKeyDir":"/keys"});
    let mut raw = status.clone();
    raw["backupKek"] = json!("MUST_NOT_APPEAR");
    let (output, _) = run(
        &["backup", "status", "myalias"],
        vec![get("kms/localBackupStatus", raw)],
        0,
        false,
    );
    assert_eq!(output, status);
    let backup = json!({"backupId":"backup-1","snapshotGeneration":u64::MAX.to_string(),"deploymentIdentity":"deployment-a",
        "artifactCount":4,"manifestDigest":PLAN,"backupKekId":"kek-1","backupKekVersion":1,"sanitizedConfigIncluded":true});
    for (args, expected) in [
        (&["backup", "create", "myalias"][..], json!({})),
        (
            &["backup", "create", "myalias", "--backup-id", "backup-1"][..],
            json!({"backupId":"backup-1"}),
        ),
    ] {
        let (_, r) = ok(
            args,
            vec![post("kmsLocalBackups?requestId=", backup.clone())],
        );
        assert_eq!(body(&r), expected);
    }
    let (_, r) = ok(
        &[
            "restore",
            "abort",
            "myalias",
            "--confirm-target-key-dir",
            "/keys",
        ],
        vec![post(
            "kmsLocalRestores:abort?requestId=",
            json!({"targetKeyDir":"/keys","aborted":true}),
        )],
    );
    assert_eq!(body(&r), json!({"confirmTargetKeyDir":"/keys"}));
    refused(&["restore", "abort", "myalias"]);
    refused(&[
        "restore",
        "abort",
        "myalias",
        "--confirm-target-key-dir",
        "  ",
    ]);
}

#[test]
fn kms_local_preview_preserves_uint64_and_confirms_the_same_plan_only_once() {
    let generation = u64::MAX.to_string();
    let input = json!({"bundle":"bundle-1","observedGeneration":generation});
    let (_, reads) = ok(
        &[
            "restore",
            "myalias",
            "bundle-1",
            "--observed-generation",
            &generation,
        ],
        vec![post(LOCAL_VALIDATE, local_preview())],
    );
    assert_eq!(body(&reads), input);
    let args = [LOCAL_ARGS, &["--observed-generation", generation.as_str()]].concat();
    let (_, writes) = ok(
        &args,
        vec![
            post(LOCAL_VALIDATE, local_preview()),
            post(
                LOCAL_APPLY,
                json!({"backupId":"backup-1","snapshotGeneration":generation,"restoredKeyIds":["key-1"],"saltRestored":true,"resumed":false}),
            ),
        ],
    );
    assert_eq!(body(&writes[..1]), input);
    assert_eq!(
        body(&writes),
        json!({"bundle":"bundle-1","observedGeneration":generation,"planId":PLAN,"confirmBackupId":"backup-1","confirmConflictPolicy":"restore-into-empty-target"})
    );
    let (_, r) = ok(
        &["restore", "myalias", UPLOAD, "--local"],
        vec![post(LOCAL_VALIDATE, local_preview())],
    );
    assert_eq!(body(&r), json!({"bundle":UPLOAD}));
}

#[test]
fn kms_local_restore_never_reinterprets_denial_conflict_or_incomplete_previews() {
    let mut blocked = local_preview();
    blocked.as_object_mut().unwrap().remove("planId");
    blocked["report"]["blockers"] =
        json!([{"code":"deployment-mismatch","detail":"Wrong deployment"}]);
    let (_, r) = ok(
        &["restore", "myalias", "bundle-1"],
        vec![post(LOCAL_VALIDATE, blocked.clone())],
    );
    assert_eq!(body(&r), json!({"bundle":"bundle-1"}));
    error(
        LOCAL_ARGS,
        vec![post(LOCAL_VALIDATE, blocked)],
        6,
        "conflict",
    );
    let mut mismatched = local_preview();
    mismatched["report"]["backupId"] = json!("different");
    error(
        LOCAL_ARGS,
        vec![post(LOCAL_VALIDATE, mismatched)],
        6,
        "conflict",
    );
    for path in [
        "/planId",
        "/report/blockers",
        "/report/externalMismatches",
        "/report/conflicts",
    ] {
        let mut preview = local_preview();
        *preview.pointer_mut(path).unwrap() = Value::Null;
        run(LOCAL_ARGS, vec![post(LOCAL_VALIDATE, preview)], 1, true);
    }
    error(
        LOCAL_ARGS,
        vec![failure("POST", LOCAL_VALIDATE, "403 Forbidden")],
        4,
        "auth_error",
    );
    error(
        LOCAL_ARGS,
        vec![
            post(LOCAL_VALIDATE, local_preview()),
            failure("POST", LOCAL_APPLY, "412 Precondition Failed"),
        ],
        6,
        "conflict",
    );
    error(
        &["backup", "create", "myalias"],
        vec![failure(
            "POST",
            "kmsLocalBackups?requestId=",
            "403 Forbidden",
        )],
        4,
        "auth_error",
    );
    error(
        &[
            "restore",
            "abort",
            "myalias",
            "--confirm-target-key-dir",
            "/keys",
        ],
        vec![failure(
            "POST",
            "kmsLocalRestores:abort?requestId=",
            "403 Forbidden",
        )],
        4,
        "auth_error",
    );
}

#[test]
fn kms_restore_never_treats_a_malformed_or_incomplete_archive_as_a_local_bundle() {
    for id in [
        "kms-restore-invalid",
        "create-kms-backup-bad",
        RESTORE,
        "kms-restore-00000000-0000-0000-0000-000000000000",
    ] {
        refused(&["restore", "myalias", id]);
    }
    let backup = "create-kms-backup-00000000-0000-4000-8000-000000000001";
    let operation = format!("operations/{backup}");
    error(
        &["restore", "myalias", backup],
        vec![get(&operation, op("create-kms-backup"))],
        6,
        "conflict",
    );
    error(
        &["restore", "myalias", UPLOAD],
        vec![failure(
            "POST",
            "kmsRestores:validate",
            "412 Precondition Failed",
        )],
        6,
        "conflict",
    );
    refused(&[
        "restore",
        "abort",
        "myalias",
        "--operation",
        backup,
        "--confirm-target-key-dir",
        "/keys",
    ]);
}

#[test]
fn kms_key_status_keeps_issuance_metadata_without_echoing_unrecognized_fields() {
    let mut detail = key("key-1");
    detail["createTime"] = json!("2026-12-20T10:20:30.123Z");
    detail["origin"] = json!("AWS_KMS");
    detail["keyManager"] = json!("CUSTOMER");
    detail["plaintext_key"] = json!("MUST_NOT_APPEAR");
    ok(
        &["key", "status", "myalias", "key-1"],
        vec![get("kmsKeys/key-1", detail.clone())],
    );
    detail["createTime"] = json!("1700000000");
    run(
        &["key", "status", "myalias", "key-1"],
        vec![get("kmsKeys/key-1", detail)],
        1,
        true,
    );
}

#[test]
fn kms_reload_local_success_warns_only_for_the_matching_partial_receipt() {
    let receipt = json!({"name":format!("operations/reload-kms-__REQUEST_ID__-{}",TAG.trim_matches('"')),"done":true,
        "metadata":{"state":"PARTIAL","target":"kms","resultsAvailable":false,"cancelable":false,"peerError":"MUST_NOT_APPEAR"},
        "response":kms(),"diagnostic":"MUST_NOT_APPEAR"});
    for human in [false, true] {
        let (out, requests) = run(
            &["reload", "myalias"],
            vec![get("kms", kms()), post("kms:reload", receipt.clone())],
            0,
            human,
        );
        assert!(out.to_string().contains("PARTIAL"));
        if !human {
            assert_eq!(
                out["name"],
                format!(
                    "operations/reload-kms-{}-{}",
                    body(&requests)["requestId"].as_str().unwrap(),
                    TAG.trim_matches('"')
                )
            );
            assert_eq!(out["response"], kms());
        }
    }
    for (pointer, bad) in [
        ("/done", json!(false)),
        ("/metadata/target", json!("other")),
        ("/name", json!("operations/reload-kms-other")),
        ("/metadata/state", json!("FAILED")),
        ("/response/state", json!("ERROR")),
    ] {
        let mut malformed = receipt.clone();
        *malformed.pointer_mut(pointer).unwrap() = bad;
        run(
            &["reload", "myalias"],
            vec![get("kms", kms()), post("kms:reload", malformed)],
            1,
            true,
        );
    }
}

#[test]
fn kms_local_preview_projects_only_sanitized_configuration_and_mismatch_details() {
    let mut preview = local_preview();
    preview.as_object_mut().unwrap().remove("planId");
    preview["report"]["externalMismatches"] = json!([{"dependency":"local-master-key","expected":"MUST_NOT_APPEAR","observed":"MUST_NOT_APPEAR"}]);
    let summary = json!({"formatVersion":1,"backend":"local","defaultKeyId":null,"allowInsecureDevDefaults":false,"timeoutSecs":5,"retryAttempts":2,"enableCache":true,
        "backendReference":{"kind":"local","keyDir":"/keys","filePermissions":null,"masterKeyConfigured":true,"masterKey":"MUST_NOT_APPEAR"},"credentials":"MUST_NOT_APPEAR"});
    preview["configComparison"] =
        json!({"bundle":summary,"current":summary,"identical":true,"kek":"MUST_NOT_APPEAR"});
    let (out, _) = run(
        &["restore", "myalias", "bundle-1"],
        vec![post(LOCAL_VALIDATE, preview.clone())],
        0,
        false,
    );
    assert_eq!(
        out["configComparison"]["bundle"]["backendReference"]["keyDir"],
        "/keys"
    );
    assert_eq!(
        out["report"]["externalMismatches"][0]["observed"],
        "does not match"
    );
    error(
        LOCAL_ARGS,
        vec![post(LOCAL_VALIDATE, preview)],
        6,
        "conflict",
    );
    let (out, _) = run(
        &[
            "restore",
            "abort",
            "myalias",
            "--confirm-target-key-dir",
            "/keys",
        ],
        vec![post(
            "kmsLocalRestores:abort?requestId=",
            json!({"targetKeyDir":"/other","aborted":true}),
        )],
        3,
        false,
    );
    assert_eq!(out["details"]["retryable"], false);
}

#[test]
fn kms_restore_stages_only_the_completed_operations_own_artifact_and_ready_upload() {
    const BACKUP: &str = "create-kms-backup-00000000-0000-4000-8000-000000000001";
    const RECEIPT: &str = "operations/create-kms-backup-00000000-0000-4000-8000-000000000001";
    const ARTIFACT: &str = "artifacts/kms-backup-00000000-0000-4000-8000-000000000001";
    const SHA256: &str = "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a";
    let args = &["restore", "myalias", BACKUP];
    let operation = json!({"name":RECEIPT,"done":true,"metadata":{"target":"kmsBackups","state":"SUCCEEDED"},"response":{"name":"kmsBackups/backup-1",
        "artifact":{"name":ARTIFACT,"sizeBytes":"2","mediaType":"application/zip","sha256":SHA256}}});
    let mut other = operation.clone();
    other["response"]["artifact"]["name"] =
        json!("artifacts/kms-backup-00000000-0000-4000-8000-000000000002");
    run(args, vec![get(RECEIPT, other)], 1, true);
    let upload = json!({"name":"uploads/kms-restore-__UPLOAD_ID__","purpose":"KMS_RESTORE","target":"kmsRestores","state":"PENDING","sizeBytes":"2","sha256":SHA256});
    let archive = format!("media/v5/{ARTIFACT}");
    let steps = || vec![get(RECEIPT, operation.clone()), get(&archive, json!({}))];
    let mut wrong = upload.clone();
    wrong["name"] = json!(format!("uploads/{UPLOAD}"));
    let mut incomplete = steps();
    incomplete.push(post("uploads?requestId=", wrong));
    run(args, incomplete, 1, true);
    for state in ["PENDING", "READY"] {
        let mut steps = steps();
        let receipt = json!({"name":"uploads/kms-restore-__UPLOAD_ID__","sizeBytes":"2","sha256":SHA256,"state":state});
        steps.push(post("uploads?requestId=", upload.clone()));
        steps.push(Step(
            "PUT",
            "media/v5/uploads/kms-restore-__UPLOAD_ID__",
            "200 OK",
            receipt,
        ));
        if state == "PENDING" {
            run(args, steps, 1, true);
            continue;
        }
        steps.push(post("kmsRestores:validate",json!({"valid":true,"planId":PLAN,"changes":[{"field":"confirmBackupId","message":"backup-1"},{"field":"confirmConflictPolicy","message":"RESTORE_INTO_EMPTY_TARGET"},{"field":"observedGeneration","message":"3"}]})));
        let (_, requests) = ok(args, steps);
        let id = requests[2].target.split_once("?requestId=").unwrap().1;
        assert_eq!(requests[3].body, b"{}");
        assert_eq!(
            body(&requests),
            json!({"upload":format!("uploads/kms-restore-{id}")})
        );
    }
}

// The routed server closes the connection before the promised content length
// after reading and capturing the whole signed request.
const TRUNCATED: &str = "200 OK\r\ncontent-length: 65536\r\nconnection: close\r\n\r\n";
const LOCAL_ID: &str = "9eff3ed2-b47e-4eea-9244-785e3cdbc957";
const LOCAL_ABORT: &[&str] = &[
    "restore",
    "abort",
    "myalias",
    "--confirm-target-key-dir",
    "/private/target",
];
const ARCHIVE_ABORT: &[&str] = &[
    "restore",
    "abort",
    "myalias",
    "--operation",
    RESTORE,
    "--confirm-target-key-dir",
    "/var/lib/kms",
];

#[test]
fn kms_local_lost_responses_preserve_the_original_request_and_restore_plan() {
    let restore = [LOCAL_ARGS, &["--observed-generation", "7"]].concat();
    for (args, path, receipt) in [
        (
            &["backup", "create", "myalias"][..],
            "kmsLocalBackups?requestId=",
            json!({"backupId":"generated-bundle","snapshotGeneration":"8","deploymentIdentity":"deployment-a",
                "artifactCount":4,"manifestDigest":PLAN,"backupKekId":"kek-1","backupKekVersion":1,"sanitizedConfigIncluded":true}),
        ),
        (
            LOCAL_ABORT,
            "kmsLocalRestores:abort?requestId=",
            json!({"targetKeyDir":"/private/target","aborted":true}),
        ),
        (
            &restore,
            LOCAL_APPLY,
            json!({"backupId":"backup-1","snapshotGeneration":"8","restoredKeyIds":["key-1"],"saltRestored":true,"resumed":false}),
        ),
    ] {
        let mut steps = vec![];
        if path == LOCAL_APPLY {
            steps.push(post(LOCAL_VALIDATE, local_preview()));
        }
        steps.push(failure("POST", path, TRUNCATED));
        let (error, first) = run(args, steps, 3, false);
        assert_eq!(error["details"]["retryable"], false);
        let message = error.to_string();
        let write = first.last().unwrap();
        let id = write.target.split_once("?requestId=").unwrap().1;
        assert!(message.contains(&format!("--request-id {id}")));
        assert!(!message.contains("/private/target") && !message.contains("bundle-1"));
        let mut retry = [args, &["--request-id", id]].concat();
        if path == LOCAL_APPLY {
            assert!(message.contains(&format!("--plan-id {PLAN}")));
            retry.extend(["--plan-id", PLAN]);
        }
        let (_, second) = ok(&retry, vec![post(path, receipt)]);
        assert_eq!(second[0].target, write.target);
        assert_eq!(second[0].body, write.body);
    }
}

#[test]
fn kms_local_replay_controls_are_scoped_and_never_refresh_a_conflicting_plan() {
    let id = ["--request-id", LOCAL_ID];
    let replay = ["--request-id", LOCAL_ID, "--plan-id", PLAN];
    let mut archive = LOCAL_ARGS.to_vec();
    archive[2] = UPLOAD;
    for args in [
        &["backup", "create", "myalias", "--artifact"][..],
        ARCHIVE_ABORT,
        &LOCAL_ARGS[..3],
        &["restore", "myalias", "bundle-1", "--dry-run"],
        &archive,
    ] {
        refused(&[args, &id].concat());
    }
    refused(&[&archive[..], &replay].concat());
    for invalid in [
        "",
        "malformed",
        "9eff3ed2-b47e-1eea-9244-785e3cdbc957",
        "9EFF3ED2-B47E-4EEA-9244-785E3CDBC957",
    ] {
        for args in [
            &["backup", "create", "myalias"][..],
            LOCAL_ABORT,
            LOCAL_ARGS,
        ] {
            refused(&[args, &["--request-id", invalid]].concat());
        }
    }
    refused(&[LOCAL_ARGS, &["--plan-id", PLAN]].concat());
    refused(&[LOCAL_ARGS, &id, &["--plan-id", "invalid"]].concat());
    refused(&[&LOCAL_ARGS[..3], &replay].concat());
    refused(&[&LOCAL_ARGS[..5], &replay].concat());
    let (_, writes) = run(
        &[LOCAL_ARGS, &id].concat(),
        vec![
            post(LOCAL_VALIDATE, local_preview()),
            failure("POST", LOCAL_APPLY, "503 Service Unavailable"),
        ],
        3,
        true,
    );
    assert!(writes[1].target.ends_with(LOCAL_ID));
    let (result, requests) = run(
        &[LOCAL_ARGS, &replay].concat(),
        vec![failure("POST", LOCAL_APPLY, "409 Conflict")],
        6,
        false,
    );
    assert_eq!(result["details"]["type"], "conflict");
    assert!(requests[0].target.ends_with(LOCAL_ID));
    assert_eq!(requests[0].body, writes[1].body);
}

const ARCHIVE_APPLY: &str = "kmsRestores?requestId=";

fn restore_id(requests: &[CapturedAdminRequest]) -> &str {
    requests
        .last()
        .unwrap()
        .target
        .split_once("?requestId=")
        .unwrap()
        .1
}

fn archive_receipt(id: &str, state: &str, progress: &str) -> Value {
    let name = format!("kmsRestores/{id}");
    json!({"name":format!("operations/create-kms-restore-{id}"),"done":true,
        "metadata":{"target":name,"state":state,"cancelable":false,"resultsAvailable":false},
        "response":{"name":name,"progress":{"state":progress},"etag":TAG}})
}

fn archive_incomplete() -> Value {
    archive_receipt(
        RESTORE.strip_prefix("create-kms-restore-").unwrap(),
        "PARTIAL",
        "INCOMPLETE",
    )
}

fn archive_canceled() -> Value {
    json!({"name":"kmsRestores/00000000-0000-4000-8000-000000000002",
        "progress":{"state":"CANCELED"},"etag":format!("\"{PLAN}\"")})
}

#[test]
fn kms_archive_abort_requires_a_new_cancelled_receipt_for_the_same_restore() {
    let op = format!("operations/{RESTORE}");
    let path = "kmsRestores/00000000-0000-4000-8000-000000000002:abort";
    for (pointer, bad, code) in [
        ("/metadata", Value::Null, 6),
        ("/metadata/target", json!("kmsRestores/another"), 6),
        ("/response/etag", json!("malformed"), 1),
    ] {
        let mut incomplete = archive_incomplete();
        *incomplete.pointer_mut(pointer).unwrap() = bad;
        run(ARCHIVE_ABORT, vec![get(&op, incomplete)], code, true);
    }
    for (pointer, bad) in [
        ("", json!({"accepted":true})),
        (
            "/name",
            json!("kmsRestores/00000000-0000-4000-8000-000000000003"),
        ),
        ("/progress/state", json!("INCOMPLETE")),
        ("/etag", Value::Null),
        ("/etag", json!("\"invalid\"")),
        ("/etag", json!(TAG)),
    ] {
        let mut malformed = archive_canceled();
        *malformed.pointer_mut(pointer).unwrap() = bad;
        let (out, _) = run(
            ARCHIVE_ABORT,
            vec![get(&op, archive_incomplete()), post(path, malformed)],
            3,
            false,
        );
        assert_eq!(out["details"]["retryable"], false);
        assert!(out.to_string().contains(&op));
    }
    let mut canceled = archive_canceled();
    canceled["diagnostic"] = json!("MUST_NOT_APPEAR");
    let (out, _) = run(
        ARCHIVE_ABORT,
        vec![get(&op, archive_incomplete()), post(path, canceled)],
        0,
        false,
    );
    assert_eq!(out, archive_canceled());
}

fn check_archive_error(submit: Step<'_>, code: i32) {
    let mut args = LOCAL_ARGS.to_vec();
    args[2] = UPLOAD;
    let preview = json!({"valid":true,"planId":PLAN,"changes":[
        {"field":"confirmBackupId","message":"backup-1"},
        {"field":"confirmConflictPolicy","message":"RESTORE_INTO_EMPTY_TARGET"},
        {"field":"observedGeneration","message":"7"}]});
    let (out, sent) = run(
        &args,
        vec![post("kmsRestores:validate", preview), submit],
        code,
        false,
    );
    let id = restore_id(&sent);
    let text = out.to_string();
    assert!(text.contains(&format!("operations/create-kms-restore-{id}")));
    assert!(!text.contains(RESTORE) && !text.contains(UPLOAD) && !text.contains(PLAN));
    if code == 3 {
        assert_eq!(out["details"]["retryable"], false);
    }
}

#[test]
fn kms_partial_archive_restore_keeps_the_operation_for_manual_recovery() {
    let mut partial = archive_receipt("__RESTORE_ID__", "PARTIAL", "INCOMPLETE");
    partial["diagnostic"] = json!("MUST_NOT_APPEAR");
    check_archive_error(post(ARCHIVE_APPLY, partial), 1);
    for (state, code) in [("FAILED", 13), ("CANCELLED", 1)] {
        let mut failed = archive_receipt("__RESTORE_ID__", state, "");
        failed.as_object_mut().unwrap().remove("response");
        failed["error"] = json!({"code":code,"message":"MUST_NOT_APPEAR","details":[]});
        check_archive_error(post(ARCHIVE_APPLY, failed), 1);
    }
}

#[test]
fn kms_archive_restore_never_points_at_a_different_operation_or_accepts_uncertain_results() {
    check_archive_error(post(ARCHIVE_APPLY, archive_incomplete()), 3);
    for (state, progress) in [("SUCCEEDED", "COMPLETED"), ("PARTIAL", "INCOMPLETE")] {
        let receipt = archive_receipt("__RESTORE_ID__", state, progress);
        for (pointer, bad) in [
            ("/name", json!(format!("operations/{RESTORE}"))),
            ("/done", json!(false)),
            ("/metadata/target", json!("kmsRestores/another")),
            ("/metadata/resultsAvailable", json!(true)),
            ("/metadata/cancelable", json!(true)),
            ("/response/name", json!("kmsRestores/another")),
            (
                "/response/progress/state",
                json!(if state == "SUCCEEDED" {
                    "INCOMPLETE"
                } else {
                    "COMPLETED"
                }),
            ),
            ("/response/etag", Value::Null),
            ("/response/etag", json!("\"invalid\"")),
        ] {
            let mut wrong = receipt.clone();
            *wrong.pointer_mut(pointer).unwrap() = bad;
            check_archive_error(post(ARCHIVE_APPLY, wrong), 3);
        }
    }
    let mut unknown = archive_receipt("__RESTORE_ID__", "UNKNOWN", "");
    unknown["done"] = json!(false);
    unknown.as_object_mut().unwrap().remove("response");
    check_archive_error(post(ARCHIVE_APPLY, unknown), 3);
}

#[test]
fn kms_archive_restore_disconnect_reports_the_submitted_operation_without_resending() {
    for status in [TRUNCATED, "503 Service Unavailable"] {
        check_archive_error(failure("POST", ARCHIVE_APPLY, status), 3);
    }
}

const DELETE_DETAIL: &str = "kmsKeys/archive%2Fkey";
const DELETE_REVISION: &str = "kmsKeys?deleteRevisionFor=archive%2Fkey";

fn describe_denied() -> Step<'static> {
    Step(
        "GET",
        DELETE_DETAIL,
        "403 Forbidden",
        json!({"error":{"code":403,"status":"PERMISSION_DENIED",
        "message":"MUST_NOT_APPEAR","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo",
        "domain":"admin.rustfs.com","reason":"ACCESS_DENIED"}]}}),
    )
}

#[test]
fn kms_delete_only_permission_reads_exactly_one_revision_after_describe_denial() {
    for (args, action, state) in [
        (
            &["key", "delete", "myalias", "archive/key", "--yes"][..],
            "scheduleDeletion",
            "ENABLED",
        ),
        (
            &["key", "cancel-deletion", "myalias", "archive/key"][..],
            "cancelDeletion",
            "PENDING_DELETION",
        ),
        (
            &[
                "key",
                "delete",
                "myalias",
                "archive/key",
                "--yes",
                "--immediate",
                "--confirm-key-id",
                "archive/key",
            ][..],
            "destroy",
            "PENDING_DELETION",
        ),
    ] {
        let mut row = key("archive%2Fkey");
        row["state"] = json!(state);
        let mut reply = key("archive%2Fkey");
        if action == "destroy" {
            reply = json!({});
        } else if action == "scheduleDeletion" {
            reply["state"] = json!("PENDING_DELETION");
        }
        let path = format!("{DELETE_DETAIL}:{action}");
        let (_, requests) = ok(
            args,
            vec![
                capabilities(),
                describe_denied(),
                get(DELETE_REVISION, json!({"kmsKeys":[row]})),
                capabilities(),
                post(&path, reply),
            ],
        );
        assert_eq!(body(&requests)["etag"], TAG);
        if action == "destroy" {
            assert_eq!(
                body(&requests),
                json!({"confirmKeyId":"archive/key","etag":TAG})
            );
        } else {
            assert!(body(&requests)["requestId"].is_string());
        }
    }
}

#[test]
fn kms_delete_stops_at_failed_path_discovery_and_never_retries_a_write() {
    let args = ["key", "delete", "myalias", "archive/key", "--yes"];
    run(
        &args,
        vec![failure("GET", "apiCapabilities", "403 Forbidden")],
        4,
        true,
    );
    let row = key("archive%2Fkey");
    let steps = vec![
        capabilities(),
        describe_denied(),
        get(DELETE_REVISION, json!({"kmsKeys":[row]})),
        failure("GET", "apiCapabilities", "403 Forbidden"),
    ];
    run(&args, steps, 4, true);
    let steps = vec![
        capabilities(),
        get(DELETE_DETAIL, row),
        capabilities(),
        failure(
            "POST",
            "kmsKeys/archive%2Fkey:scheduleDeletion",
            "401 Unauthorized",
        ),
    ];
    run(&args, steps, 4, true);
}

#[test]
fn kms_delete_requires_a_complete_path_capability_document_before_writing() {
    let reject = |probe: Step<'_>| {
        run(
            &["key", "delete", "myalias", "archive/key", "--yes"],
            vec![
                capabilities(),
                get(DELETE_DETAIL, key("archive%2Fkey")),
                probe,
            ],
            1,
            true,
        );
    };
    for status in ["201 Created", "202 Accepted", "206 Partial Content"] {
        let mut probe = capabilities();
        probe.2 = status;
        reject(probe);
    }
    for field in ["methods", "features"] {
        for entries in [
            json!(["MUST_NOT_APPEAR", "MUST_NOT_APPEAR"]),
            json!([""]),
            json!([" \t "]),
            json!([" STRICT_PATH_SEGMENTS"]),
            json!(["STRICT_PATH_SEGMENTS "]),
        ] {
            let mut probe = capabilities();
            probe.3[field] = entries;
            reject(probe);
        }
    }
}

#[test]
fn kms_delete_revision_does_not_mask_errors_or_trust_an_ambiguous_list() {
    let args = ["key", "delete", "myalias", "archive/key", "--yes"];
    for (status, code) in [
        ("401 Unauthorized", 4),
        ("403 Forbidden", 4),
        ("404 Not Found", 5),
        ("503 Service Unavailable", 3),
        (TRUNCATED, 3),
    ] {
        run(
            &args,
            vec![capabilities(), failure("GET", DELETE_DETAIL, status)],
            code,
            true,
        );
    }
    run(
        &args,
        vec![capabilities(), get(DELETE_DETAIL, key("other"))],
        1,
        true,
    );
    let mut denied = describe_denied();
    denied.3["error"]["details"][0]["domain"] = json!("other");
    run(&args, vec![capabilities(), denied], 4, true);
    run(
        &["key", "enable", "myalias", "archive/key"],
        vec![capabilities(), describe_denied()],
        4,
        true,
    );
    run(
        &args,
        vec![
            capabilities(),
            describe_denied(),
            failure("GET", DELETE_REVISION, "403 Forbidden"),
        ],
        4,
        true,
    );
    let row = key("archive%2Fkey");
    for page in [
        json!({"kmsKeys":[]}),
        json!({"kmsKeys":[row,row]}),
        json!({"kmsKeys":[key("other")]}),
        json!({"kmsKeys":[row],"nextPageToken":"more"}),
        json!({"kmsKeys":[row],"unreadableKeyIds":["another"]}),
    ] {
        run(
            &args,
            vec![
                capabilities(),
                describe_denied(),
                get(DELETE_REVISION, page),
            ],
            1,
            true,
        );
    }
    for (field, value) in [
        ("state", json!("DELETED")),
        ("state", json!("PENDING_DELETION")),
        ("state", Value::Null),
        ("etag", Value::Null),
        ("etag", json!("\"bad\"")),
    ] {
        let mut bad = row.clone();
        bad[field] = value;
        run(
            &args,
            vec![
                capabilities(),
                describe_denied(),
                get(DELETE_REVISION, json!({"kmsKeys":[bad]})),
            ],
            1,
            true,
        );
    }
    run(
        &args,
        vec![
            capabilities(),
            describe_denied(),
            get(DELETE_REVISION, json!({"kmsKeys":[row]})),
            capabilities(),
            failure(
                "POST",
                "kmsKeys/archive%2Fkey:scheduleDeletion",
                "409 Conflict",
            ),
        ],
        6,
        true,
    );
}
