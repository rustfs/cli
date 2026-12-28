#![cfg(not(windows))]
mod admin_support;
mod native_support;
use serde_json::json;

#[test]
fn access_key_info_dispatches_to_access_key_info_json() {
    let record = json!({"name":"accessKeys/svc-ldap","provider":"ldap","kind":"SERVICE_ACCOUNT","parent":"ldap-parent","enabled":true,"etag":"\"key-3\""});
    let (result, _) = native_support::run(
        &["access-key", "info", "myalias", "svc-ldap"],
        vec![("GET", "accessKeys/svc-ldap".into(), record.clone())],
    );
    assert_eq!(result, record);
}
