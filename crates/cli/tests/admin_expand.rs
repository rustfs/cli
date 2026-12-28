#![cfg(not(windows))]
mod admin_support;
mod native_support;
use native_support::run;
use serde_json::json;

#[test]
fn scale_start_dispatches_to_rebalance_start_with_expansion_json() {
    let (out, _) = run(
        &["scale", "start", "myalias"],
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
fn expand_status_dispatches_to_rebalance_status_json() {
    let (out, _) = run(
        &["expand", "status", "myalias"],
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
fn expand_stop_dispatches_to_rebalance_stop_with_expansion_json() {
    let (out, _) = run(
        &["expand", "stop", "myalias"],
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
