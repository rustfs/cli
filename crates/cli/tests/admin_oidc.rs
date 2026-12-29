#![cfg(not(windows))]

mod admin_support;

use admin_support::{
    CapturedAdminRequest, rc_binary, rc_host_alias, run_with_stdin, start_routed_test_server,
};
use serde_json::{Value, json};
use std::{
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const RESOURCE: &str = "identityProviders/oidc%3Acorp";
const LIST: &str = "identityProviders?providerType=OIDC";
const VALIDATE: &[&str] = &[
    "validate",
    "myalias",
    "corp",
    "--config-url",
    "https://idp.example",
    "--client-id",
    "rustfs-console",
];
const DELETE: &[&str] = &["delete", "myalias", "corp", "--yes"];
const ETAG: &str = "\"config-1\"";
const DELETE_PATH: &str = "identityProviders/oidc%3Acorp?etag=%22config-1%22";
const REPLACEMENT: &str = "test-only-replacement";

fn provider() -> Value {
    json!({"name":"identityProviders/oidc:corp","etag":ETAG,"providerType":"OIDC","enabled":true,
 "credentialsConfigured":true,"settings":{"source":"PERSISTED","displayName":"Corporate","redirectUriDynamic":true,"hideFromUi":false}})
}
fn env_provider() -> Value {
    let mut value = provider();
    value["settings"]["source"] = json!("ENV");
    value
}
fn error() -> Value {
    json!({"error":{"message":"MUST_NOT_APPEAR"}})
}

type Step = (&'static str, &'static str, &'static str, Value);

fn get() -> Step {
    ("GET", RESOURCE, "200 OK", provider())
}

fn invoke(args: &[&str], steps: Vec<Step>, code: i32) -> (Value, Vec<CapturedAdminRequest>) {
    let config = tempfile::tempdir().unwrap();
    let replies = steps
        .iter()
        .map(|(_, _, status, body)| (*status, body.to_string()))
        .collect::<Vec<_>>();
    let pos = AtomicUsize::new(0);
    let (endpoint, rx) = start_routed_test_server(move |_| {
        replies
            .get(pos.fetch_add(1, Ordering::SeqCst))
            .cloned()
            .unwrap_or(("500 Internal Server Error", String::new()))
    });
    let mut command = Command::new(rc_binary());
    command
        .args(["--json", "admin", "idp", "openid"])
        .args(args)
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*");
    let output =
        if args.contains(&"--client-secret-stdin") && args.contains(&"--replace-client-secret") {
            run_with_stdin(command, &format!("{REPLACEMENT}\n"))
        } else {
            command.output().unwrap()
        };
    for data in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(data);
        for forbidden in ["MUST_NOT_APPEAR", REPLACEMENT] {
            assert!(!text.contains(forbidden));
        }
    }
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = rx.try_iter().collect::<Vec<_>>();
    assert_eq!(requests.len(), steps.len());
    for (request, (method, path, _, _)) in requests.iter().zip(steps) {
        assert_eq!(request.method, method);
        assert_eq!(request.target, format!("/rustfs/admin/v5/{path}"));
        assert!(
            request
                .headers
                .to_ascii_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
        if method == "GET" || method == "DELETE" {
            assert!(request.body.is_empty());
        }
    }
    let result: Value = serde_json::from_slice(if code == 0 {
        &output.stdout
    } else {
        &output.stderr
    })
    .unwrap();
    if code != 0 {
        assert_eq!(result["code"], code);
    }
    (result, requests)
}
fn body(request: &CapturedAdminRequest) -> Value {
    serde_json::from_slice(&request.body).unwrap()
}

#[test]
fn oidc_list_uses_typed_secret_free_schema() {
    let mut row = provider();
    row["credentials"] = json!("MUST_NOT_APPEAR");
    row["settings"]["clientSecret"] = json!("MUST_NOT_APPEAR");
    let (value, _) = invoke(
        &["list", "myalias"],
        vec![
            (
                "GET",
                LIST,
                "200 OK",
                json!({"identityProviders":[row],"nextPageToken":"page+2"}),
            ),
            (
                "GET",
                "identityProviders?providerType=OIDC&pageToken=page%2B2",
                "200 OK",
                json!({"identityProviders":[]}),
            ),
        ],
        0,
    );
    assert_eq!(value, json!({"identityProviders":[provider()]}));
}

#[test]
fn oidc_get_reads_only_the_exact_provider() {
    let mut row = provider();
    row["credentials"] = json!("MUST_NOT_APPEAR");
    let (value, _) = invoke(
        &["get", "myalias", "corp"],
        vec![("GET", RESOURCE, "200 OK", row)],
        0,
    );
    assert_eq!(value, provider());
}

#[test]
fn oidc_validate_is_non_mutating_and_never_sends_a_client_secret() {
    let (result, requests) = invoke(
        VALIDATE,
        vec![(
            "POST",
            "identityProviders:validate",
            "200 OK",
            json!({"valid":true}),
        )],
        0,
    );
    assert_eq!(result["valid"], true);
    let input = body(&requests[0]);
    assert_eq!(input["providerType"], "OIDC");
    assert_eq!(input["settings"]["configUrl"], "https://idp.example");
    assert_eq!(input["settings"]["clientId"], "rustfs-console");
    assert_eq!(input["settings"]["scopes"][0], "openid");
    assert!(input.get("credentials").is_none());
    assert!(input["settings"].get("clientSecret").is_none());
}

#[test]
fn oidc_routes_fail_closed_and_redact_server_error_bodies() {
    let (result, _) = invoke(
        &["list", "myalias"],
        vec![("GET", LIST, "501 Not Implemented", error())],
        7,
    );
    assert_eq!(result["details"]["type"], "unsupported_feature");
}

#[test]
fn oidc_validate_rejects_invalid_urls_before_network_io() {
    let mut args = VALIDATE.to_vec();
    args[4] = "file:///etc/passwd";
    let (error, _) = invoke(&args, vec![], 2);
    assert!(error.to_string().contains("absolute HTTP URL"));
}

#[test]
fn oidc_set_creates_a_complete_provider_after_preflight() {
    let mut args = VALIDATE.to_vec();
    args[0] = "set";
    args.extend(["--scope", "openid"]);
    let (result, requests) = invoke(
        &args,
        vec![
            ("GET", RESOURCE, "404 Not Found", error()),
            (
                "POST",
                "identityProviders?providerId=corp",
                "200 OK",
                provider(),
            ),
        ],
        0,
    );
    assert_eq!(result, provider());
    let input = body(&requests[1]);
    assert_eq!(input["providerType"], "OIDC");
    assert_eq!(input["settings"]["configUrl"], "https://idp.example");
    assert_eq!(input["settings"]["clientId"], "rustfs-console");
    assert_eq!(input["settings"]["scopes"], json!(["openid"]));
    assert!(input.get("credentials").is_none());
}

#[test]
fn oidc_set_preserves_omitted_fields_and_secret() {
    let mut updated = provider();
    updated["settings"]["displayName"] = json!("Updated Corporate");
    let (result, requests) = invoke(
        &[
            "update",
            "myalias",
            "corp",
            "--display-name",
            "Updated Corporate",
        ],
        vec![
            get(),
            (
                "PATCH",
                "identityProviders/oidc%3Acorp?updateMask=settings",
                "200 OK",
                updated.clone(),
            ),
        ],
        0,
    );
    assert_eq!(result, updated);
    // The service merges a masked settings patch with existing groups, redirects and credentials.
    assert_eq!(
        body(&requests[1]),
        json!({"name":"identityProviders/oidc:corp","etag":ETAG,"settings":{"displayName":"Updated Corporate"}})
    );
}
fn replace_secret(flags: &[&str]) {
    let mut args = vec!["set", "myalias", "corp", "--replace-client-secret"];
    args.extend_from_slice(flags);
    let (_, requests) = invoke(
        &args,
        vec![
            get(),
            (
                "PATCH",
                "identityProviders/oidc%3Acorp?updateMask=credentials",
                "200 OK",
                provider(),
            ),
        ],
        0,
    );
    let input = body(&requests[1]);
    assert_eq!(input["etag"], ETAG);
    assert_eq!(input["name"], "identityProviders/oidc:corp");
    assert!(input["credentials"] == REPLACEMENT);
    assert!(input.get("settings").is_none());
}
#[test]
fn oidc_secret_file_replacement_is_acknowledged_and_redacted() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secret");
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut secret = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .unwrap();
    writeln!(secret, "{REPLACEMENT}").unwrap();
    drop(secret);
    replace_secret(&["--client-secret-file", file.to_str().unwrap()]);
}
#[test]
fn oidc_secret_can_be_replaced_from_stdin_without_argv_exposure() {
    replace_secret(&["--client-secret-stdin"]);
}
#[test]
fn oidc_dry_run_checks_the_existing_provider_but_never_writes() {
    let (result, _) = invoke(&["disable", "myalias", "corp", "--dry-run"], vec![get()], 0);
    assert_eq!(
        result,
        json!({"providerId":"corp","dryRun":true,"create":false,"fields":["enabled"]})
    );
}
#[test]
fn oidc_disable_preserves_unrelated_fields_in_patch() {
    let mut disabled = provider();
    disabled["enabled"] = json!(false);
    let (result, requests) = invoke(
        &["disable", "myalias", "corp"],
        vec![
            get(),
            (
                "PATCH",
                "identityProviders/oidc%3Acorp?updateMask=enabled",
                "200 OK",
                disabled.clone(),
            ),
        ],
        0,
    );
    assert_eq!(result, disabled);
    assert_eq!(
        body(&requests[1]),
        json!({"name":"identityProviders/oidc:corp","etag":ETAG,"enabled":false})
    );
}
#[test]
fn oidc_environment_provider_fails_before_validation_or_mutation() {
    for dry_run in [false, true] {
        let mut args = vec!["disable", "myalias", "corp"];
        if dry_run {
            args.push("--dry-run")
        }
        invoke(&args, vec![("GET", RESOURCE, "200 OK", env_provider())], 6);
    }
}
#[test]
fn oidc_validation_and_mutation_failures_have_distinct_classes() {
    invoke(
        VALIDATE,
        vec![(
            "POST",
            "identityProviders:validate",
            "200 OK",
            json!({"valid":false}),
        )],
        2,
    );
    let (error, _) = invoke(
        &["disable", "myalias", "corp"],
        vec![
            get(),
            (
                "PATCH",
                "identityProviders/oidc%3Acorp?updateMask=enabled",
                "409 Conflict",
                error(),
            ),
        ],
        6,
    );
    assert_eq!(error["details"]["type"], "conflict");
}
#[test]
fn oidc_secret_input_requires_explicit_replacement_acknowledgement() {
    let (error, _) = invoke(
        &["set", "myalias", "corp", "--client-secret-stdin"],
        vec![],
        2,
    );
    assert!(error.to_string().contains("--replace-client-secret"));
}
#[test]
fn oidc_delete_requires_confirmation_before_network_io() {
    let (error, _) = invoke(&DELETE[..3], vec![], 2);
    assert!(error.to_string().contains("--yes"));
}
#[test]
fn oidc_delete_uses_exact_typed_route_and_emits_secret_free_receipt() {
    let (result, _) = invoke(
        DELETE,
        vec![get(), ("DELETE", DELETE_PATH, "200 OK", json!({}))],
        0,
    );
    assert_eq!(result, json!({"deleted":true}));
}
#[test]
fn oidc_delete_retry_is_deterministic_not_found_without_delete() {
    let (error, _) = invoke(DELETE, vec![("GET", RESOURCE, "404 Not Found", error())], 5);
    assert_eq!(error["details"]["type"], "not_found");
}
#[test]
fn oidc_delete_refuses_environment_provider_before_delete() {
    invoke(DELETE, vec![("GET", RESOURCE, "200 OK", env_provider())], 6);
}
#[test]
fn oidc_delete_distinguishes_permission_not_found_unsupported_and_server_failure() {
    for (status, expected_code, expected_type) in [
        ("403 Forbidden", 4, "auth_error"),
        ("404 Not Found", 5, "not_found"),
        ("501 Not Implemented", 7, "unsupported_feature"),
        ("500 Internal Server Error", 3, "network_error"),
    ] {
        let (error, _) = invoke(
            DELETE,
            vec![get(), ("DELETE", DELETE_PATH, status, error())],
            expected_code,
        );
        assert_eq!(error["details"]["type"], expected_type);
    }
}
#[test]
fn oidc_delete_rejects_invalid_provider_id_before_network_io() {
    let (error, _) = invoke(&["delete", "myalias", "../corp", "--yes"], vec![], 2);
    assert_eq!(error["details"]["type"], "usage_error");
}
