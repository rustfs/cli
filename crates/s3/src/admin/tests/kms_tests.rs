use super::*;
use rc_core::admin::{
    KmsBackupCreateRequest, KmsDeleteKeyRequest, KmsRekeyStartRequest, KmsRestoreAbortRequest,
    KmsRestoreConflictPolicy, KmsRestoreRequest, KmsTagKeyRequest,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SERVICE: &str = r#"{"name":"kms","provider":"aws","state":"RUNNING","etag":"\"v1\"","token":"MUST_NOT_APPEAR"}"#;
const KEY: &str =
    r#"{"name":"kmsKeys/key-1","state":"ENABLED","etag":"\"v1\"","plaintext":"MUST_NOT_APPEAR"}"#;
const OP: &str =
    r#"{"name":"operations/rotate-kms-key-11111111-1111-4111-8111-111111111111","done":false}"#;
const PREVIEW: &str = r#"{"valid":true,"planId":"plan","changes":[{"field":"confirmBackupId","message":"bundle-1"},{"field":"confirmConflictPolicy","message":"RESTORE_INTO_EMPTY_TARGET"},{"field":"observedGeneration","message":"99"}]}"#;
const UPLOAD: &str = "kms-restore-11111111-1111-4111-8111-111111111111";

fn management(endpoint: &str) -> AdminClient {
    AdminClient::with_management_endpoint(
        &Alias::new("test", "http://127.0.0.1:1", "access", "secret"),
        Some(endpoint),
    )
    .unwrap()
}
fn signed(rx: &mpsc::Receiver<CapturedAdminRequest>, method: &str, path: &str) -> Value {
    let req = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    assert_eq!(req.method, method);
    let target = format!("/rustfs/admin/v5/{path}");
    if path.ends_with("requestId=") {
        let id = req.target.strip_prefix(&target).unwrap();
        assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 4);
    } else {
        assert_eq!(req.target, target);
    }
    assert!(
        req.headers
            .to_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
    if method == "GET" {
        assert!(req.body.is_empty());
        return Value::Null;
    }
    let mut body: Value = serde_json::from_slice(&req.body).unwrap();
    if method == "POST"
        && !path.ends_with(":destroy")
        && !path.ends_with(":validate")
        && !path.ends_with("requestId=")
    {
        let id = body.as_object_mut().unwrap().remove("requestId").unwrap();
        assert_eq!(
            uuid::Uuid::parse_str(id.as_str().unwrap())
                .unwrap()
                .get_version_num(),
            4
        );
    }
    body
}

#[tokio::test]
async fn kms_status_fetches_capabilities_for_aws_and_reports_missing_runtime_status() {
    let status = r#"{"name":"kms/status","provider":"aws","state":"RUNNING","backendStatus":"healthy","cacheEnabled":true,"checks":[],"clusterConfig":{"consistent":true},"capabilities":{"enableDisable":true,"rewrap":false,"productionSupported":true,"secret":"MUST_NOT_APPEAR"}}"#;
    let (endpoint, rx, handle) = start_admin_sequence_server(vec![
        ("200 OK", SERVICE),
        ("200 OK", status),
        ("200 OK", SERVICE),
        ("404 Not Found", "{}"),
    ]);
    let client = management(&endpoint);
    let value = client.v5_kms_control("status").await.unwrap();
    assert_eq!(value["provider"], "aws");
    assert_eq!(
        value["capabilities"],
        json!({"enableDisable":true,"rewrap":false,"productionSupported":true})
    );
    assert!(!value.to_string().contains("MUST_NOT_APPEAR"));
    assert!(matches!(
        client.v5_kms_control("status").await,
        Err(Error::NotFound(_))
    ));
    for _ in 0..2 {
        signed(&rx, "GET", "kms");
        signed(&rx, "GET", "kms/status");
    }
    handle.join().unwrap();
}

#[tokio::test]
async fn kms_list_describe_and_delete_surface_unreadable_keys_impact_and_confirm_key_id() {
    let (endpoint, rx, handle) = start_admin_sequence_server(vec![
        (
            "200 OK",
            r#"{"kmsKeys":[],"unreadableKeyIds":["damaged-key-1","damaged-key-2"],"nextPageToken":"next"}"#,
        ),
        ("200 OK", V5_CAPS),
        (
            "200 OK",
            r#"{"name":"kmsKeys/arn%3Aaws%3Akms%3Aus-east-1%3A111%3Akey%2F1","state":"ENABLED","impact":{"completeness":"exact","references":[{"kind":"bucket"}]}}"#,
        ),
        ("200 OK", KEY),
        ("200 OK", "{}"),
    ]);
    let client = management(&endpoint);
    let page = client.v5_kms_keys(50, Some("current/t")).await.unwrap();
    assert_eq!(
        page["unreadableKeyIds"],
        json!(["damaged-key-1", "damaged-key-2"])
    );
    assert_eq!(page["nextPageToken"], "next");
    let key = client
        .v5_kms_key(Some("arn:aws:kms:us-east-1:111:key/1"), true)
        .await
        .unwrap();
    assert_eq!(key["impact"]["completeness"], "exact");
    assert_eq!(key["impact"]["references"].as_array().unwrap().len(), 1);
    let result = client
        .v5_kms_delete(&KmsDeleteKeyRequest {
            key_id: "key-1".into(),
            pending_window_in_days: None,
            force_immediate: true,
            confirm_key_id: Some("key-1".into()),
        })
        .await
        .unwrap();
    assert_eq!(result, json!({}));
    signed(&rx, "GET", "kmsKeys?pageSize=50&pageToken=current%2Ft");
    signed(&rx, "GET", "apiCapabilities");
    signed(
        &rx,
        "GET",
        "kmsKeys/arn%3Aaws%3Akms%3Aus-east-1%3A111%3Akey%2F1?includeImpact=true",
    );
    signed(&rx, "GET", "kmsKeys/key-1");
    assert_eq!(
        signed(&rx, "POST", "kmsKeys/key-1:destroy"),
        json!({"confirmKeyId":"key-1","etag":"\"v1\""})
    );
    handle.join().unwrap();
}

#[tokio::test]
async fn kms_key_lifecycle_metadata_reload_and_clear_cache_use_contract_routes() {
    let cases = [
        ("key_enable", "enable", json!({})),
        ("key_disable", "disable", json!({})),
        ("key_rotate", "rotate", json!({})),
        (
            "description",
            "description",
            json!({"description":"Archive"}),
        ),
        (
            "addTags",
            "addTags",
            json!({"tags":[{"key":"env","value":"prod"}]}),
        ),
        ("removeTags", "removeTags", json!({"tagKeys":["env"]})),
    ];
    for (action, suffix, mut input) in cases {
        let reply = if action == "key_rotate" { OP } else { KEY };
        let (endpoint, rx, handle) =
            start_admin_sequence_server(vec![("200 OK", KEY), ("200 OK", reply)]);
        let client = management(&endpoint);
        let result = if action == "addTags" {
            client
                .v5_kms_tag(&KmsTagKeyRequest {
                    key_id: "key-1".into(),
                    tags: BTreeMap::from([("env".into(), "prod".into())]),
                })
                .await
        } else {
            client
                .v5_kms_key_action("key-1", action, input.clone())
                .await
        }
        .unwrap();
        assert!(!result.to_string().contains("MUST_NOT_APPEAR"));
        assert_eq!(
            result["name"],
            serde_json::from_str::<Value>(reply).unwrap()["name"]
        );
        signed(&rx, "GET", "kmsKeys/key-1");
        input["etag"] = json!("\"v1\"");
        if action == "description" {
            input["name"] = json!("kmsKeys/key-1");
            assert_eq!(
                signed(
                    &rx,
                    "PATCH",
                    "kmsKeys/key-1?updateMask=description&requestId="
                ),
                input
            );
        } else {
            assert_eq!(
                signed(&rx, "POST", &format!("kmsKeys/key-1:{suffix}")),
                input
            );
        }
        handle.join().unwrap();
    }
    let (endpoint, rx, handle) = start_admin_sequence_server(vec![
        ("200 OK", SERVICE),
        (
            "200 OK",
            r#"{"name":"operations/reload-kms-11111111-1111-4111-8111-111111111111","done":false}"#,
        ),
        ("200 OK", r#"{"accepted":true}"#),
        ("501 Not Implemented", "{}"),
    ]);
    let client = management(&endpoint);
    assert_eq!(
        client.v5_kms_control("reload").await.unwrap()["done"],
        false
    );
    assert_eq!(
        client.v5_kms_control("clearCache").await.unwrap()["accepted"],
        true
    );
    assert!(matches!(
        client.v5_kms_control("clearCache").await,
        Err(Error::UnsupportedFeature(_))
    ));
    signed(&rx, "GET", "kms");
    assert_eq!(signed(&rx, "POST", "kms:reload"), json!({"etag":"\"v1\""}));
    for _ in 0..2 {
        assert_eq!(signed(&rx, "POST", "kms:clearCache"), json!({}));
    }
    handle.join().unwrap();
}
#[tokio::test]
async fn kms_backup_restore_and_rekey_routes_redact_secrets_and_classify_errors() {
    let (endpoint, rx, handle) = start_admin_sequence_server(vec![
        ("200 OK", r#"{"name":"kms/backupStatus","state":"READY"}"#),
        (
            "200 OK",
            r#"{"name":"operations/create-kms-backup-11111111-1111-4111-8111-111111111111","done":false}"#,
        ),
        ("200 OK", PREVIEW),
        ("200 OK", PREVIEW),
        (
            "200 OK",
            r#"{"name":"operations/create-kms-restore-11111111-1111-4111-8111-111111111111","done":false}"#,
        ),
        (
            "200 OK",
            r#"{"name":"operations/create-kms-restore-11111111-1111-4111-8111-111111111111","done":true,"metadata":{"state":"PARTIAL","target":"kmsRestores/11111111-1111-4111-8111-111111111111"},"response":{"name":"kmsRestores/11111111-1111-4111-8111-111111111111","progress":{"state":"INCOMPLETE"},"etag":"\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\""}}"#,
        ),
        (
            "200 OK",
            r#"{"name":"kmsRestores/11111111-1111-4111-8111-111111111111","progress":{"state":"CANCELED"},"etag":"\"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\""}"#,
        ),
        (
            "200 OK",
            r#"{"name":"operations/rekey-kms-11111111-1111-4111-8111-111111111111","done":false}"#,
        ),
        ("200 OK", r#"{"name":"kms/rekeyStatus","state":"RUNNING"}"#),
        (
            "200 OK",
            r#"{"operation":"operations/rekey-kms-11111111-1111-4111-8111-111111111111"}"#,
        ),
        ("200 OK", r#"{"accepted":true}"#),
        ("409 Conflict", "MUST_NOT_APPEAR"),
        ("404 Not Found", "MUST_NOT_APPEAR"),
        ("501 Not Implemented", "MUST_NOT_APPEAR"),
    ]);
    let client = management(&endpoint);
    assert_eq!(
        client.v5_kms_control("backupStatus").await.unwrap()["state"],
        "READY"
    );
    assert_eq!(
        client
            .v5_kms_backup(&KmsBackupCreateRequest {
                backup_id: Some("bundle-1".into())
            })
            .await
            .unwrap()["done"],
        false
    );
    assert_eq!(
        client.v5_kms_restore(UPLOAD, Some(99), None).await.unwrap()["planId"],
        "plan"
    );
    let apply = KmsRestoreRequest {
        bundle: UPLOAD.into(),
        observed_generation: None,
        confirm_backup_id: "bundle-1".into(),
        confirm_conflict_policy: KmsRestoreConflictPolicy::RestoreIntoEmptyTarget,
    };
    // A pending response from a different restore cannot confirm this write.
    let lost = client
        .v5_kms_restore(UPLOAD, None, Some(&apply))
        .await
        .unwrap_err();
    assert!(matches!(lost, Error::Network(ref message)
        if message.contains("operations/create-kms-restore-") && !message.contains(UPLOAD)));
    let abort = KmsRestoreAbortRequest {
        confirm_target_key_dir: "/var/lib/kms".into(),
    };
    assert_eq!(
        client
            .v5_kms_abort(
                "create-kms-restore-11111111-1111-4111-8111-111111111111",
                &abort
            )
            .await
            .unwrap()["progress"]["state"],
        "CANCELED"
    );
    let rekey = KmsRekeyStartRequest {
        buckets: vec!["bucket-a".into()],
        prefix: Some("logs/".into()),
    };
    assert_eq!(client.v5_kms_rekey(&rekey).await.unwrap()["done"], false);
    assert_eq!(
        client.v5_kms_control("rekeyStatus").await.unwrap()["state"],
        "RUNNING"
    );
    assert_eq!(
        client.v5_kms_control("rekeyCancel").await.unwrap()["accepted"],
        true
    );
    for code in [6, 5, 7] {
        let err = client.v5_kms_control("backupStatus").await.unwrap_err();
        assert_eq!(err.exit_code(), code);
        assert!(!format!("{err:?} {err}").contains("MUST_NOT_APPEAR"));
    }
    signed(&rx, "GET", "kms/backupStatus");
    assert_eq!(
        signed(&rx, "POST", "kmsBackups?requestId="),
        json!({"backupId":"bundle-1"})
    );
    assert_eq!(
        signed(&rx, "POST", "kmsRestores:validate"),
        json!({"upload":format!("uploads/{UPLOAD}"),"observedGeneration":"99"})
    );
    assert_eq!(
        signed(&rx, "POST", "kmsRestores:validate"),
        json!({"upload":format!("uploads/{UPLOAD}")})
    );
    assert_eq!(
        signed(&rx, "POST", "kmsRestores?requestId="),
        json!({"upload":format!("uploads/{UPLOAD}"),"planId":"plan","observedGeneration":"99","confirmBackupId":"bundle-1","confirmConflictPolicy":"RESTORE_INTO_EMPTY_TARGET"})
    );
    signed(
        &rx,
        "GET",
        "operations/create-kms-restore-11111111-1111-4111-8111-111111111111",
    );
    assert_eq!(
        signed(
            &rx,
            "POST",
            "kmsRestores/11111111-1111-4111-8111-111111111111:abort"
        ),
        json!({"etag":"\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"","confirmTargetKeyDir":"/var/lib/kms"})
    );
    assert_eq!(
        signed(&rx, "POST", "kms:rekey"),
        json!({"buckets":["bucket-a"],"allBuckets":false,"prefix":"logs/"})
    );
    signed(&rx, "GET", "kms/rekeyStatus?view=FULL");
    signed(&rx, "GET", "kms/rekeyStatus");
    assert_eq!(
        signed(
            &rx,
            "POST",
            "operations/rekey-kms-11111111-1111-4111-8111-111111111111:cancel"
        ),
        json!({})
    );
    for _ in 0..3 {
        signed(&rx, "GET", "kms/backupStatus");
    }
    handle.join().unwrap();
}

#[tokio::test]
async fn kms_backup_sends_request_id_in_query_and_omits_unset_backup_id() {
    let (endpoint, rx, handle) = start_admin_sequence_server(vec![(
        "200 OK",
        r#"{"name":"operations/create-kms-backup-11111111-1111-4111-8111-111111111111","done":false}"#,
    )]);
    let client = management(&endpoint);
    let result = client
        .v5_kms_backup(&KmsBackupCreateRequest { backup_id: None })
        .await
        .unwrap();
    assert_eq!(result["done"], false);
    assert_eq!(signed(&rx, "POST", "kmsBackups?requestId="), json!({}));
    handle.join().unwrap();
}
