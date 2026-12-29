//! Process-level contracts for changing an existing replication target.
//!
//! Admin V5 uses an update mask and only the named options.

#![cfg(not(windows))]

mod admin_support;

use std::collections::BTreeSet;
use std::process::{Command, Output};

use admin_support::{CapturedAdminRequest, rc_binary, rc_host_alias, start_routed_test_server};
use serde_json::{Value, json};

const TARGET_ARN: &str = "arn:rustfs:replication:us-east-1:target-id:target-bucket";
const TARGET_ENDPOINT: &str = "target.example.com:9000";
const CA_PEM: &str = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
/// Field groups that an import always takes from the file.
const VALUE_GROUPS: [&str; 5] = ["bandwidth", "healthcheck", "path", "proxy", "sync"];

struct Run {
    output: Output,
    requests: Vec<CapturedAdminRequest>,
}

impl Run {
    fn writes(&self) -> Vec<&CapturedAdminRequest> {
        self.requests
            .iter()
            .filter(|request| {
                matches!(request.method.as_str(), "PUT" | "PATCH" | "POST" | "DELETE")
            })
            .collect()
    }

    /// The field groups and body of the single target update that was sent.
    fn target_update(&self) -> (BTreeSet<String>, Value) {
        let updates = self
            .requests
            .iter()
            .filter(|request| request.method == "PATCH")
            .collect::<Vec<_>>();
        assert_eq!(updates.len(), 1, "stderr: {}", self.stderr());
        let body: Value = serde_json::from_slice(&updates[0].body).unwrap();
        let keys = field_groups(updates[0], &body)
            .into_iter()
            .map(str::to_owned)
            .collect();
        (keys, body)
    }

    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    fn assert_success(&self) {
        assert!(self.output.status.success(), "stderr: {}", self.stderr());
    }

    fn assert_rejected_before_any_write(&self, code: i32) {
        assert_eq!(
            self.output.status.code(),
            Some(code),
            "stderr: {}",
            self.stderr()
        );
        assert!(self.writes().is_empty(), "no write may precede the error");
    }
}

const COLLECTION: &str = "/rustfs/admin/v5/buckets/source-bucket/replicationTargets";
const RESOURCE: &str = "buckets/source-bucket/replicationTargets/target-id";
fn stored_target() -> Value {
    json!({"name":RESOURCE,"etag":"\"r1\"","arn":TARGET_ARN,
        "source":{"provider":"S3","endpoint":format!("https://{TARGET_ENDPOINT}"),"bucket":"target-bucket","region":"us-east-1"},
        "options":{"path":"auto","bandwidthLimit":209_715_200,"replicationSync":false,"storageClass":"STANDARD","skipTlsVerify":false,"hasCaCert":true,"hasCredentials":true,"healthCheckDuration":"60000000000","disableProxy":false}})
}

fn respond(request: &CapturedAdminRequest) -> (&'static str, String) {
    let target = request.target.as_str();
    match request.method.as_str() {
        "HEAD" => ("200 OK", String::new()),
        "GET" if target == COLLECTION => (
            "200 OK",
            json!({"replicationTargets":[stored_target()]}).to_string(),
        ),
        "GET" if target.contains("replication") => (
            "200 OK",
            format!(
                "<ReplicationConfiguration><Role>{TARGET_ARN}</Role><Rule><ID>rule-1</ID><Priority>1</Priority><Status>Enabled</Status><Destination><Bucket>{TARGET_ARN}</Bucket></Destination></Rule></ReplicationConfiguration>"
            ),
        ),
        "PATCH" if target.starts_with(&format!("{COLLECTION}/target-id?updateMask=")) => {
            ("200 OK", stored_target().to_string())
        }
        "PUT" if target.contains("replication") => ("200 OK", String::new()),
        _ => ("404 Not Found", String::new()),
    }
}

/// Run `rc bucket replication <args>`; `aliases` are extra `RC_HOST_*` values.
fn run_replication(args: &[&str], aliases: &[(&str, &str)]) -> Run {
    let config_dir = tempfile::tempdir().expect("create isolated config dir");
    let (endpoint, receiver) = start_routed_test_server(respond);
    let mut command = Command::new(rc_binary());
    command
        .args(["bucket", "replication"])
        .args(args)
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_source", rc_host_alias(&endpoint))
        .env("RC_ADMIN_ENDPOINT_source", &endpoint);
    for (name, value) in aliases {
        command.env(format!("RC_HOST_{name}"), value);
    }
    let output = command.output().expect("execute rc");
    Run {
        output,
        requests: receiver.try_iter().collect(),
    }
}

fn run_update(flags: &[&str], aliases: &[(&str, &str)]) -> Run {
    let mut args = vec!["update", "source/source-bucket", "--id", "rule-1"];
    args.extend_from_slice(flags);
    run_replication(&args, aliases)
}

/// Import a file whose only target is `target`, which carries the RustFS
/// field names that `rc bucket replication export` writes.
fn run_import(target: Value, aliases: &[(&str, &str)]) -> Run {
    let file = tempfile::NamedTempFile::new().expect("create import file");
    let import = json!({
        "role": "",
        "rules": [{
            "id": "rule-1",
            "priority": 1,
            "status": "Enabled",
            "destination": {"bucketArn": TARGET_ARN}
        }],
        "remoteTargets": [target]
    });
    std::fs::write(file.path(), import.to_string()).expect("write import file");
    let path = file.path().to_str().expect("UTF-8 import path");
    run_replication(&["import", "source/source-bucket", path], aliases)
}

fn exported_target() -> Value {
    json!({
        "endpoint": TARGET_ENDPOINT,
        "credentials": {"accessKey": "target-access", "secretKey": ""},
        "targetbucket": "target-bucket",
        "secure": true,
        "path": "auto",
        "api": "s3v4",
        "arn": TARGET_ARN,
        "type": "replication",
        "region": "us-east-1",
        "bandwidth_limit": 104_857_600,
        "replicationSync": true,
        "storage_class": "STANDARD",
        "skipTlsVerify": false,
        "caCertPem": CA_PEM,
        "healthCheckDuration": 60_000_000_000_u64,
        "disableProxy": false,
        "isOnline": true
    })
}

fn groups(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(ToString::to_string).collect()
}

fn target_alias(access_key: &str) -> String {
    format!("https://{access_key}:target-secret@{TARGET_ENDPOINT}")
}

#[test]
fn update_names_the_field_group_of_each_flag() {
    for (flags, group, field, value) in [
        (
            ["--bandwidth", "104857600"],
            "bandwidth",
            "bandwidthLimit",
            json!(104_857_600),
        ),
        (["--sync", "true"], "sync", "replicationSync", json!(true)),
        (
            ["--healthcheck-seconds", "120"],
            "healthcheck",
            "healthCheckDuration",
            json!("120000000000"),
        ),
        (
            ["--disable-proxy", "true"],
            "proxy",
            "disableProxy",
            json!(true),
        ),
    ] {
        let run = run_update(&flags, &[]);
        run.assert_success();
        let (named, body) = run.target_update();
        assert_eq!(named, groups(&[group]), "{flags:?}");
        assert_eq!(body["options"][field], value, "{flags:?}");
        assert_eq!(body["name"], RESOURCE);
    }
}

#[test]
fn update_names_every_requested_field_group() {
    let run = run_update(&["--bandwidth", "0", "--sync", "false"], &[]);
    run.assert_success();
    assert_eq!(run.target_update().0, groups(&["bandwidth", "sync"]));
}

#[test]
fn update_of_rule_fields_leaves_the_target_alone() {
    let run = run_update(&["--priority", "7"], &[]);
    run.assert_success();
    let writes = run.writes();
    assert_eq!(writes.len(), 1);
    assert!(writes[0].target.starts_with("/source-bucket"));
}

#[test]
fn tls_update_refuses_to_guess_the_redacted_access_key() {
    let ca_file = tempfile::NamedTempFile::new().expect("create CA file");
    std::fs::write(ca_file.path(), CA_PEM).expect("write CA file");
    let ca_path = ca_file.path().to_str().expect("UTF-8 CA path");
    let other = target_alias("other-access");
    let matching = target_alias("target-access");
    let aliases = [("aother", other.as_str()), ("target", matching.as_str())];

    for flags in [vec!["--insecure"], vec!["--ca-cert", ca_path]] {
        let run = run_update(&flags, &aliases);
        run.assert_rejected_before_any_write(5);
        assert!(!run.stderr().contains("target-secret"));
    }
}

#[test]
fn tls_update_without_a_matching_alias_is_rejected() {
    let other = target_alias("other-access");
    let run = run_update(
        &["--insecure", "--bandwidth", "1"],
        &[("other", other.as_str())],
    );
    run.assert_rejected_before_any_write(5);
    let stderr = run.stderr();
    assert!(stderr.contains(TARGET_ENDPOINT), "stderr: {stderr}");
    assert!(stderr.contains("alias"), "stderr: {stderr}");
    assert!(!stderr.contains("target-access"), "stderr: {stderr}");
    assert!(!stderr.contains("target-secret"), "stderr: {stderr}");
}

#[test]
fn update_rejects_a_storage_class_the_target_does_not_have() {
    let run = run_update(&["--storage-class", "STANDARD_IA", "--sync", "true"], &[]);
    run.assert_rejected_before_any_write(7);
    let stderr = run.stderr();
    assert!(stderr.contains("STANDARD_IA"), "stderr: {stderr}");
}

#[test]
fn update_accepts_the_storage_class_the_target_already_has() {
    let run = run_update(&["--storage-class", "STANDARD"], &[]);
    run.assert_success();
    let writes = run.writes();
    assert_eq!(writes.len(), 1);
    assert!(writes[0].target.starts_with("/source-bucket"));
}

#[test]
fn import_updates_the_values_of_an_existing_target() {
    let mut target = exported_target();
    let values = target.as_object_mut().unwrap();
    values.remove("credentials");
    values.remove("caCertPem");
    let run = run_import(target, &[]);
    run.assert_success();
    let (named, body) = run.target_update();
    assert_eq!(named, groups(&VALUE_GROUPS));
    assert_eq!(body["options"]["bandwidthLimit"], 104_857_600);
    assert_eq!(body["options"]["replicationSync"], true);
}

#[test]
fn import_with_a_secret_key_replaces_the_connection_settings() {
    let mut target = exported_target();
    target["credentials"] = json!({"accessKey": "new-access", "secretKey": "new-secret"});
    // A redacted CA cannot be safely reconstructed.
    let fields = target.as_object_mut().expect("target object");
    fields.remove("skipTlsVerify");
    fields.remove("caCertPem");

    let refused = run_import(target.clone(), &[]);
    refused.assert_rejected_before_any_write(1);
    assert!(refused.stderr().contains("CA certificate"));
    target["caCertPem"] = json!(CA_PEM);
    let run = run_import(target, &[]);
    run.assert_success();
    let (named, body) = run.target_update();
    assert!(named.contains("creds"));
    assert_eq!(body["credentials"]["accessKey"], "new-access");
    assert_eq!(body["credentials"]["secretKey"], "new-secret");
    assert_eq!(body["options"]["skipTlsVerify"], false);
    assert_eq!(body["options"]["caCertPem"], CA_PEM);
}

#[test]
fn import_that_changes_tls_settings_needs_the_target_credentials() {
    let mut target = exported_target();
    target["skipTlsVerify"] = json!(true);
    target["caCertPem"] = json!("");

    run_import(target.clone(), &[]).assert_rejected_before_any_write(5);

    let matching = target_alias("target-access");
    let run = run_import(target, &[("target", matching.as_str())]);
    run.assert_success();
    let (named, body) = run.target_update();
    assert!(named.contains("creds"));
    assert_eq!(body["credentials"]["secretKey"], "target-secret");
    assert_eq!(body["options"]["skipTlsVerify"], true);
}

#[test]
fn import_rejects_a_storage_class_the_target_does_not_have() {
    let mut target = exported_target();
    target["storage_class"] = json!("STANDARD_IA");
    run_import(target, &[]).assert_rejected_before_any_write(7);
}

fn field_groups(request: &CapturedAdminRequest, body: &Value) -> BTreeSet<&'static str> {
    assert!(request.headers.contains("AWS4-HMAC-SHA256"));
    assert_eq!(body["name"], RESOURCE);
    assert_eq!(body["etag"], "\"r1\"");
    let mask = body
        .as_object()
        .unwrap()
        .keys()
        .filter(|k| !matches!(k.as_str(), "name" | "etag"))
        .cloned()
        .collect::<Vec<_>>()
        .join("%2C");
    assert_eq!(
        request.target,
        format!("{COLLECTION}/target-id?updateMask={mask}")
    );
    let mut groups = BTreeSet::new();
    if body.get("credentials").is_some() {
        assert!(body.get("source").is_some());
        groups.insert("creds");
    }
    if let Some(options) = body["options"].as_object() {
        for option in options.keys() {
            groups.insert(match option.as_str() {
                "replicationSync" => "sync",
                "path" => "path",
                "healthCheckDuration" => "healthcheck",
                "bandwidthLimit" => "bandwidth",
                "disableProxy" => "proxy",
                "skipTlsVerify" | "caCertPem" => "creds",
                _ => panic!("unexpected field {option}"),
            });
        }
    }
    groups
}
