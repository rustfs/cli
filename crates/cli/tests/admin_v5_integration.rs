//! Run with the integration feature and RC_REAL_RUSTFS_BINARY set to a V5 server.
#![cfg(feature = "integration")]

mod admin_support;
#[path = "admin_support/real_backend.rs"]
mod real_backend;

use real_backend::{ALIAS, run_rc_success, with_server};
use serde_json::Value;

fn admin_json(args: &[&str]) -> Value {
    with_server(|config_dir, endpoints| {
        let output = run_rc_success(config_dir, endpoints, args, "read Admin V5 status");
        serde_json::from_slice(&output.stdout).expect("valid command JSON")
    })
}

#[test]
fn test_admin_info_cluster() {
    let json = admin_json(&["admin", "info", "cluster", ALIAS, "--json"]);
    assert!(json["mode"].is_string());
    assert!(
        json["deploymentId"]
            .as_str()
            .is_some_and(|id| !id.is_empty())
    );
}

#[test]
fn test_admin_info_server() {
    let json = admin_json(&["admin", "info", "server", ALIAS, "--json"]);
    assert!(
        json["servers"]
            .as_array()
            .is_some_and(|servers| !servers.is_empty())
    );
}

#[test]
fn test_admin_info_disk() {
    let json = admin_json(&["admin", "info", "disk", ALIAS, "--json"]);
    assert!(
        json["disks"]
            .as_array()
            .is_some_and(|disks| !disks.is_empty())
    );
}

#[test]
fn test_admin_heal_status() {
    let json = admin_json(&["admin", "heal", "status", ALIAS, "--json"]);
    assert!(json.get("healId").is_some());
    assert!(json["healing"].is_boolean());
}

#[test]
fn test_bucket_quota_set_info_clear() {
    with_server(|config_dir, endpoints| {
        let bucket = "rc-quota-contract";
        let path = format!("{ALIAS}/{bucket}");
        run_rc_success(config_dir, endpoints, &["mb", &path], "create quota bucket");
        let quota = |args: &[&str]| -> Value {
            let output = run_rc_success(config_dir, endpoints, args, "manage bucket quota");
            let json: Value = serde_json::from_slice(&output.stdout).expect("valid quota JSON");
            assert_eq!(json["bucket"], bucket);
            json
        };
        for json in [
            quota(&["quota", "set", &path, "64MiB", "--json"]),
            quota(&["quota", "info", &path, "--json"]),
        ] {
            assert_eq!(json["quota"], 64 * 1024 * 1024);
            assert_eq!(json["quotaType"], "HARD");
        }
        for json in [
            quota(&["quota", "clear", &path, "--json"]),
            quota(&["quota", "info", &path, "--json"]),
        ] {
            assert_eq!(json.get("quota"), Some(&Value::Null));
            assert_eq!(json["quotaType"], "UNLIMITED");
        }
    });
}
