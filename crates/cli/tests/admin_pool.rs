#![cfg(not(windows))]
mod admin_support;
mod native_support;
use native_support::run;
use serde_json::json;

#[test]
fn pool_list_dispatches_to_pool_list_json() {
    let (out, _) = run(
        &["pool", "list", "myalias"],
        vec![(
            "GET",
            "pools?view=OPERATIONS".into(),
            json!({"pools": [{"name": "pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "state": "CONFIGURED", "erasureSets": 1, "stripeWidth": 4, "standardParity": 2, "rrsParity": 1, "totalBytes": "100", "usedBytes": "20", "etag": "\"p\""}]}),
        )],
    );
    assert_eq!(
        out,
        json!({"pools": [{"name": "pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "state": "CONFIGURED", "erasureSets": 1, "stripeWidth": 4, "standardParity": 2, "rrsParity": 1, "totalBytes": "100", "usedBytes": "20", "etag": "\"p\""}]})
    );
}

#[test]
fn pool_status_without_target_dispatches_to_pool_list_json() {
    let (out, _) = run(
        &["pool", "status", "myalias"],
        vec![(
            "GET",
            "pools?view=OPERATIONS".into(),
            json!({"pools": [{"name": "pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "state": "CONFIGURED", "erasureSets": 1, "stripeWidth": 4, "standardParity": 2, "rrsParity": 1, "totalBytes": "100", "usedBytes": "20", "etag": "\"p\""}]}),
        )],
    );
    assert_eq!(
        out,
        json!({"pools": [{"name": "pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "state": "CONFIGURED", "erasureSets": 1, "stripeWidth": 4, "standardParity": 2, "rrsParity": 1, "totalBytes": "100", "usedBytes": "20", "etag": "\"p\""}]})
    );
}

#[test]
fn pool_status_dispatches_by_id_pool_json() {
    let (out, _) = run(
        &[
            "pool",
            "status",
            "myalias",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "--by-id",
        ],
        vec![(
            "GET",
            "pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            json!({"name": "pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "state": "CONFIGURED", "erasureSets": 1, "stripeWidth": 4, "standardParity": 2, "rrsParity": 1, "totalBytes": "100", "usedBytes": "20", "etag": "\"p\""}),
        )],
    );
    assert_eq!(
        out,
        json!({"name": "pools/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "state": "CONFIGURED", "erasureSets": 1, "stripeWidth": 4, "standardParity": 2, "rrsParity": 1, "totalBytes": "100", "usedBytes": "20", "etag": "\"p\""})
    );
}

#[test]
fn pool_status_resolves_zero_based_index_and_command_line_from_snapshot() {
    let row = json!({"name":format!("pools/{}", "b".repeat(64)), "poolIndex":2, "endpointSetHash":"sha256:d5091f6da56ee2831bf82ae4226e28ed67825e2e935fad7a3b719be47d764503"});
    for selector in [vec!["2", "--by-id"], vec!["/data2"]] {
        let mut args = vec!["pool", "status", "myalias"];
        args.extend(selector);
        let (out, _) = run(
            &args,
            vec![(
                "GET",
                "pools?view=OPERATIONS".into(),
                json!({"snapshotEtag":"\"snapshot\"","pools":[row]}),
            )],
        );
        assert_eq!(out, row);
    }
}

#[test]
fn detail_commands_use_the_requested_v5_snapshot() {
    let row = json!({"name": format!("pools/{}", "a".repeat(64)), "id":2,"cmdline":"/data2", "status":"Active"});
    let document = json!({"snapshotEtag":"\"revision\"", "pools":[row]});
    for (args, path, expected) in [
        (
            vec!["pool", "list", "myalias", "--detail"],
            "pools",
            &document,
        ),
        (
            vec!["pool", "status", "myalias", "2", "--by-id", "--detail"],
            "pools",
            &row,
        ),
        (
            vec!["pool", "status", "myalias", "/data2", "--detail"],
            "pools",
            &row,
        ),
        (
            vec!["decommission", "status", "myalias", "--detail"],
            "decommissions",
            &document,
        ),
    ] {
        let (out, _) = run(
            &args,
            vec![("GET", format!("{path}?view=DETAIL"), document.clone())],
        );
        assert_eq!(&out, expected);
    }
    let idle =
        json!({"name":"rebalance","state":"NOT_STARTED","pools":[],"pendingTerminalReload":false});
    let (out, _) = run(
        &["rebalance", "status", "myalias", "--detail"],
        vec![("GET", "rebalance?view=DETAIL".into(), idle.clone())],
    );
    assert_eq!(out, idle);
}
