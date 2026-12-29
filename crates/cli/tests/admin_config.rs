#![cfg(not(windows))]

mod admin_support;
#[path = "admin_config/v5.rs"]
mod v5;

use std::process::Command;
use std::time::Duration;

use admin_support::{
    rc_binary, rc_host_alias, start_admin_sequence_test_server, start_admin_test_server,
};

const SCANNER_HELP: &str = r#"{"name":"configSchemas/scanner","fields":[{"key":"speed","type":"string","sensitive":false,"restartRequired":false}]}"#;

fn run(args: &[&str], endpoint: &str, config_dir: &tempfile::TempDir) -> std::process::Output {
    Command::new(rc_binary())
        .args(args)
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
        .output()
        .expect("run rc command")
}

fn assert_valid_v3(value: &serde_json::Value) {
    let schema_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("schemas/output_v3.json");
    let schema = std::fs::read_to_string(&schema_path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", schema_path.display()));
    let schema: serde_json::Value =
        serde_json::from_str(&schema).expect("output v3 schema should parse");
    let validator = jsonschema::validator_for(&schema).expect("output v3 schema should compile");
    let errors = validator
        .iter_errors(value)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    assert!(
        errors.is_empty(),
        "config output must satisfy output v3:\n{}",
        errors.join("\n")
    );
}

#[test]
fn config_get_displays_storage_class_env_overrides_above_persisted_values() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) = start_admin_test_server(
        r##"{"directives": "# RUSTFS_STORAGE_CLASS_RRS=EC:8\n#RUSTFS_STORAGE_CLASS_STANDARD=EC:8\nstorage_class rrs=\"EC:1\" standard=\"\"\n", "etag": "\"revision\""}"##,
    );

    let output = run(
        &["admin", "config", "get", "myalias", "storage_class"],
        &endpoint,
        &config_dir,
    );
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("UTF-8 stdout"),
        concat!(
            "# RUSTFS_STORAGE_CLASS_RRS=EC:8\n",
            "# RUSTFS_STORAGE_CLASS_STANDARD=EC:8\n",
            "storage_class rrs=\"EC:1\" standard=\"\"\n",
        )
    );
    handle.join().expect("server finished");
}

#[test]
fn config_get_defensively_redacts_server_output() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_test_server(
        r##"{"directives": "# ordinary comment\n# RUSTFS_IDENTITY_OPENID_CLIENT_ID=env-console\n# RUSTFS_IDENTITY_OPENID_CLIENT_SECRET=env-secret\nidentity_openid client_id=console client_secret=server-secret", "etag": "\"revision\""}"##,
    );

    let output = run(
        &[
            "--json",
            "admin",
            "config",
            "get",
            "myalias",
            "identity_openid",
        ],
        &endpoint,
        &config_dir,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    assert!(stdout.contains("*redacted*"));
    assert!(!stdout.contains("server-secret"));
    assert!(!stdout.contains("env-secret"));
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("JSON output");
    assert_eq!(value["schema_version"], 3);
    assert_eq!(value["type"], "admin_operations");
    assert_eq!(value["data"]["operations"][0]["changed"], false);
    assert_eq!(
        value["data"]["operations"][0]["result"]["result"],
        concat!(
            "# RUSTFS_IDENTITY_OPENID_CLIENT_ID=env-console\n",
            "# RUSTFS_IDENTITY_OPENID_CLIENT_SECRET=*redacted*\n",
            "identity_openid client_id=\"console\" client_secret=\"*redacted*\"",
        )
    );
    assert_valid_v3(&value);

    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured request");
    assert_eq!(
        request.target,
        "/rustfs/admin/v5/configuration/directives?key=identity_openid"
    );
    handle.join().expect("server finished");
}

#[test]
fn config_history_redacts_secret_bearing_data() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        (
            "200 OK",
            r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["ListConfigRevisions"]}"#,
        ),
        (
            "200 OK",
            r#"{"configRevisions":[{"name":"configRevisions/00000000-0000-4000-8000-000000000001","createTime":"2026-07-21T00:00:00Z","sections":["configSections/scanner"],"data":"history-secret"}]}"#,
        ),
    ]);
    let output = run(
        &[
            "--json", "admin", "config", "history", "myalias", "--count", "5",
        ],
        &endpoint,
        &config_dir,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 stdout");
    assert!(stdout.contains("configRevisions/00000000-0000-4000-8000-000000000001"));
    assert!(!stdout.contains("history-secret"));
    assert_eq!(
        receiver.recv().unwrap().target,
        "/rustfs/admin/v5/apiCapabilities"
    );
    let request = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("captured request");
    assert_eq!(
        request.target,
        "/rustfs/admin/v5/configRevisions?pageSize=5"
    );
    handle.join().expect("server finished");
}

#[test]
fn config_import_dry_run_previews_resets_only_in_editable_sections() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("scanner.conf");
    std::fs::write(&file, "scanner speed=fast\n").unwrap();
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", SCANNER_HELP),
        (
            "200 OK",
            r#"{"directives":"scanner speed=default\nheal bitrot_cycle=86400","etag":"\"revision\""}"#,
        ),
    ]);
    let output = run(
        &[
            "--json",
            "admin",
            "config",
            "import",
            "myalias",
            "--file",
            file.to_str().unwrap(),
            "--dry-run",
        ],
        &endpoint,
        &dir,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let result = &value["data"]["operations"][0]["result"];
    let changes = result["diff"]["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0]["scope"], "heal");
    assert_eq!(changes[0]["before"], "86400");
    assert!(changes[0]["after"].is_null());
    assert_eq!(changes[1]["scope"], "scanner");
    assert_eq!(changes[1]["after"], "fast");
    let warning = result["warning"].as_str().unwrap();
    assert!(warning.contains("LDAP") && warning.contains("targets"));
    assert!(warning.contains("s3vectors_maintenance") && warning.contains("identity_openid"));
    for path in ["configSchemas/scanner", "configuration/directives"] {
        let request = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, format!("/rustfs/admin/v5/{path}"));
    }
    handle.join().unwrap();
    assert!(receiver.try_recv().is_err());
}

#[test]
fn config_import_rejects_non_editable_sections_before_network_io() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.txt");
    for (flag, row) in [
        (
            "--dry-run",
            "notify_webhook:primary endpoint=https://example.invalid",
        ),
        ("--yes", "audit_webhook:logs enable=on"),
        (
            "--dry-run",
            "identity_ldap server_addr=ldaps://example.invalid:636",
        ),
        ("--yes", "console_storage_units mode=binary"),
    ] {
        std::fs::write(&file, format!("scanner cycle=61\n{row}\n")).unwrap();
        let output = run(
            &[
                "admin",
                "config",
                "import",
                "myalias",
                "--file",
                file.to_str().unwrap(),
                flag,
            ],
            "http://127.0.0.1:1",
            &dir,
        );
        assert_eq!(output.status.code(), Some(2));
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("identity_openid"), "{error}");
        assert!(!error.contains("example.invalid"));
    }
}

#[test]
fn config_set_dry_run_never_sends_mutation() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", SCANNER_HELP),
        (
            "200 OK",
            r##"{"directives": "# RUSTFS_SCANNER_SPEED=slow\nscanner speed=default", "etag": "\"revision\""}"##,
        ),
    ]);

    let output = run(
        &[
            "--json",
            "admin",
            "config",
            "set",
            "myalias",
            "scanner",
            "speed=fast",
            "--dry-run",
        ],
        &endpoint,
        &config_dir,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON diff");
    let changes = value["data"]["operations"][0]["result"]["diff"]["changes"]
        .as_array()
        .expect("changes");
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0]["before"], "default");
    assert_eq!(changes[0]["after"], "fast");
    let first = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("help request");
    let second = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("config request");
    assert_eq!(first.method, "GET");
    assert!(
        first
            .target
            .starts_with("/rustfs/admin/v5/configSchemas/scanner")
    );
    assert_eq!(second.method, "GET");
    assert_eq!(
        second.target,
        "/rustfs/admin/v5/configuration/directives?key=scanner"
    );
    assert!(receiver.recv_timeout(Duration::from_millis(100)).is_err());
    handle.join().expect("server finished");
}

#[test]
fn config_set_success_has_read_preflight_before_mutation() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        ("200 OK", SCANNER_HELP),
        (
            "200 OK",
            r##"{"directives": "scanner speed=default", "etag": "\"revision\""}"##,
        ),
        ("200 OK", r#"{"restartRequired":true}"#),
    ]);

    let output = run(
        &["admin", "config", "set", "myalias", "scanner", "speed=fast"],
        &endpoint,
        &config_dir,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = (0..3)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured request")
        })
        .collect::<Vec<_>>();
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[2].method, "PUT");
    assert_eq!(
        requests[2].target,
        "/rustfs/admin/v5/configuration/directives"
    );
    let update: serde_json::Value = serde_json::from_slice(&requests[2].body).unwrap();
    assert_eq!(update["mode"], "SET");
    assert_eq!(update["etag"], "\"revision\"");
    assert_eq!(update["requestId"].as_str().unwrap().len(), 36);
    handle.join().expect("server finished");
    assert!(String::from_utf8_lossy(&output.stderr).contains("A restart may be required."));
}

#[test]
fn config_set_reads_secret_from_protected_value_file() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let secret_file = config_dir.path().join("client-secret");
    std::fs::write(&secret_file, "value-file-secret\n").expect("write secret file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&secret_file, std::fs::Permissions::from_mode(0o600))
            .expect("protect secret file");
    }
    let assignment = format!("client_secret=@{}", secret_file.display());
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        (
            "200 OK",
            r#"{"name":"configSchemas/identity_openid","fields":[]}"#,
        ),
        (
            "200 OK",
            r##"{"directives": "identity_openid client_secret=old", "etag": "\"revision\""}"##,
        ),
        ("200 OK", r#"{"restartRequired":true}"#),
    ]);

    let output = run(
        &[
            "--json",
            "admin",
            "config",
            "set",
            "myalias",
            "identity_openid",
            &assignment,
        ],
        &endpoint,
        &config_dir,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON config set output");
    assert_valid_v3(&value);
    assert_eq!(
        value["data"]["operations"][0]["result"]["applied_dynamically"],
        false
    );
    assert!(!String::from_utf8_lossy(&output.stderr).contains("A restart may be required."));
    assert!(
        !output
            .stdout
            .windows(17)
            .any(|value| value == b"value-file-secret")
    );
    assert!(
        !output
            .stderr
            .windows(17)
            .any(|value| value == b"value-file-secret")
    );
    let requests = (0..3)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured request")
        })
        .collect::<Vec<_>>();
    assert_eq!(requests[2].method, "PUT");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[2].body).unwrap()["directives"],
        r#"identity_openid client_secret="value-file-secret""#
    );
    handle.join().expect("server finished");
}

#[test]
fn module_switch_set_reports_persisted_plane_under_environment_override() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let state = r#"{"name": "moduleSwitches", "etag": "\"revision\"", "switches": [{"module": "NOTIFY", "enabled": false, "persistedEnabled": false, "source": "CONFIG", "canUpdate": true}, {"module": "AUDIT", "enabled": true, "persistedEnabled": false, "source": "ENV", "canUpdate": false}]}"#;
    let updated = r#"{"name": "moduleSwitches", "etag": "\"revision\"", "switches": [{"module": "NOTIFY", "enabled": true, "persistedEnabled": true, "source": "CONFIG", "canUpdate": true}, {"module": "AUDIT", "enabled": true, "persistedEnabled": false, "source": "ENV", "canUpdate": false}]}"#;
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", state), ("200 OK", updated)]);

    let output = run(
        &[
            "--json",
            "admin",
            "config",
            "module-switch",
            "set",
            "myalias",
            "--notify",
            "on",
        ],
        &endpoint,
        &config_dir,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON module switch output");
    assert_eq!(value["switches"][0]["persistedEnabled"], true);
    assert_eq!(value["switches"][1]["persistedEnabled"], false);
    assert_eq!(value["switches"][1]["enabled"], true);
    let requests = (0..2)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured request")
        })
        .collect::<Vec<_>>();
    let body: serde_json::Value =
        serde_json::from_slice(&requests[1].body).expect("module switch request JSON");
    assert_eq!(requests[1].method, "PATCH");
    assert_eq!(body["etag"], "\"revision\"");
    assert_eq!(
        body["switches"],
        serde_json::json!([{"module":"NOTIFY","enabled":true}])
    );
    handle.join().expect("server finished");
}

#[test]
fn confirmed_restore_applies_by_id_when_preview_is_outside_history_window() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(vec![
        (
            "200 OK",
            r#"{"name":"configuration","etag":"\"revision\""}"#,
        ),
        (
            "200 OK",
            r#"{"name":"operations/restore-old","done":false,"metadata":{"state":"RUNNING"}}"#,
        ),
    ]);

    let output = run(
        &[
            "--json",
            "admin",
            "config",
            "restore",
            "myalias",
            "restore-old",
            "--yes",
        ],
        &endpoint,
        &config_dir,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("JSON restore output");
    assert_eq!(value["name"], "operations/restore-old");
    assert_eq!(value["done"], false);
    let requests = (0..2)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured request")
        })
        .collect::<Vec<_>>();
    assert_eq!(requests[0].target, "/rustfs/admin/v5/configuration");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(
        requests[1].target,
        "/rustfs/admin/v5/configRevisions/restore-old:restore"
    );
    handle.join().expect("server finished");
}

#[test]
fn config_access_denial_never_echoes_submitted_secret() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) = start_admin_sequence_test_server(vec![(
        "403 Forbidden",
        r#"{"message":"server echoed submitted-secret in a forbidden response"}"#,
    )]);

    let output = run(
        &[
            "admin",
            "config",
            "set",
            "myalias",
            "identity_openid",
            "client_secret=submitted-secret",
        ],
        &endpoint,
        &config_dir,
    );

    assert_eq!(output.status.code(), Some(4));
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(!stderr.contains("submitted-secret"));
    assert!(stderr.contains("denied configuration access"));
    handle.join().expect("server finished");
}

#[test]
fn unsupported_module_switch_has_deterministic_exit_code() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, _receiver, handle) =
        start_admin_sequence_test_server(vec![("404 Not Found", r#"{"message":"missing route"}"#)]);

    let output = run(
        &[
            "--json",
            "admin",
            "config",
            "module-switch",
            "get",
            "myalias",
        ],
        &endpoint,
        &config_dir,
    );

    assert_eq!(output.status.code(), Some(7));
    let stderr = String::from_utf8(output.stderr).expect("UTF-8 stderr");
    assert!(stderr.contains("does not advertise module switch operations"));
    let value: serde_json::Value = serde_json::from_str(&stderr).expect("JSON error output");
    assert_valid_v3(&value);
    handle.join().expect("server finished");
}

#[test]
fn restore_requires_confirmation_without_contacting_server() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let output = Command::new(rc_binary())
        .args(["admin", "config", "restore", "myalias", "restore-1"])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env(
            "RC_HOST_myalias",
            "http://ACCESS_KEY:SECRET_KEY@127.0.0.1:1",
        )
        .env("RC_ADMIN_ENDPOINT_myalias", "http://127.0.0.1:1")
        .output()
        .expect("run rc command");

    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("pass --yes"));
}

#[test]
fn config_set_rejects_the_server_redaction_marker_before_network_io() {
    let config_dir = tempfile::tempdir().unwrap();
    let output = run(
        &[
            "--json",
            "admin",
            "config",
            "set",
            "myalias",
            "scanner",
            "speed=*redacted*",
        ],
        "http://127.0.0.1:1",
        &config_dir,
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Redacted secret placeholders"));
}

#[test]
fn config_set_never_suggests_retrying_an_unconfirmed_write() {
    let config_dir = tempfile::tempdir().unwrap();
    let (endpoint, requests, server) = start_admin_sequence_test_server(vec![
        ("200 OK", SCANNER_HELP),
        (
            "200 OK",
            r#"{"directives":"scanner speed=default","etag":"\"revision\""}"#,
        ),
        (
            "503 Service Unavailable",
            r#"{"error":{"message":"never-print-me"}}"#,
        ),
    ]);
    let output = run(
        &[
            "--json",
            "admin",
            "config",
            "set",
            "myalias",
            "scanner",
            "speed=fast",
        ],
        &endpoint,
        &config_dir,
    );
    assert_eq!(output.status.code(), Some(3));
    let reply: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(reply["error"]["retryable"], false);
    assert!(
        reply["error"]["message"]
            .as_str()
            .unwrap()
            .contains("outcome is unknown")
    );
    assert!(!String::from_utf8_lossy(&output.stderr).contains("never-print-me"));
    server.join().unwrap();
    assert_eq!(
        requests.into_iter().map(|r| r.method).collect::<Vec<_>>(),
        ["GET", "GET", "PUT"]
    );
}
