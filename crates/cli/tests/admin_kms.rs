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
    let (endpoint, rx) = start_routed_test_server(move |_| {
        responses
            .get(index.fetch_add(1, Ordering::SeqCst))
            .cloned()
            .unwrap_or(("500 Internal Server Error", String::new()))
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
    assert_eq!(output.status.code(), Some(code), "{args:?} {stderr}");
    assert_eq!(requests.len(), steps.len(), "{args:?} {stderr}");
    for (r, Step(method, path, _, _)) in requests.iter().zip(steps) {
        assert_eq!(r.method, method);
        let target = format!("/rustfs/admin/v5/{path}");
        if path.ends_with("requestId=") {
            let id = r.target.strip_prefix(&target).expect("requestId query");
            assert_eq!(id.len(), 36);
            assert_eq!(&id[14..15], "4");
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
        vec![get("kms", kms()), get("kmsKeys/archive%2Fkey", k)],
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
        &["backup", "status", "myalias"],
        vec![get(
            "kms/backupStatus",
            json!({"name":"kms/backupStatus","state":"READY"}),
        )],
    );
    let (_, r) = ok(
        &["backup", "create", "myalias", "--backup-id", "bundle-1"],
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
    let (_, r) = ok(
        &[
            "restore",
            "myalias",
            UPLOAD,
            "--confirm-backup-id",
            "bundle-1",
            "--confirm-conflict-policy",
            "restore-into-empty-target",
        ],
        vec![
            preview(),
            post("kmsRestores?requestId=", op("create-kms-restore")),
        ],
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
            get(
                &format!("operations/{RESTORE}"),
                json!({"name":format!("operations/{RESTORE}"),"done":true,"response":{"name":"kmsRestores/00000000-0000-4000-8000-000000000002","progress":{"state":"INCOMPLETE"},"etag":TAG}}),
            ),
            post(
                "kmsRestores/00000000-0000-4000-8000-000000000002:abort",
                json!({"accepted":true}),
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
