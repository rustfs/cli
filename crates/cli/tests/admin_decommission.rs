#![cfg(not(windows))]
mod admin_support;
mod native_support;
use native_support::run;
use serde_json::json;

#[test]
fn decommission_start_dispatches_by_id_pool_json() {
    let (out, requests) = run(
        &["decommission", "start", "myalias", "2", "--by-id"],
        vec![
            (
                "GET",
                "pools?view=OPERATIONS".into(),
                json!({"pools": [{"poolIndex":2,"name":format!("pools/{}", "a".repeat(64))}], "snapshotEtag": "\"s\""}),
            ),
            (
                "POST",
                "decommissions?requestId=".into(),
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
    let (out,requests)=run(&["decom", "cancel", "myalias", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "--by-id"],vec![("GET","decommissions?pool=pools%2Faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),json!({"decommissions": [{"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "RUNNING"}, "etag": "\"d\""}]})),("POST","decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:cancel".into(),json!({"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "CANCELLED"}, "etag": "\"d\""}))]);
    let body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
    rc_core::admin::recovery::validate_recovery_uuid(body["requestId"].as_str().unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[1].body).unwrap()["etag"],
        "\"d\""
    );
    assert_eq!(
        out,
        json!({"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "CANCELLED"}, "etag": "\"d\""})
    );
}

#[test]
fn decommission_clear_dispatches_by_id_pool_json() {
    let (out,requests)=run(&["decommission", "clear", "myalias", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "--by-id"],vec![("GET","decommissions?pool=pools%2Faaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),json!({"decommissions": [{"name": "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "pools": ["pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "progress": {"state": "CANCELLED"}, "etag": "\"d\""}]})),("POST","decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:clear".into(),json!({}))]);
    let body: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
    rc_core::admin::recovery::validate_recovery_uuid(body["requestId"].as_str().unwrap()).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[1].body).unwrap()["etag"],
        "\"d\""
    );
    assert_eq!(out, json!({}));
}

#[test]
fn multi_pool_start_is_one_conditional_submission_across_pages() {
    let first = format!("pools/{}", "b".repeat(64));
    let second = format!("pools/{}", "a".repeat(64));
    let (out, requests) = run(
        &["decommission", "start", "myalias", "/data2,/data1"],
        vec![
            (
                "GET",
                "pools?view=OPERATIONS".into(),
                json!({"pools":[{"name":second,"endpointSetHash":"sha256:2a3891a8ce3a016bbeb46a771da04c5c625fd36cd7cdccaa6f003d7ae2fadb1b"}],"snapshotEtag":"\"s\"","nextPageToken":"p+2"}),
            ),
            (
                "GET",
                "pools?view=OPERATIONS&pageToken=p%2B2".into(),
                json!({"pools":[{"name":first,"endpointSetHash":"sha256:d5091f6da56ee2831bf82ae4226e28ed67825e2e935fad7a3b719be47d764503"}],"snapshotEtag":"\"s\""}),
            ),
            (
                "POST",
                "decommissions?requestId=".into(),
                json!({"name":format!("decommissions/{}", "c".repeat(64)), "pools":[first],"etag":"\"run\"","progress":{"state":"RUNNING"}}),
            ),
        ],
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&requests[2].body).unwrap(),
        json!({"pools":[first,second],"etag":"\"s\""})
    );
    assert_eq!(out["pools"], json!([first]));
}

#[test]
fn invalid_pool_snapshots_and_wrong_decommission_receipts_never_trigger_retries() {
    for (case, selector, expected_calls) in [
        ("duplicate", "0,0", 1),
        ("missing", "0,2", 1),
        ("ambiguous", "0", 1),
        ("stale", "0,1", 2),
        ("wrong", "0,1", 2),
    ] {
        let config = tempfile::tempdir().unwrap();
        let first = format!("pools/{}", "a".repeat(64));
        let second = format!("pools/{}", "b".repeat(64));
        let (endpoint, rx) = admin_support::start_routed_test_server(move |request| {
            let value = if request.method == "POST" {
                json!({"name":format!("decommissions/{}", "c".repeat(64)), "pools":[second],"progress":{"state":"RUNNING"},"etag":"\"running\""})
            } else if case == "stale" {
                if request.target.contains("pageToken=") {
                    json!({"pools":[{"name":second,"poolIndex":1}],"snapshotEtag":"\"new\""})
                } else {
                    json!({"pools":[{"name":first,"poolIndex":0}],"snapshotEtag":"\"old\"","nextPageToken":"more"})
                }
            } else {
                json!({"pools":[{"name":first,"poolIndex":0},{"name":second,"poolIndex":if case=="ambiguous"{0}else{1}}],"snapshotEtag":"\"current\""})
            };
            ("200 OK", value.to_string())
        });
        let out = std::process::Command::new(admin_support::rc_binary())
            .args([
                "--json",
                "admin",
                "decommission",
                "start",
                "myalias",
                selector,
                "--by-id",
            ])
            .env("RC_CONFIG_DIR", config.path())
            .env(
                "RC_HOST_myalias",
                admin_support::rc_host_alias("http://127.0.0.1:1"),
            )
            .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
            .env("NO_PROXY", "*")
            .env("no_proxy", "*")
            .output()
            .unwrap();
        assert!(!out.status.success(), "{case}");
        let calls = rx.try_iter().collect::<Vec<_>>();
        assert_eq!(calls.len(), expected_calls, "{case}");
        assert_eq!(
            calls.iter().filter(|r| r.method == "POST").count(),
            usize::from(case == "wrong")
        );
        if case == "wrong" {
            assert!(String::from_utf8_lossy(&out.stderr).contains("outcome is unknown"));
            let body: serde_json::Value = serde_json::from_slice(&calls[1].body).unwrap();
            assert_eq!(
                body["pools"],
                json!([
                    format!("pools/{}", "a".repeat(64)),
                    format!("pools/{}", "b".repeat(64))
                ])
            );
        }
    }
}
