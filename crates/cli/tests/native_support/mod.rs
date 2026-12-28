use super::admin_support::{
    CapturedAdminRequest, rc_binary, rc_host_alias, start_routed_test_server,
};
use serde_json::Value;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Exercise the actual CLI against a management-only listener and an unreachable data endpoint.
pub fn run(args: &[&str], steps: Vec<(&str, String, Value)>) -> (Value, Vec<CapturedAdminRequest>) {
    let config = tempfile::tempdir().unwrap();
    let bodies = steps
        .iter()
        .map(|(_, _, body)| body.to_string())
        .collect::<Vec<_>>();
    let index = AtomicUsize::new(0);
    let (endpoint, receiver) =
        start_routed_test_server(
            move |_| match bodies.get(index.fetch_add(1, Ordering::SeqCst)) {
                Some(body) => ("200 OK", body.clone()),
                None => ("500 Internal Server Error", String::new()),
            },
        );
    let out = Command::new(rc_binary())
        .args(["--json", "admin"])
        .args(args)
        .env("RC_CONFIG_DIR", config.path())
        .env("RC_HOST_myalias", rc_host_alias("http://127.0.0.1:1"))
        .env("RC_ADMIN_ENDPOINT_myalias", endpoint)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
        .output()
        .unwrap();
    let requests = receiver.try_iter().collect::<Vec<_>>();
    assert_eq!(
        requests.len(),
        steps.len(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    for (request, (method, path, _)) in requests.iter().zip(steps) {
        assert_eq!(request.method, method);
        if path.ends_with("requestId=") {
            let uuid = request
                .target
                .strip_prefix(&format!("/rustfs/admin/v5/{path}"))
                .unwrap();
            rc_core::admin::recovery::validate_recovery_uuid(uuid).unwrap();
            assert_eq!(&uuid[14..15], "4");
        } else {
            assert_eq!(request.target, format!("/rustfs/admin/v5/{path}"));
        }
        assert!(
            request
                .headers
                .to_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
    }
    assert!(
        out.status.success(),
        "{args:?} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (serde_json::from_slice(&out.stdout).unwrap(), requests)
}
