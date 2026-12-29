use super::{assert_valid_v3, run, start_admin_sequence_test_server};
use crate::admin_support::CapturedAdminRequest;
use serde_json::{Value, json};

const CAPABILITIES: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetConfigSection","GetConfigSchema","UpdateConfigSection","ResetConfigSection","ListConfigRevisions"]}"#;
const SCHEMA: &str = r#"{"name":"configSchemas/identity_openid","fields":[{"key":"client_id","type":"string","sensitive":false,"restartRequired":true},{"key":"client_secret","type":"string","sensitive":true,"restartRequired":true}]}"#;
const SECTION: &str = r#"{"name":"configSections/identity_openid:blue","etag":"\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"","values":{"client_id":"previous"},"secretKeys":["client_secret"]}"#;
const UPDATED: &str = r#"{"name":"configSections/identity_openid:blue","etag":"\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\"","values":{"client_id":"new"},"secretKeys":["client_secret"]}"#;
const REDACTED: &str = "fixture-private-value";

fn invoke(
    args: &[&str],
    replies: Vec<(&'static str, &'static str)>,
    ok: bool,
) -> (Vec<CapturedAdminRequest>, Value) {
    let expected = replies.len();
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(replies);
    let mut input = vec!["--json", "admin", "config"];
    input.extend_from_slice(args);
    input.extend(["--api-version", "v5"]);
    let output = run(
        &input,
        &endpoint,
        &tempfile::tempdir().expect("isolated configuration"),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stdout.contains(REDACTED) && !stderr.contains(REDACTED));
    assert_eq!(output.status.success(), ok, "{stderr}\n{stdout}");
    let document: Value = serde_json::from_slice(if ok { &output.stdout } else { &output.stderr })
        .expect("config JSON");
    assert_valid_v3(&document);
    handle.join().expect("test server");
    let requests: Vec<_> = receiver.try_iter().collect();
    assert_eq!(requests.len(), expected);
    for req in &requests {
        assert!(req.target.starts_with("/rustfs/admin/v5/"));
        assert!(
            req.headers
                .to_ascii_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
        assert!(!req.target.contains(REDACTED));
    }
    if let Some(first) = requests.first() {
        assert_eq!(first.target, "/rustfs/admin/v5/apiCapabilities");
    }
    (requests, document)
}

#[test]
fn section_and_schema_preserve_explicit_v5_semantics() {
    let (requests, doc) = invoke(
        &["get", "myalias", "identity_openid:blue"],
        vec![("200 OK", CAPABILITIES), ("200 OK", SECTION)],
        true,
    );
    assert_eq!(
        requests[1].target,
        "/rustfs/admin/v5/configSections/identity_openid%3Ablue"
    );
    let section = &doc["data"]["operations"][0]["result"]["result"];
    assert_eq!(section["secretKeys"], json!(["client_secret"]));
    assert_eq!(section["values"], json!({"client_id":"previous"}));
    let (requests, doc) = invoke(
        &["help", "myalias", "identity_openid", "client_secret"],
        vec![("200 OK", CAPABILITIES), ("200 OK", SCHEMA)],
        true,
    );
    assert_eq!(
        requests[1].target,
        "/rustfs/admin/v5/configSchemas/identity_openid"
    );
    let fields = &doc["data"]["operations"][0]["result"]["result"]["fields"];
    assert_eq!(fields.as_array().expect("fields").len(), 1);
    assert_eq!(fields[0]["sensitive"], true);
}

#[test]
fn patch_binds_preflight_revision_and_splits_secret_fields_without_retry() {
    for (response, ok) in [
        (("200 OK", UPDATED), true),
        (("409 Conflict", REDACTED), false),
        (("403 Forbidden", REDACTED), false),
        (("503 Service Unavailable", REDACTED), false),
        (("200 OK", "{}"), false),
    ] {
        let (requests, result) = invoke(
            &[
                "set",
                "myalias",
                "identity_openid:blue",
                "client_id=new",
                "client_secret=fixture-private-value",
            ],
            vec![
                ("200 OK", CAPABILITIES),
                ("200 OK", SCHEMA),
                ("200 OK", SECTION),
                response,
            ],
            ok,
        );
        if !ok {
            assert_eq!(result["error"]["retryable"], false);
        }
        let patch = &requests[3];
        assert_eq!(patch.method, "PATCH");
        assert_eq!(
            patch.target,
            "/rustfs/admin/v5/configSections/identity_openid%3Ablue?updateMask=values.client_id%2Csecrets.client_secret"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&patch.body).expect("patch"),
            json!({
                "name":"configSections/identity_openid:blue","etag":format!("\"{}\"","a".repeat(64)),
                "values":{"client_id":"new"},"secrets":{"client_secret":REDACTED}
            })
        );
    }
}

#[test]
fn reset_is_conditional_and_dry_run_never_writes() {
    for dry in [true, false] {
        let mut args = vec!["delete", "myalias", "identity_openid:blue", "client_secret"];
        let mut replies = vec![
            ("200 OK", CAPABILITIES),
            ("200 OK", SCHEMA),
            ("200 OK", SECTION),
        ];
        if dry {
            args.push("--dry-run");
        } else {
            replies.push(("200 OK", UPDATED));
        }
        let (reqs, _) = invoke(&args, replies, true);
        if dry {
            assert!(reqs.iter().all(|r| r.method == "GET"));
        } else {
            assert_eq!(reqs[3].method, "POST");
            assert_eq!(
                reqs[3].target,
                "/rustfs/admin/v5/configSections/identity_openid%3Ablue:reset"
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&reqs[3].body).expect("reset"),
                json!({"etag":format!("\"{}\"","a".repeat(64)), "keys":["client_secret"]})
            );
        }
    }
}

#[test]
fn history_follows_sparse_pages_and_never_requests_archived_data() {
    let (reqs, doc) = invoke(
        &["history", "myalias", "--count", "1"],
        vec![
            ("200 OK", CAPABILITIES),
            (
                "200 OK",
                r#"{"configRevisions":[],"nextPageToken":"part +%2F"}"#,
            ),
            (
                "200 OK",
                r#"{"configRevisions":[{"name":"configRevisions/9d8ed28d-4450-4130-a18c-448fa9be1772","createTime":"2026-01-02T03:04:05Z","sections":["configSections/scanner"]}]}"#,
            ),
        ],
        true,
    );
    assert_eq!(
        reqs[1].target,
        "/rustfs/admin/v5/configRevisions?pageSize=1"
    );
    assert_eq!(
        reqs[2].target,
        "/rustfs/admin/v5/configRevisions?pageSize=1&pageToken=part%20%2B%252F"
    );
    let row = &doc["data"]["operations"][0]["result"]["result"][0];
    assert_eq!(row["sections"], json!(["configSections/scanner"]));
    assert!(row.get("data").is_none());
}

#[test]
fn an_unadvertised_method_does_not_enable_a_legacy_write() {
    invoke(
        &["set", "myalias", "scanner", "speed=fast"],
        vec![(
            "200 OK",
            r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetConfigSchema","GetConfigSection"]}"#,
        )],
        false,
    );
}

#[test]
fn v5_rejects_whole_targets_and_legacy_only_help_before_connecting() {
    for args in [
        &["delete", "myalias", "scanner"][..],
        &["set", "myalias", "notify_webhook:example", "enable=off"],
        &["help", "myalias"],
        &["help", "myalias", "scanner", "--env"],
    ] {
        let (requests, result) = invoke(args, Vec::new(), false);
        assert!(requests.is_empty());
        assert_eq!(result["error"]["type"], "unsupported_feature");
    }
}

#[test]
fn a_mask_or_duplicate_cannot_become_a_credential_rotation() {
    for extra in [
        "client_secret=***",
        "client_secret=*redacted*",
        "client_secret=fixture-private-value",
    ] {
        let mut args = vec!["set", "myalias", "identity_openid:blue", extra];
        if extra.ends_with(REDACTED) {
            args.push("client_secret=other");
        }
        let (requests, _) = invoke(
            &args,
            vec![
                ("200 OK", CAPABILITIES),
                ("200 OK", SCHEMA),
                ("200 OK", SECTION),
            ],
            false,
        );
        assert!(requests.iter().all(|req| req.method == "GET"));
    }
}
