#![cfg(not(windows))]
mod admin_support;
mod native_support;
use native_support::run;
use serde_json::json;

#[test]
fn decommission_start_dispatches_by_id_pool_json() {
    let (out, requests) = run(
        &[
            "decommission",
            "start",
            "myalias",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "--by-id",
        ],
        vec![
            (
                "GET",
                "pools?view=OPERATIONS".into(),
                json!({"pools": [], "snapshotEtag": "\"s\""}),
            ),
            (
                "POST",
                "decommissions".into(),
                json!({"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "RUNNING"}, "etag": "\"d\""}),
            ),
        ],
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[1].body).unwrap(),
        json!({"pools":["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],"etag":"\"s\""})
    );
    assert_eq!(out["progress"]["state"], "RUNNING");
}

#[test]
fn decommission_status_without_pool_dispatches_to_decommission_status_json() {
    let (out, _) = run(
        &["decommission", "status", "myalias"],
        vec![(
            "GET",
            "decommissions".into(),
            json!({"decommissions": [{"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "RUNNING"}, "etag": "\"d\""}]}),
        )],
    );
    assert_eq!(
        out["decommissions"][0]["pools"][0],
        "pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
}

#[test]
fn decommission_status_with_pool_dispatches_to_decommission_status_json() {
    let (out,_)=run(&["decommission", "status", "myalias", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "--by-id"],vec![("GET","decommissions?pool=pools%2Faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),json!({"decommissions": [{"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "RUNNING"}, "etag": "\"d\""}]}))]);
    assert_eq!(
        out["decommissions"][0]["pools"][0],
        "pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
}

#[test]
fn decom_cancel_dispatches_by_id_pool_json() {
    let (out,requests)=run(&["decom", "cancel", "myalias", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "--by-id"],vec![("GET","decommissions?pool=pools%2Faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),json!({"decommissions": [{"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "RUNNING"}, "etag": "\"d\""}]})),("POST","decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:cancel".into(),json!({"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "RUNNING"}, "etag": "\"d\""}))]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[1].body).unwrap()["etag"],
        "\"d\""
    );
    assert_eq!(
        out,
        json!({"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "RUNNING"}, "etag": "\"d\""})
    );
}

#[test]
fn decommission_clear_dispatches_by_id_pool_json() {
    let (out,requests)=run(&["decommission", "clear", "myalias", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "--by-id"],vec![("GET","decommissions?pool=pools%2Faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),json!({"decommissions": [{"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "RUNNING"}, "etag": "\"d\""}]})),("POST","decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:clear".into(),json!({}))]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[1].body).unwrap()["etag"],
        "\"d\""
    );
    assert_eq!(out, json!({}));
}
