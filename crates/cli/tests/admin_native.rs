mod admin_support;

use admin_support::{rc_binary, rc_host_alias, start_routed_test_server};
use std::process::{Command, Output};

fn run(endpoint: &str, args: &[&str]) -> Output {
    let config = tempfile::tempdir().unwrap();
    Command::new(rc_binary())
        .arg("--json")
        .arg("admin")
        .args(args)
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_local", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_local", endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .output()
        .unwrap()
}

#[test]
fn native_groups_follow_opaque_pages_and_use_management_only() {
    let (endpoint, requests) = start_routed_test_server(|r| match r.target.as_str() {
        "/rustfs/admin/v5/groups" => (
            "200 OK",
            r#"{"groups":[{"name":"groups/team","status":"ENABLED"}],"nextPageToken":"a+/="}"#
                .to_string(),
        ),
        "/rustfs/admin/v5/groups?pageToken=a%2B%2F%3D" => (
            "200 OK",
            r#"{"groups":[{"name":"groups/two","status":"DISABLED"}]}"#.to_string(),
        ),
        _ => ("404 Not Found", String::new()),
    });
    let out = run(&endpoint, &["group", "list", "local"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["groups"], serde_json::json!(["team", "two"]));
    assert_eq!(requests.try_iter().count(), 2);
}

#[test]
fn native_user_delete_uses_exact_revision_and_never_retries_conflicts() {
    let (endpoint, requests) = start_routed_test_server(|r| {
        match (r.method.as_str(),r.target.as_str()){
 ("GET","/rustfs/admin/v5/users/alice")=>("200 OK",r#"{"name":"users/alice","accessKey":"alice","etag":"\"revision-1\"","status":"ENABLED"}"#.to_string()),
 ("DELETE","/rustfs/admin/v5/users/alice?etag=%22revision-1%22")=>("409 Conflict",r#"{"error":{"message":"sensitive-test-marker"}}"#.to_string()),
 _=>("404 Not Found",String::new())
 }
    });
    let out = run(&endpoint, &["user", "remove", "local", "alice"]);
    assert!(!out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("sensitive-test-marker"));
    let requests: Vec<_> = requests.try_iter().map(|r| (r.method, r.target)).collect();
    assert_eq!(
        requests,
        vec![
            ("GET".into(), "/rustfs/admin/v5/users/alice".into()),
            (
                "DELETE".into(),
                "/rustfs/admin/v5/users/alice?etag=%22revision-1%22".into()
            )
        ]
    );
}
