#![cfg(not(windows))]
mod admin_support;
mod native_support;
use serde_json::json;
#[test]
fn policy_detach_dispatches_typed_multi_policy_request_and_emits_v3_result() {
    let (value, requests) = native_support::run(
        &[
            "policy",
            "detach",
            "myalias",
            "writeonly,readonly",
            "--user",
            "alice",
        ],
        vec![
            (
                "GET",
                "apiCapabilities".into(),
                json!({"name":"apiCapabilities","apiVersion":"v5","methods":["DetachPolicies","SearchPolicyBindings"]}),
            ),
            (
                "POST",
                "policyBindings:search".into(),
                json!({"policyBindings":[{"principal":"users/alice","policies":["policies/readonly"],"etag":"\"binding-1\"","secretKey":"must-not-leak"}]}),
            ),
            (
                "POST",
                "policyBindings:detach".into(),
                json!({"principal":"users/alice","policies":[],"etag":"\"binding-2\""}),
            ),
        ],
    );
    assert_eq!(value["schema_version"], 3);
    assert_eq!(value["type"], "iam_policy_detach");
    assert_eq!(value["data"]["entity"]["type"], "user");
    assert_eq!(value["data"]["entity"]["name"], "alice");
    assert_eq!(value["data"]["detached"], serde_json::json!(["readonly"]));
    assert_eq!(value["data"]["unchanged"], serde_json::json!(["writeonly"]));
    assert!(!value.to_string().contains("must-not-leak"));
    let search: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(search, json!({"principals":["users/alice"]}));
    let body: serde_json::Value = serde_json::from_slice(&requests[2].body).unwrap();
    assert_eq!(
        body,
        json!({"principal":"users/alice","policies":["policies/readonly","policies/writeonly"],"etag":"\"binding-1\""})
    );
}
