#![cfg(not(windows))]
mod admin_support;
mod native_support;
use serde_json::json;
#[test]
fn policy_entities_dispatches_after_capability_gate_and_emits_redacted_v3_json() {
    let (value, requests) = native_support::run(
        &[
            "policy",
            "entities",
            "myalias",
            "--user",
            "alice@example.com",
            "--user",
            "bob",
            "--group",
            "ops-team",
            "--policy",
            "read only",
        ],
        vec![
            (
                "GET",
                "apiCapabilities".into(),
                json!({"name":"apiCapabilities","apiVersion":"v5","methods":["SearchPolicyBindings"]}),
            ),
            (
                "POST",
                "policyBindings:search".into(),
                json!({"policyBindings":[{"principal":"users/alice@example.com","policies":["policies/read only"],"secretKey":"must-not-leak"},{"principal":"groups/ops-team","policies":["policies/read only"]}],"sessionToken":"must-not-leak"}),
            ),
        ],
    );
    assert_eq!(value["schema_version"], 3);
    assert_eq!(value["type"], "iam_policy_entities");
    assert_eq!(
        value["data"]["user_mappings"][0]["user"],
        "alice@example.com"
    );
    assert_eq!(value["data"]["group_mappings"][0]["group"], "ops-team");
    assert_eq!(
        value["data"]["policy_mappings"][0]["users"],
        json!(["alice@example.com"])
    );
    assert_eq!(
        value["data"]["policy_mappings"][0]["groups"],
        json!(["ops-team"])
    );
    assert!(!value.to_string().contains("must-not-leak"));
    let search: serde_json::Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(
        search,
        json!({"principals":["users/alice@example.com","users/bob","groups/ops-team"],"policies":["policies/read only"]})
    );
}
