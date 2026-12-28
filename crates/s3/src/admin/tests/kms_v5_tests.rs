use super::*;
use serde_json::{Value, json};
const KEY: &str = r#"{"name":"kmsKeys/key-123","state":"ENABLED","etag":"\"one\"","keyUsage":"ENCRYPT_DECRYPT","tags":[{"key":"name","value":"archive"}],"plaintext_key":"MUST_NOT_APPEAR"}"#;
const CONFIGURED: &str =
    r#"{"name":"kms","state":"CONFIGURED","provider":"VAULT","etag":"\"one\""}"#;
const RUNNING: &str = r#"{"name":"kms","state":"RUNNING","provider":"VAULT","etag":"\"two\"","defaultKey":"kmsKeys/key-123","configuration":{"token":"MUST_NOT_APPEAR"}}"#;
const VERSION: &str = r#"{"etag":"\"one\""}"#;
fn body(r: &CapturedAdminRequest) -> Value {
    serde_json::from_slice(&r.body).expect("V5 JSON body")
}

#[tokio::test]
async fn kms_create_key_posts_name_as_reserved_tag_and_ignores_key_material() {
    let (endpoint, rx, h) = start_admin_test_server("200 OK", KEY);
    let request = KmsCreateKeyRequest {
        name: Some("archive".into()),
        description: Some("Archive key".into()),
        tags: BTreeMap::from([("environment".into(), "prod".into())]),
    };
    let result = admin_client_for_endpoint(&endpoint)
        .v5_kms_create(&request)
        .await
        .unwrap();
    assert_eq!(result["name"], "kmsKeys/key-123");
    assert_eq!(result["tags"][0]["value"], "archive");
    assert!(!result.to_string().contains("MUST_NOT_APPEAR"));
    let r = rx.recv().unwrap();
    assert_eq!(r.method, "POST");
    assert!(r.target.starts_with("/rustfs/admin/v5/kmsKeys?requestId="));
    assert_eq!(
        body(&r),
        json!({"description":"Archive key","tags":[{"key":"environment","value":"prod"},{"key":"name","value":"archive"}]})
    );
    h.join().unwrap();
}

#[tokio::test]
async fn kms_delete_and_cancel_use_native_lifecycle_routes() {
    let pending = r#"{"name":"kmsKeys/key-123","state":"PENDING_DELETION","etag":"\"two\"","deleteTime":"2026-07-28T00:00:00Z"}"#;
    let (endpoint, rx, h) = start_admin_sequence_server(vec![
        ("200 OK", KEY),
        ("200 OK", pending),
        ("200 OK", pending),
        ("200 OK", KEY),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    let result = client
        .v5_kms_delete(&KmsDeleteKeyRequest {
            key_id: "key-123".into(),
            pending_window_in_days: Some(7),
            force_immediate: false,
            confirm_key_id: None,
        })
        .await
        .unwrap();
    assert_eq!(result["deleteTime"], "2026-07-28T00:00:00Z");
    let key = client
        .v5_kms_key_action("key-123", "cancelDeletion", json!({}))
        .await
        .unwrap();
    assert_eq!(key["state"], "ENABLED");
    h.join().unwrap();
    let r = rx.into_iter().collect::<Vec<_>>();
    assert_eq!(r.len(), 4);
    for (i, suffix) in [(0, "scheduleDeletion"), (2, "cancelDeletion")] {
        assert_eq!(r[i].method, "GET");
        assert_eq!(r[i].target, "/rustfs/admin/v5/kmsKeys/key-123");
        assert_eq!(r[i + 1].method, "POST");
        assert_eq!(r[i + 1].target, format!("{}:{suffix}", r[i].target));
        assert_eq!(
            body(&r[i + 1])["etag"],
            if i == 0 { "\"one\"" } else { "\"two\"" }
        );
    }
    assert_eq!(body(&r[1])["pendingWindowInDays"], 7);
}

#[tokio::test]
async fn kms_mutation_errors_are_typed_and_do_not_echo_server_details() {
    for (status, body, expected) in [
        (
            "409 Conflict",
            r#"{"success":false,"message":"key already exists: MUST_NOT_APPEAR"}"#,
            "conflict",
        ),
        (
            "412 Precondition Failed",
            r#"{"success":false,"message":"key already exists: MUST_NOT_APPEAR"}"#,
            "conflict",
        ),
        (
            "500 Internal Server Error",
            r#"{"success":false,"message":"kms service is not running: MUST_NOT_APPEAR"}"#,
            "network",
        ),
        (
            "503 Service Unavailable",
            r#"{"success":false,"message":"kms service is not running: MUST_NOT_APPEAR"}"#,
            "network",
        ),
    ] {
        let (endpoint, _receiver, handle) = start_admin_test_server(status, body);
        let client = admin_client_for_endpoint(&endpoint);
        let error = client
            .v5_kms_create(&KmsCreateKeyRequest {
                name: None,
                description: None,
                tags: BTreeMap::new(),
            })
            .await
            .expect_err("mutation should fail");
        match expected {
            "conflict" => assert!(matches!(error, Error::Conflict(_))),
            "network" => assert!(matches!(error, Error::Network(_))),
            _ => panic!("unexpected expected error kind"),
        }
        assert!(!error.to_string().contains("MUST_NOT_APPEAR"));
        handle.join().expect("server thread should finish");
    }
}

#[tokio::test]
async fn kms_lifecycle_errors_are_typed_and_redacted() {
    for (status, body, expected) in [
        (
            "404 Not Found",
            r#"{"success":false,"message":"KMS service is not configured: MUST_NOT_APPEAR","status":"NotConfigured"}"#,
            "not_found",
        ),
        (
            "403 Forbidden",
            r#"{"message":"denied token MUST_NOT_APPEAR"}"#,
            "auth",
        ),
        (
            "503 Service Unavailable",
            r#"{"message":"unavailable token MUST_NOT_APPEAR"}"#,
            "network",
        ),
    ] {
        let (endpoint, _receiver, handle) = start_admin_test_server(status, body);
        let client = admin_client_for_endpoint(&endpoint);
        let error = client
            .v5_kms_control("start")
            .await
            .expect_err("start should fail");
        match expected {
            "not_found" => assert!(matches!(error, Error::NotFound(_))),
            "auth" => assert!(matches!(error, Error::Auth(_))),
            "network" => assert!(matches!(error, Error::Network(_))),
            _ => panic!("unexpected error kind"),
        }
        assert!(!error.to_string().contains("MUST_NOT_APPEAR"));
        handle.join().expect("server thread should finish");
    }
}

#[tokio::test]
async fn kms_configure_posts_strict_sensitive_request_without_debug_exposure() {
    let request: KmsConfigureRequest = serde_json::from_str(
            r#"{"backend_type":"VaultKV2","address":"https://vault.example","auth_method":{"Token":{"token":"VAULT_TOKEN_MUST_NOT_APPEAR"}},"mount_path":"transit","kv_mount":"secret","key_path_prefix":"rustfs/kms/keys"}"#,
        )
        .expect("configuration should deserialize");
    let (ep, rx, h) =
        start_admin_sequence_server(vec![("200 OK", VERSION), ("200 OK", CONFIGURED)]);
    assert_eq!(
        admin_client_for_endpoint(&ep)
            .kms_configure(&request)
            .await
            .unwrap(),
        KmsServiceState::Configured
    );

    let read = rx.recv().unwrap();
    assert_eq!(
        read.target,
        "/rustfs/admin/v5/kms/config?view=REVISION_ONLY"
    );
    let r = rx.recv().unwrap();
    assert_eq!(r.method, "POST");
    assert_eq!(r.target, "/rustfs/admin/v5/kms:configure");
    assert!(!r.headers.contains("VAULT_TOKEN_MUST_NOT_APPEAR"));
    assert!(!r.target.contains("VAULT_TOKEN_MUST_NOT_APPEAR"));
    let b = body(&r);
    assert_eq!(b["configuration"]["backend_type"], "VaultKV2");
    assert_eq!(
        b["configuration"]["auth_method"]["Token"]["token"],
        "VAULT_TOKEN_MUST_NOT_APPEAR"
    );
    assert_eq!(b["etag"], "\"one\"");
    assert!(b["requestId"].is_string());
    h.join().unwrap();
}

#[tokio::test]
async fn kms_reconfigure_start_restart_and_stop_use_native_routes() {
    let request: KmsConfigureRequest = serde_json::from_str(
            r#"{"backend_type":"VaultTransit","address":"https://vault.example","auth_method":{"Token":{"token":""}},"mount_path":"transit"}"#,
        )
        .expect("configuration should deserialize");
    let (ep, rx, h) = start_admin_sequence_server(vec![
        ("200 OK", VERSION),
        ("200 OK", RUNNING),
        ("200 OK", RUNNING),
        ("200 OK", RUNNING),
        ("200 OK", RUNNING),
        ("200 OK", RUNNING),
        ("200 OK", CONFIGURED),
    ]);
    let client = admin_client_for_endpoint(&ep);
    assert_eq!(
        client.kms_reconfigure(&request).await.unwrap(),
        KmsServiceState::Running
    );
    for action in ["start", "restart", "stop"] {
        let v = client.v5_kms_control(action).await.unwrap();
        assert_eq!(
            v["state"],
            if action == "stop" {
                "CONFIGURED"
            } else {
                "RUNNING"
            }
        );
    }
    h.join().unwrap();
    let r = rx.into_iter().collect::<Vec<_>>();
    assert_eq!(r.len(), 7);
    for (i, path) in [(1, "reconfigure"), (2, "start"), (4, "start"), (6, "stop")] {
        assert_eq!(r[i].method, "POST");
        assert_eq!(r[i].target, format!("/rustfs/admin/v5/kms:{path}"));
        assert!(body(&r[i])["requestId"].is_string());
    }
    assert!(body(&r[2]).get("force").is_none());
    assert_eq!(body(&r[4])["force"], true);
    assert_eq!(body(&r[4])["etag"], "\"two\"");
    assert_eq!(body(&r[6])["etag"], "\"two\"");
}

#[tokio::test]
async fn kms_status_uses_service_status_and_normalizes_safe_summary() {
    let detail = r#"{"name":"kms/status","state":"RUNNING","provider":"VAULT","backendStatus":"HEALTHY","checks":[],"cacheEnabled":false,"capabilities":{"encrypt":true,"unknown":"MUST_NOT_APPEAR"},"clusterConfig":{"consistent":true},"token":"MUST_NOT_APPEAR"}"#;
    let (ep, rx, h) = start_admin_sequence_server(vec![("200 OK", RUNNING), ("200 OK", detail)]);
    let v = admin_client_for_endpoint(&ep)
        .v5_kms_control("status")
        .await
        .unwrap();
    assert_eq!(v["state"], "RUNNING");
    assert_eq!(v["defaultKey"], "kmsKeys/key-123");
    assert_eq!(v["capabilities"]["encrypt"], true);
    assert_eq!(v["provider"], "VAULT");
    assert!(!v.to_string().contains("MUST_NOT_APPEAR"));
    assert_eq!(rx.recv().unwrap().target, "/rustfs/admin/v5/kms");
    assert_eq!(rx.recv().unwrap().target, "/rustfs/admin/v5/kms/status");
    h.join().unwrap();
}

#[tokio::test]
async fn kms_status_treats_unconfigured_as_a_stable_result() {
    let (ep, rx, h) = start_admin_test_server(
        "200 OK",
        r#"{"name":"kms","state":"NOT_CONFIGURED","provider":"UNKNOWN","etag":"\"one\"","error":"MUST_NOT_APPEAR"}"#,
    );
    let v = admin_client_for_endpoint(&ep)
        .v5_kms_control("status")
        .await
        .unwrap();
    assert_eq!(v["state"], "NOT_CONFIGURED");
    assert!(!v.to_string().contains("MUST_NOT_APPEAR"));
    assert!(v.get("defaultKey").is_none());
    h.join().unwrap();
    assert_eq!(rx.into_iter().count(), 1);
}

#[tokio::test]
async fn kms_status_redacts_server_error_details() {
    let (ep, rx, h) = start_admin_test_server(
        "200 OK",
        r#"{"name":"kms","state":"ERROR","provider":"UNKNOWN","etag":"\"one\"","error":"MUST_NOT_APPEAR"}"#,
    );
    let v = admin_client_for_endpoint(&ep)
        .v5_kms_control("status")
        .await
        .unwrap();
    assert_eq!(v["state"], "ERROR");
    assert!(!v.to_string().contains("MUST_NOT_APPEAR"));
    assert!(v.get("defaultKey").is_none());
    h.join().unwrap();
    assert_eq!(rx.into_iter().count(), 1);
}

#[tokio::test]
async fn kms_list_keys_encodes_pagination_and_normalizes_key_info() {
    let page =
        format!(r#"{{"kmsKeys":[{KEY}],"nextPageToken":"more","unreadableKeyIds":["lost"]}}"#);
    let (ep, rx, h) = start_admin_owned_test_server("200 OK", "application/json", page);
    let result = admin_client_for_endpoint(&ep)
        .v5_kms_keys(25, Some("marker/with space"))
        .await
        .unwrap();
    assert_eq!(result["kmsKeys"][0]["state"], "ENABLED");
    assert_eq!(result["kmsKeys"][0]["keyUsage"], "ENCRYPT_DECRYPT");
    assert_eq!(result["unreadableKeyIds"][0], "lost");
    assert_eq!(result["nextPageToken"], "more");
    assert!(!result.to_string().contains("MUST_NOT_APPEAR"));
    assert_eq!(
        rx.recv().unwrap().target,
        "/rustfs/admin/v5/kmsKeys?pageSize=25&pageToken=marker%2Fwith%20space"
    );
    h.join().unwrap();
}

#[tokio::test]
async fn kms_describe_key_encodes_path_segment() {
    let (ep, rx, h) = start_admin_sequence_server(vec![
        ("200 OK", V5_CAPS),
        ("200 OK", &KEY.replace("key-123", "archive%2Fkey%20one")),
    ]);
    let v = admin_client_for_endpoint(&ep)
        .v5_kms_key(Some("archive/key one"), false)
        .await
        .unwrap();
    assert_eq!(v["name"], "kmsKeys/archive%2Fkey%20one");
    assert_eq!(
        rx.recv().unwrap().target,
        "/rustfs/admin/v5/apiCapabilities"
    );
    assert_eq!(
        rx.recv().unwrap().target,
        "/rustfs/admin/v5/kmsKeys/archive%2Fkey%20one"
    );
    h.join().unwrap();
}

#[tokio::test]
async fn kms_status_preserves_auth_unavailable_and_malformed_failures() {
    for (status, body, expected) in [
        ("403 Forbidden", r#"{"Code":"AccessDenied"}"#, "auth"),
        (
            "503 Service Unavailable",
            r#"{"message":"kms service is not running"}"#,
            "network",
        ),
        ("200 OK", r#"{"status":"Running"#, "json"),
    ] {
        let (endpoint, _receiver, handle) = start_admin_test_server(status, body);
        let client = admin_client_for_endpoint(&endpoint);
        let error = client
            .v5_kms_control("status")
            .await
            .expect_err("response should fail");
        match expected {
            "auth" => assert!(matches!(error, Error::Auth(_))),
            "network" => assert!(matches!(error, Error::Network(_))),
            "json" => assert!(matches!(error, Error::General(_))),
            _ => panic!("unexpected expected error kind"),
        }
        handle.join().expect("server thread should finish");
    }
}

#[test]
fn rejects_an_unrecognized_kms_publication_before_reporting_success() {
    let publication = serde_json::json!({"name":"kms","state":"UNRECOGNIZED","provider":"local","etag":"\"one\""});
    assert!(native::kms_result(publication).is_err());
}

#[tokio::test]
async fn kms_default_key_accepts_bare_key_id_slash_provider_ids_and_optional_resource_prefix() {
    let bare_kms = r#"{"name":"kms","state":"RUNNING","provider":"local","etag":"\"two\"","defaultKey":"rustfs-master-key"}"#;
    let bare_key = r#"{"name":"kmsKeys/rustfs-master-key","state":"ENABLED","etag":"\"one\""}"#;
    let (ep, rx, h) = start_admin_sequence_server(vec![
        ("200 OK", bare_kms),
        ("200 OK", bare_kms),
        ("200 OK", bare_key),
        ("200 OK", RUNNING),
    ]);
    let client = admin_client_for_endpoint(&ep);
    assert_eq!(
        client.v5_kms_default_key().await.unwrap(),
        "rustfs-master-key"
    );
    let key = client.v5_kms_key(None, false).await.unwrap();
    assert_eq!(key["name"], "kmsKeys/rustfs-master-key");
    assert_eq!(client.v5_kms_default_key().await.unwrap(), "key-123");
    assert_eq!(rx.recv().unwrap().target, "/rustfs/admin/v5/kms");
    assert_eq!(rx.recv().unwrap().target, "/rustfs/admin/v5/kms");
    assert_eq!(
        rx.recv().unwrap().target,
        "/rustfs/admin/v5/kmsKeys/rustfs-master-key"
    );
    assert_eq!(rx.recv().unwrap().target, "/rustfs/admin/v5/kms");
    h.join().unwrap();

    for (raw_id, encoded_id) in [
        (
            "arn:aws:kms:us-east-1:111122223333:key/1234abcd",
            "arn%3Aaws%3Akms%3Aus-east-1%3A111122223333%3Akey%2F1234abcd",
        ),
        ("alias/rustfs-master", "alias%2Frustfs-master"),
        ("archive/key", "archive%2Fkey"),
    ] {
        let kms_body: &'static str = Box::leak(
            json!({"name":"kms","state":"RUNNING","provider":"aws","etag":"\"two\"","defaultKey":raw_id})
                .to_string()
                .into_boxed_str(),
        );
        let key_body: &'static str = Box::leak(
            json!({"name":format!("kmsKeys/{encoded_id}"),"state":"ENABLED","etag":"\"one\""})
                .to_string()
                .into_boxed_str(),
        );
        let (ep, rx, h) = start_admin_sequence_server(vec![
            ("200 OK", kms_body),
            ("200 OK", kms_body),
            ("200 OK", V5_CAPS),
            ("200 OK", key_body),
        ]);
        let client = admin_client_for_endpoint(&ep);
        assert_eq!(client.v5_kms_default_key().await.unwrap(), raw_id);
        let key = client.v5_kms_key(None, false).await.unwrap();
        assert_eq!(key["name"], format!("kmsKeys/{encoded_id}"));
        assert_eq!(rx.recv().unwrap().target, "/rustfs/admin/v5/kms");
        assert_eq!(rx.recv().unwrap().target, "/rustfs/admin/v5/kms");
        assert_eq!(
            rx.recv().unwrap().target,
            "/rustfs/admin/v5/apiCapabilities"
        );
        assert_eq!(
            rx.recv().unwrap().target,
            format!("/rustfs/admin/v5/kmsKeys/{encoded_id}")
        );
        h.join().unwrap();
    }
}

#[tokio::test]
async fn kms_default_key_rejects_empty_control_oversized_and_malformed_resource_ids() {
    let oversized = "k".repeat(2049);
    for invalid in [
        "",
        "   ",
        ".",
        "..",
        "bad\nkey",
        oversized.as_str(),
        "kmsKeys/",
        "kmsKeys/a/b",
        "kmsKeys/..",
    ] {
        let payload =
            json!({"name":"kms","state":"RUNNING","provider":"local","etag":"\"two\"","defaultKey":invalid})
                .to_string();
        let (ep, _rx, h) = start_admin_owned_test_server("200 OK", "application/json", payload);
        let error = admin_client_for_endpoint(&ep)
            .v5_kms_default_key()
            .await
            .expect_err("invalid defaultKey must fail");
        assert!(
            matches!(error, Error::General(_)),
            "expected General error for {invalid:?}, got {error:?}"
        );
        h.join().unwrap();
    }
}

#[tokio::test]
async fn kms_published_default_key_preserves_literal_resource_prefix() {
    for (raw, encoded) in [
        ("kmsKeys/key-123", "kmsKeys%2Fkey-123"),
        ("kmsKeys/archive%2Fkey", "kmsKeys%2Farchive%252Fkey"),
        ("kmsKeys/a/b", "kmsKeys%2Fa%2Fb"),
    ] {
        let response = json!({
            "name":"kms","state":"RUNNING","provider":"local","etag":"\"one\"",
            "configuration":{"provider":"local"},"configEtag":"\"two\"","defaultKey":raw
        });
        let key_name = format!("kmsKeys/{encoded}");
        let key = json!({"name":key_name,"state":"ENABLED","etag":"\"three\""});
        let (endpoint, requests, server) = start_admin_sequence_server(vec![
            ("200 OK", &response.to_string()),
            ("200 OK", V5_CAPS),
            ("200 OK", &key.to_string()),
        ]);
        let result = admin_client_for_endpoint(&endpoint)
            .v5_kms_key(None, false)
            .await;
        assert_eq!(requests.recv().unwrap().target, "/rustfs/admin/v5/kms");
        assert_eq!(
            requests.recv().unwrap().target,
            "/rustfs/admin/v5/apiCapabilities"
        );
        assert_eq!(
            requests
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
                .target,
            format!("/rustfs/admin/v5/{key_name}")
        );
        assert_eq!(result.unwrap()["name"], key_name);
        server.join().unwrap();
    }
}

#[tokio::test]
async fn kms_default_key_does_not_infer_an_id_from_a_service_only_response() {
    let overview =
        r#"{"name":"kms","state":"RUNNING","provider":"local","etag":"\"one\"","healthy":true}"#;
    let (endpoint, requests, server) = start_admin_sequence_server(vec![("200 OK", overview)]);
    let result = admin_client_for_endpoint(&endpoint)
        .v5_kms_key(None, false)
        .await;
    assert!(matches!(result, Err(Error::General(_))));
    server.join().unwrap();
    let requests = requests.try_iter().collect::<Vec<_>>();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target, "/rustfs/admin/v5/kms");
}
