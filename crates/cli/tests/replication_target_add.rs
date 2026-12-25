//! Process-level contracts for the remote target behind `replication add`.
//!
//! The server answers a create request for a known destination with the ARN of
//! the stored target and ignores the rest of the body. `rc` therefore has to
//! tell a target it created from one that it found, both to apply the flags
//! and to clean up when the rule is rejected.

#![cfg(not(windows))]

mod admin_support;

use std::collections::BTreeSet;
use std::process::{Command, Output};

use admin_support::{CapturedAdminRequest, rc_binary, rc_host_alias, start_routed_test_server};
use serde_json::{Value, json};

const TARGET_ARN: &str = "arn:rustfs:replication:us-east-1:target-id:target-bucket";
const OTHER_ARN: &str = "arn:rustfs:replication:us-east-1:other-id:other-bucket";
const TARGET_ENDPOINT: &str = "target.example.com:9000";
const STORED_CA: &str = "-----BEGIN CERTIFICATE-----\nOLD\n-----END CERTIFICATE-----\n";
const NEW_CA: &str = "-----BEGIN CERTIFICATE-----\nNEW\n-----END CERTIFICATE-----\n";
const RULE_ERROR: &str = "Destination.StorageClass is not supported";
const CLEANUP_ERROR: &str = "target store is read-only";
const BAD_REQUEST: &str = "400 Bad Request";
const OK: &str = "200 OK";

/// What the server holds before the command and how it answers each write.
#[derive(Clone)]
struct Server {
    targets: Vec<Value>,
    list_status: &'static str,
    config_status: &'static str,
    update_status: &'static str,
    rule_status: &'static str,
    remove_status: &'static str,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            targets: vec![other_target()],
            list_status: OK,
            config_status: OK,
            update_status: OK,
            rule_status: OK,
            remove_status: "204 No Content",
        }
    }
}

impl Server {
    fn with_stored_target() -> Self {
        Self {
            targets: vec![other_target(), stored_target()],
            ..Self::default()
        }
    }

    fn respond(&self, request: &CapturedAdminRequest) -> (&'static str, String) {
        match kind(request) {
            Kind::Bucket => (OK, String::new()),
            Kind::ListTargets => (self.list_status, json!(self.targets).to_string()),
            Kind::ReadRules => (
                self.config_status,
                format!(
                    "<ReplicationConfiguration><Role>{OTHER_ARN}</Role><Rule><ID>rule-1</ID><Priority>1</Priority><Status>Enabled</Status><Destination><Bucket>{OTHER_ARN}</Bucket></Destination></Rule></ReplicationConfiguration>"
                ),
            ),
            Kind::Create => (OK, json!(TARGET_ARN).to_string()),
            Kind::Update => (self.update_status, json!(TARGET_ARN).to_string()),
            Kind::WriteRules if self.rule_status == OK => (OK, String::new()),
            Kind::WriteRules => (
                self.rule_status,
                format!(
                    "<Error><Code>InvalidRequest</Code><Message>{RULE_ERROR}</Message></Error>"
                ),
            ),
            Kind::RemoveTarget if self.remove_status == "204 No Content" => {
                (self.remove_status, String::new())
            }
            Kind::RemoveTarget => (
                self.remove_status,
                format!(
                    "<Error><Code>InvalidRequest</Code><Message>{CLEANUP_ERROR}</Message></Error>"
                ),
            ),
        }
    }

    fn with_stored_scheme(secure: bool) -> Self {
        let mut target = stored_target();
        target["secure"] = json!(secure);
        target["caCertPem"] = json!(if secure { STORED_CA } else { "" });
        Self {
            targets: vec![other_target(), target],
            ..Self::default()
        }
    }

    /// Run `rc bucket replication add` with an HTTPS alias for the destination.
    fn add(&self, flags: &[&str]) -> Run {
        self.add_over("https", flags)
    }

    fn add_over(&self, scheme: &str, flags: &[&str]) -> Run {
        let config_dir = tempfile::tempdir().expect("create isolated config dir");
        let server = self.clone();
        let (endpoint, receiver) = start_routed_test_server(move |request| server.respond(request));
        let output = Command::new(rc_binary())
            .args(["bucket", "replication", "add", "source/source-bucket"])
            .args(["--remote-bucket", "target/target-bucket", "--id", "rule-2"])
            .args(flags)
            .env("RC_CONFIG_DIR", config_dir.path())
            .env("RC_HOST_source", rc_host_alias(&endpoint))
            .env(
                "RC_HOST_target",
                format!("{scheme}://target-access:target-secret@{TARGET_ENDPOINT}"),
            )
            .output()
            .expect("execute rc");
        Run {
            output,
            requests: receiver.try_iter().collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Bucket,
    ListTargets,
    ReadRules,
    Create,
    Update,
    WriteRules,
    RemoveTarget,
}

fn kind(request: &CapturedAdminRequest) -> Kind {
    let target = request.target.as_str();
    match request.method.as_str() {
        "HEAD" => Kind::Bucket,
        "GET" if target.contains("/list-remote-targets?") => Kind::ListTargets,
        "GET" if target.contains("replication") => Kind::ReadRules,
        "PUT" if target.contains("/set-remote-target?") && target.contains("update=true") => {
            Kind::Update
        }
        "PUT" if target.contains("/set-remote-target?") => Kind::Create,
        "PUT" if target.contains("replication") => Kind::WriteRules,
        "DELETE" if target.contains("/remove-remote-target?") => Kind::RemoveTarget,
        method => panic!("unexpected request: {method} {target}"),
    }
}

struct Run {
    output: Output,
    requests: Vec<CapturedAdminRequest>,
}

impl Run {
    /// The writes that were sent, in order.
    fn writes(&self) -> Vec<Kind> {
        self.requests
            .iter()
            .map(kind)
            .filter(|kind| !matches!(kind, Kind::Bucket | Kind::ListTargets | Kind::ReadRules))
            .collect()
    }

    fn bodies(&self, wanted: Kind) -> Vec<Value> {
        self.requests
            .iter()
            .filter(|request| kind(request) == wanted)
            .map(|request| serde_json::from_slice(&request.body).expect("target body"))
            .collect()
    }

    /// The field groups that each target update names.
    fn update_groups(&self) -> Vec<BTreeSet<&str>> {
        self.requests
            .iter()
            .filter(|request| kind(request) == Kind::Update)
            .map(|request| {
                let (_, query) = request.target.split_once('?').expect("update query");
                query
                    .split('&')
                    .filter_map(|pair| pair.strip_suffix("=true"))
                    .filter(|key| *key != "update")
                    .collect()
            })
            .collect()
    }

    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    #[track_caller]
    fn assert_exit(&self, code: i32) {
        assert_eq!(
            self.output.status.code(),
            Some(code),
            "stderr: {}",
            self.stderr()
        );
    }
}

/// The admin listing of a stored target: madmin field names, durations in
/// nanoseconds and the secret key removed.
fn stored_target() -> Value {
    json!({
        "sourcebucket": "source-bucket",
        "endpoint": TARGET_ENDPOINT,
        "credentials": {"accessKey": "target-access", "secretKey": "", "sessionToken": "", "expiration": null},
        "targetbucket": "target-bucket",
        "secure": true,
        "path": "auto",
        "api": "s3v4",
        "arn": TARGET_ARN,
        "type": "replication",
        "region": "us-east-1",
        "bandwidthlimit": 209_715_200,
        "replicationSync": false,
        "storageclass": "STANDARD",
        "skipTlsVerify": false,
        "caCertPem": STORED_CA,
        "healthCheckDuration": 60_000_000_000_u64,
        "disableProxy": false,
        "isOnline": true
    })
}

/// A target of another rule, which no `add` in this file may touch.
fn other_target() -> Value {
    let mut target = stored_target();
    target["arn"] = json!(OTHER_ARN);
    target["targetbucket"] = json!("other-bucket");
    target
}

fn ca_file() -> tempfile::NamedTempFile {
    let file = tempfile::NamedTempFile::new().expect("create CA file");
    std::fs::write(file.path(), NEW_CA).expect("write CA file");
    file
}

#[test]
fn rejected_rule_removes_the_target_that_add_created() {
    let server = Server {
        rule_status: BAD_REQUEST,
        ..Server::default()
    };
    let run = server.add(&["--storage-class", "STANDARD_IA"]);

    run.assert_exit(1);
    assert_eq!(
        run.writes(),
        [Kind::Create, Kind::WriteRules, Kind::RemoveTarget]
    );
    let removal = run.requests.last().expect("removal request");
    let query = removal.target.replace("%3A", ":");
    assert!(
        query.ends_with(&format!("?bucket=source-bucket&arn={TARGET_ARN}")),
        "{query}"
    );
    assert!(
        run.stderr().contains(RULE_ERROR),
        "stderr: {}",
        run.stderr()
    );
}

#[test]
fn rejected_rule_keeps_a_target_that_already_existed() {
    let server = Server {
        rule_status: BAD_REQUEST,
        ..Server::with_stored_target()
    };
    let run = server.add(&[]);

    run.assert_exit(1);
    assert_eq!(run.writes(), [Kind::Create, Kind::WriteRules]);
}

#[test]
fn rejected_rule_restores_the_settings_of_an_existing_target() {
    let server = Server {
        rule_status: BAD_REQUEST,
        ..Server::with_stored_target()
    };
    let run = server.add(&["--bandwidth", "104857600", "--sync", "--insecure"]);

    run.assert_exit(1);
    assert_eq!(
        run.writes(),
        [Kind::Create, Kind::Update, Kind::WriteRules, Kind::Update]
    );
    let groups = run.update_groups();
    assert_eq!(groups[0], BTreeSet::from(["bandwidth", "creds", "sync"]));
    assert_eq!(groups[1], groups[0]);
    let restored = &run.bodies(Kind::Update)[1];
    assert_eq!(restored["arn"], TARGET_ARN);
    assert_eq!(restored["bandwidth_limit"], 209_715_200);
    assert_eq!(restored["replicationSync"], false);
    assert_eq!(restored["skipTlsVerify"], false);
    assert_eq!(restored["caCertPem"], STORED_CA);
    assert_eq!(restored["credentials"]["secretKey"], "target-secret");
}

#[test]
fn failed_cleanup_reports_both_errors_and_the_remaining_target() {
    let server = Server {
        rule_status: BAD_REQUEST,
        remove_status: BAD_REQUEST,
        ..Server::default()
    };
    let run = server.add(&[]);

    run.assert_exit(1);
    let stderr = run.stderr();
    for expected in [RULE_ERROR, CLEANUP_ERROR, TARGET_ARN] {
        assert!(stderr.contains(expected), "{expected} not in: {stderr}");
    }
}

#[test]
fn unreadable_target_list_stops_add_before_any_write() {
    let server = Server {
        list_status: "403 Forbidden",
        ..Server::default()
    };
    let run = server.add(&[]);
    run.assert_exit(1);
    assert_eq!(run.writes(), []);
}

#[test]
fn unreadable_rules_remove_the_target_that_add_created() {
    let server = Server {
        config_status: "403 Forbidden",
        ..Server::default()
    };
    let run = server.add(&[]);
    run.assert_exit(1);
    assert_eq!(run.writes(), [Kind::Create, Kind::RemoveTarget]);
    assert!(
        run.stderr().contains("Failed to get replication config"),
        "stderr: {}",
        run.stderr()
    );
}

#[test]
fn new_target_is_created_with_the_requested_settings() {
    let ca_file = ca_file();
    let ca_path = ca_file.path().to_str().expect("UTF-8 CA path");
    let run = Server::default().add(&[
        "--bandwidth",
        "104857600",
        "--sync",
        "--healthcheck-seconds",
        "120",
        "--disable-proxy",
        "--ca-cert",
        ca_path,
    ]);

    run.assert_exit(0);
    assert_eq!(run.writes(), [Kind::Create, Kind::WriteRules]);
    let created = &run.bodies(Kind::Create)[0];
    assert_eq!(created["bandwidth_limit"], 104_857_600);
    assert_eq!(created["replicationSync"], true);
    assert_eq!(created["healthCheckDuration"], 120);
    assert_eq!(created["disableProxy"], true);
    assert_eq!(created["caCertPem"], NEW_CA);
    assert_eq!(created["storage_class"], "STANDARD");
}

#[test]
fn new_target_without_flags_gets_the_defaults() {
    let run = Server::default().add(&[]);
    run.assert_exit(0);
    let created = &run.bodies(Kind::Create)[0];
    assert_eq!(created["bandwidth_limit"], 0);
    assert_eq!(created["replicationSync"], false);
    assert_eq!(created["healthCheckDuration"], 60);
    assert_eq!(created["disableProxy"], false);
}

#[test]
fn each_flag_is_applied_to_an_existing_target() {
    let ca_file = ca_file();
    let ca_path = ca_file.path().to_str().expect("UTF-8 CA path");
    for (flags, group, field, value) in [
        (
            vec!["--bandwidth", "0"],
            "bandwidth",
            "bandwidth_limit",
            json!(0),
        ),
        (vec!["--sync"], "sync", "replicationSync", json!(true)),
        (
            vec!["--healthcheck-seconds", "120"],
            "healthcheck",
            "healthCheckDuration",
            json!(120),
        ),
        (
            vec!["--disable-proxy"],
            "proxy",
            "disableProxy",
            json!(true),
        ),
        (vec!["--insecure"], "creds", "skipTlsVerify", json!(true)),
        (
            vec!["--ca-cert", ca_path],
            "creds",
            "caCertPem",
            json!(NEW_CA),
        ),
    ] {
        let run = Server::with_stored_target().add(&flags);
        run.assert_exit(0);
        assert_eq!(
            run.writes(),
            [Kind::Create, Kind::Update, Kind::WriteRules],
            "{flags:?}"
        );
        assert_eq!(run.update_groups(), [BTreeSet::from([group])], "{flags:?}");
        let updated = &run.bodies(Kind::Update)[0];
        assert_eq!(updated["arn"], TARGET_ARN, "{flags:?}");
        assert_eq!(updated[field], value, "{flags:?}");
        if group == "creds" {
            // The server replaces the whole connection group.
            assert_eq!(updated["endpoint"], TARGET_ENDPOINT);
            assert_eq!(updated["secure"], true);
            assert_eq!(updated["targetbucket"], "target-bucket");
            assert_eq!(updated["credentials"]["accessKey"], "target-access");
            assert_eq!(updated["credentials"]["secretKey"], "target-secret");
        }
    }
}

#[test]
fn insecure_replaces_the_stored_ca_of_an_existing_target() {
    let run = Server::with_stored_target().add(&["--insecure"]);
    run.assert_exit(0);
    // The server rejects a target that has both settings.
    assert_eq!(run.bodies(Kind::Update)[0]["caCertPem"], Value::Null);
}

#[test]
fn existing_target_follows_the_scheme_of_the_destination_alias() {
    // The server matches a stored target without comparing the scheme.
    for (scheme, secure) in [("https", true), ("http", false)] {
        let run = Server::with_stored_scheme(!secure).add_over(scheme, &[]);
        run.assert_exit(0);
        assert_eq!(
            run.writes(),
            [Kind::Create, Kind::Update, Kind::WriteRules],
            "{scheme}"
        );
        assert_eq!(run.update_groups(), [BTreeSet::from(["creds"])], "{scheme}");
        let updated = &run.bodies(Kind::Update)[0];
        assert_eq!(updated["secure"], secure, "{scheme}");
        assert_eq!(updated["endpoint"], TARGET_ENDPOINT, "{scheme}");
        assert_eq!(updated["credentials"]["secretKey"], "target-secret");
        // The server rejects TLS settings on an HTTP target.
        assert_eq!(updated["caCertPem"], Value::Null, "{scheme}");
        assert_eq!(updated["skipTlsVerify"], Value::Null, "{scheme}");
    }
}

#[test]
fn rejected_rule_restores_the_scheme_of_an_existing_target() {
    for (scheme, secure) in [("https", true), ("http", false)] {
        let server = Server {
            rule_status: BAD_REQUEST,
            ..Server::with_stored_scheme(!secure)
        };
        let run = server.add_over(scheme, &[]);
        run.assert_exit(1);
        assert_eq!(
            run.writes(),
            [Kind::Create, Kind::Update, Kind::WriteRules, Kind::Update],
            "{scheme}"
        );
        let restored = &run.bodies(Kind::Update)[1];
        assert_eq!(restored["secure"], !secure, "{scheme}");
        let stored_ca = if secure { "" } else { STORED_CA };
        assert_eq!(restored["caCertPem"], stored_ca, "{scheme}");
    }
}

#[test]
fn existing_target_keeps_the_settings_that_add_does_not_name() {
    let run = Server::with_stored_target().add(&[]);
    run.assert_exit(0);
    assert_eq!(run.writes(), [Kind::Create, Kind::WriteRules]);
}

#[test]
fn existing_target_with_the_requested_settings_is_not_updated() {
    let run = Server::with_stored_target().add(&[
        "--bandwidth",
        "209715200",
        "--healthcheck-seconds",
        "60",
        "--storage-class",
        "STANDARD",
    ]);
    run.assert_exit(0);
    assert_eq!(run.writes(), [Kind::Create, Kind::WriteRules]);
}

#[test]
fn different_storage_class_on_an_existing_target_is_rejected() {
    let run = Server::with_stored_target().add(&["--storage-class", "STANDARD_IA", "--sync"]);
    run.assert_exit(7);
    // The create request changes nothing here: it returned the stored target.
    assert_eq!(run.writes(), [Kind::Create]);
    assert!(
        run.stderr().contains("STANDARD_IA"),
        "stderr: {}",
        run.stderr()
    );
}

#[test]
fn rejected_target_update_writes_no_rule() {
    let server = Server {
        update_status: BAD_REQUEST,
        ..Server::with_stored_target()
    };
    let run = server.add(&["--sync"]);
    run.assert_exit(1);
    assert_eq!(run.writes(), [Kind::Create, Kind::Update]);
    assert!(
        run.stderr().contains("Failed to update remote target"),
        "stderr: {}",
        run.stderr()
    );
}
