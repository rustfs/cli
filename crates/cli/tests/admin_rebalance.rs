#![cfg(not(windows))]
mod admin_support;
mod native_support;
use native_support::run;
use serde_json::json;

#[test]
fn rebalance_start_dispatches_to_rebalance_start_json() {
    let (out, _) = run(
        &["rebalance", "start", "myalias"],
        vec![(
            "POST",
            "cluster:startRebalance".into(),
            json!({"name": "operations/x", "done": false, "metadata": {"state": "RUNNING", "target": "rebalance"}}),
        )],
    );
    assert_eq!(out["name"], "operations/x");
    assert_eq!(out["done"], false);
}

#[test]
fn rebalance_status_dispatches_to_rebalance_status_json() {
    let (out, _) = run(
        &["rebalance", "status", "myalias"],
        vec![(
            "GET",
            "rebalance".into(),
            json!({"name": "rebalance", "operation": "operations/x", "state": "RUNNING", "pendingTerminalReload": false, "pools": []}),
        )],
    );
    assert_eq!(out["state"], "RUNNING");
    assert_eq!(out["operation"], "operations/x");
}

#[test]
fn rebalance_stop_dispatches_to_rebalance_stop_json() {
    let (out, _) = run(
        &["rebalance", "stop", "myalias"],
        vec![
            (
                "GET",
                "rebalance".into(),
                json!({"name": "rebalance", "operation": "operations/x", "state": "RUNNING", "pendingTerminalReload": false, "pools": []}),
            ),
            ("POST", "operations/x:cancel".into(), json!({})),
        ],
    );
    assert_eq!(out, json!({}));
}
