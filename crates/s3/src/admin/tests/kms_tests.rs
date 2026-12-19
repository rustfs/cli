use super::*;
use rc_core::admin::{
    KmsBackupCreateRequest, KmsBackupResponsibility, KmsDeleteKeyRequest, KmsReferenceCompleteness,
    KmsRekeyJobState, KmsRekeyStartRequest, KmsRestoreAbortRequest, KmsRestoreConflictPolicy,
    KmsRestoreDryRunRequest, KmsRestoreRequest, KmsSanitizedBackendReference, KmsTagKeyRequest,
    KmsUntagKeyRequest, KmsUpdateKeyDescriptionRequest,
};
use serde_json::Value;
use std::collections::BTreeMap;

#[tokio::test]
async fn kms_status_fetches_capabilities_for_aws_and_degrades_on_older_servers() {
    let service_status = r#"{
      "status":"Running",
      "backend_type":"AWS",
      "healthy":true,
      "config_summary":{
        "backend_type":"AWS",
        "default_key_id":"arn:aws:kms:us-east-1:123456789012:key/abc",
        "timeout_seconds":30,
        "retry_attempts":3,
        "enable_cache":true,
        "backend_summary":{"backend_type":"aws","region":"us-east-1","endpoint_url":"https://user:MUST_NOT_APPEAR@kms.local?token=MUST_NOT_APPEAR"}
      }
    }"#;
    let runtime_status = r#"{
      "backend_type":"aws",
      "backend_status":"healthy",
      "cache_enabled":true,
      "default_key_id":"arn:aws:kms:us-east-1:123456789012:key/abc",
      "capabilities":{
        "encrypt":true,
        "decrypt":true,
        "generate_data_key":true,
        "rotate":false,
        "enable_disable":true,
        "schedule_deletion":true,
        "versioning":false,
        "physical_delete":false,
        "update_key_metadata":true,
        "rewrap":false,
        "production_supported":true
      }
    }"#;
    let (endpoint, receiver, handle) =
        start_admin_sequence_server(vec![("200 OK", service_status), ("200 OK", runtime_status)]);
    let client = admin_client_for_endpoint(&endpoint);

    let status = client.kms_status().await.expect("AWS KMS status");
    assert_eq!(status.backend, Some(KmsBackendKind::Aws));
    assert_eq!(
        status
            .config
            .as_ref()
            .and_then(|cfg| cfg.endpoint.as_deref()),
        Some("https://kms.local/")
    );
    let capabilities = status.capabilities.as_ref().expect("capabilities present");
    assert!(capabilities.enable_disable);
    assert!(!capabilities.rewrap);
    assert!(capabilities.production_supported);
    assert!(!format!("{status:?}").contains("MUST_NOT_APPEAR"));

    let first = receiver.recv().expect("first request");
    let second = receiver.recv().expect("second request");
    assert_eq!(first.target, "/rustfs/admin/v3/kms/service-status");
    assert_eq!(second.target, "/rustfs/admin/v3/kms/status");
    handle.join().expect("server thread");

    // Older server returning 404 for GET /kms/status degrades cleanly to capabilities = None.
    let (endpoint, _receiver, handle) = start_admin_sequence_server(vec![
        ("200 OK", service_status),
        ("404 Not Found", r#"{"code":"NotFound"}"#),
    ]);
    let legacy_status = admin_client_for_endpoint(&endpoint)
        .kms_status()
        .await
        .expect("older server status should still succeed");
    assert_eq!(legacy_status.backend, Some(KmsBackendKind::Aws));
    assert!(legacy_status.capabilities.is_none());
    handle.join().expect("server thread");
}

#[tokio::test]
async fn kms_list_describe_and_delete_surface_unreadable_keys_impact_and_confirm_key_id() {
    let list_body = r#"{
      "success":true,
      "message":"listed",
      "keys":[],
      "truncated":false,
      "next_marker":null,
      "unreadable_key_ids":["damaged-key-1","damaged-key-2"]
    }"#;
    let describe_impact_body = r#"{
      "success":true,
      "message":"described",
      "key_metadata":{"key_id":"arn:aws:kms:us-east-1:111:key/1","key_state":"PendingDeletion","key_usage":"EncryptDecrypt","tags":{}},
      "impact":{
        "key_id":"arn:aws:kms:us-east-1:111:key/1",
        "completeness":"exact",
        "coverage":{"scanned":["bucket-default-encryption","service-default-key"],"not_scanned":["object-envelopes","in-progress-multipart-uploads"]},
        "references":[{"kind":"bucket-default-encryption","id":"archive-bucket","detail":"bucket default SSE-KMS"}]
      }
    }"#;
    let immediate_delete_body = r#"{
      "success":true,
      "message":"deleted",
      "key_id":"key-destroy",
      "deletion_date":null
    }"#;
    let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
        ("200 OK", list_body),
        ("200 OK", describe_impact_body),
        ("200 OK", immediate_delete_body),
    ]);
    let client = admin_client_for_endpoint(&endpoint);

    let page = client.kms_list_keys(50, None).await.expect("list keys");
    assert_eq!(
        page.unreadable_key_ids,
        vec!["damaged-key-1".to_string(), "damaged-key-2".to_string()]
    );

    let described = client
        .kms_describe_key_with_impact("arn:aws:kms:us-east-1:111:key/1", true)
        .await
        .expect("describe with impact");
    let impact = described.impact.expect("impact report");
    assert_eq!(impact.completeness, KmsReferenceCompleteness::Exact);
    assert_eq!(impact.references.len(), 1);

    let deleted = client
        .kms_delete_key(&KmsDeleteKeyRequest {
            key_id: "key-destroy".to_string(),
            pending_window_in_days: None,
            force_immediate: true,
            confirm_key_id: Some("key-destroy".to_string()),
        })
        .await
        .expect("immediate delete");
    assert!(deleted.immediate);

    let _list_req = receiver.recv().expect("list req");
    let describe_req = receiver.recv().expect("describe req");
    assert_eq!(
        describe_req.target,
        "/rustfs/admin/v3/kms/keys/arn%3Aaws%3Akms%3Aus-east-1%3A111%3Akey%2F1?impact=true"
    );
    let delete_req = receiver.recv().expect("delete req");
    let delete_json: Value = serde_json::from_slice(&delete_req.body).expect("delete json");
    assert_eq!(delete_json["force_immediate"], true);
    assert_eq!(delete_json["confirm_key_id"], "key-destroy");
    handle.join().expect("server thread");
}

#[tokio::test]
async fn kms_key_lifecycle_metadata_reload_and_clear_cache_use_contract_routes() {
    let key_reply = r#"{"success":true,"message":"updated","key_id":"key-1","key_metadata":{"key_id":"key-1","key_state":"Enabled","key_usage":"EncryptDecrypt","version":2,"tags":{"env":"prod"}}}"#;
    let reload_reply = r#"{"success":true,"message":"reloaded","status":"Running"}"#;
    let clear_reply = r#"{"status":"success","message":"cache cleared successfully"}"#;
    let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
        ("200 OK", key_reply),
        ("200 OK", key_reply),
        ("200 OK", key_reply),
        ("200 OK", key_reply),
        ("200 OK", key_reply),
        ("200 OK", key_reply),
        ("200 OK", reload_reply),
        ("200 OK", clear_reply),
    ]);
    let client = admin_client_for_endpoint(&endpoint);

    assert_eq!(
        client.kms_rotate_key("key-1").await.expect("rotate").key_id,
        "key-1"
    );
    assert_eq!(
        client.kms_enable_key("key-1").await.expect("enable").key_id,
        "key-1"
    );
    assert_eq!(
        client
            .kms_disable_key("key-1")
            .await
            .expect("disable")
            .key_id,
        "key-1"
    );
    client
        .kms_update_key_description(&KmsUpdateKeyDescriptionRequest {
            key_id: "key-1".to_string(),
            description: "Archive".to_string(),
        })
        .await
        .expect("update description");
    client
        .kms_tag_key(&KmsTagKeyRequest {
            key_id: "key-1".to_string(),
            tags: BTreeMap::from([("env".to_string(), "prod".to_string())]),
        })
        .await
        .expect("tag key");
    client
        .kms_untag_key(&KmsUntagKeyRequest {
            key_id: "key-1".to_string(),
            tag_keys: vec!["env".to_string()],
        })
        .await
        .expect("untag key");
    assert_eq!(
        client.kms_reload().await.expect("reload"),
        KmsServiceState::Running
    );
    assert_eq!(
        client.kms_clear_cache().await.expect("clear cache").status,
        "success"
    );

    let targets = (0..8)
        .map(|_| receiver.recv().expect("captured request").target)
        .collect::<Vec<_>>();
    assert_eq!(
        targets,
        vec![
            "/rustfs/admin/v3/kms/keys/rotate",
            "/rustfs/admin/v3/kms/keys/enable",
            "/rustfs/admin/v3/kms/keys/disable",
            "/rustfs/admin/v3/kms/keys/update-description",
            "/rustfs/admin/v3/kms/keys/tag",
            "/rustfs/admin/v3/kms/keys/untag",
            "/rustfs/admin/v3/kms/reload",
            "/rustfs/admin/v3/kms/clear-cache",
        ]
    );
    handle.join().expect("server thread");

    // 501 Not Implemented from unsupported backend maps to UnsupportedFeature without leaking server details.
    let (endpoint, _receiver, handle) = start_admin_test_server(
        "501 Not Implemented",
        r#"{"success":false,"message":"Static backend: MUST_NOT_APPEAR","key_id":"key-1"}"#,
    );
    let err = admin_client_for_endpoint(&endpoint)
        .kms_rotate_key("key-1")
        .await
        .expect_err("501 should map to UnsupportedFeature");
    assert!(matches!(err, Error::UnsupportedFeature(_)));
    assert!(!err.to_string().contains("MUST_NOT_APPEAR"));
    handle.join().expect("server thread");
}

#[tokio::test]
async fn kms_backup_restore_and_rekey_routes_redact_secrets_and_classify_errors() {
    let backup_status_reply = r#"{
      "service_status":"Error(\"vault token MUST_NOT_APPEAR failed\")",
      "backend":"local",
      "responsibility":"full-material",
      "export_supported":true,
      "deployment_identity":"dep-1",
      "backup_root":"/backups",
      "backup_kek_configured":true,
      "backup_kek_id":"kek-1",
      "backup_kek_version":1,
      "target_key_dir":"/var/lib/kms"
    }"#;
    let backup_create_reply = r#"{
      "backup_id":"bundle-1",
      "snapshot_generation":100,
      "deployment_identity":"dep-1",
      "artifact_count":3,
      "manifest_digest":"sha256:abc",
      "backup_kek_id":"kek-1",
      "backup_kek_version":1,
      "sanitized_config_included":true,
      "kek_material":"MUST_NOT_APPEAR"
    }"#;
    let dry_run_reply = r#"{
      "report":{
        "backup_id":"bundle-1",
        "target_deployment_identity":"dep-1",
        "blockers":[],
        "conflicts":[],
        "external_mismatches":[]
      },
      "config_comparison":{
        "identical":true,
        "bundle":{
          "format_version":1,
          "backend":"vault-kv2",
          "default_key_id":"key-1",
          "allow_insecure_dev_defaults":false,
          "timeout_secs":30,
          "retry_attempts":3,
          "enable_cache":true,
          "backend_reference":{
            "kind":"vault-kv2",
            "address":"https://user:MUST_NOT_APPEAR@vault.example/v1?token=MUST_NOT_APPEAR",
            "namespace":null,
            "kv_mount":"secret",
            "key_path_prefix":"rustfs/kms",
            "auth_method":"token",
            "tls_configured":true
          }
        },
        "current":{
          "format_version":1,
          "backend":"vault-kv2",
          "default_key_id":"key-1",
          "allow_insecure_dev_defaults":false,
          "timeout_secs":30,
          "retry_attempts":3,
          "enable_cache":true,
          "backend_reference":{
            "kind":"vault-kv2",
            "address":"https://vault.example/v1",
            "namespace":null,
            "kv_mount":"secret",
            "key_path_prefix":"rustfs/kms",
            "auth_method":"token",
            "tls_configured":true
          }
        }
      }
    }"#;
    let restore_reply = r#"{
      "backup_id":"bundle-1",
      "snapshot_generation":100,
      "restored_key_ids":["key-1"],
      "salt_restored":true,
      "resumed":false
    }"#;
    let abort_reply = r#"{"target_key_dir":"/var/lib/kms","aborted":true}"#;
    let rekey_reply = r#"{
      "job_id":"job-1",
      "state":"running",
      "buckets":["bucket-a"],
      "current_bucket":"bucket-a",
      "scanned":5,
      "rewrapped":2,
      "already_current":2,
      "not_applicable":1,
      "failed":0
    }"#;

    let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
        ("200 OK", backup_status_reply),
        ("200 OK", backup_create_reply),
        ("200 OK", dry_run_reply),
        ("200 OK", restore_reply),
        ("200 OK", abort_reply),
        ("200 OK", rekey_reply),
        ("200 OK", rekey_reply),
        ("200 OK", rekey_reply),
    ]);
    let client = admin_client_for_endpoint(&endpoint);

    let bstatus = client.kms_backup_status().await.expect("backup status");
    assert_eq!(bstatus.service_state, KmsServiceState::Error);
    assert_eq!(
        bstatus.responsibility,
        Some(KmsBackupResponsibility::FullMaterial)
    );
    assert!(!format!("{bstatus:?}").contains("MUST_NOT_APPEAR"));

    let bcreated = client
        .kms_backup_create(&KmsBackupCreateRequest {
            backup_id: Some("bundle-1".to_string()),
        })
        .await
        .expect("backup create");
    assert_eq!(bcreated.backup_id, "bundle-1");
    assert!(!format!("{bcreated:?}").contains("MUST_NOT_APPEAR"));

    let dry_run = client
        .kms_restore_dry_run(&KmsRestoreDryRunRequest {
            bundle: "bundle-1".to_string(),
            observed_generation: Some(99),
        })
        .await
        .expect("restore dry-run");
    assert!(!format!("{dry_run:?}").contains("MUST_NOT_APPEAR"));
    match &dry_run
        .config_comparison
        .as_ref()
        .expect("comparison")
        .bundle
        .backend_reference
    {
        KmsSanitizedBackendReference::VaultKv2 { address, .. } => {
            assert_eq!(address.as_deref(), Some("https://vault.example/v1"));
        }
        other => panic!("unexpected backend reference: {other:?}"),
    }

    let restored = client
        .kms_restore(&KmsRestoreRequest {
            bundle: "bundle-1".to_string(),
            observed_generation: None,
            confirm_backup_id: "bundle-1".to_string(),
            confirm_conflict_policy: KmsRestoreConflictPolicy::RestoreIntoEmptyTarget,
        })
        .await
        .expect("restore execute");
    assert_eq!(restored.restored_key_ids, vec!["key-1".to_string()]);

    let aborted = client
        .kms_restore_abort(&KmsRestoreAbortRequest {
            confirm_target_key_dir: "/var/lib/kms".to_string(),
        })
        .await
        .expect("restore abort");
    assert!(aborted.aborted);

    let rstart = client
        .kms_rekey_start(&KmsRekeyStartRequest {
            buckets: vec!["bucket-a".to_string()],
            prefix: Some("logs/".to_string()),
        })
        .await
        .expect("rekey start");
    assert_eq!(rstart.state, KmsRekeyJobState::Running);
    let _ = client.kms_rekey_status().await.expect("rekey status");
    let _ = client.kms_rekey_cancel().await.expect("rekey cancel");

    let captured = (0..8)
        .map(|_| receiver.recv().expect("captured"))
        .collect::<Vec<_>>();
    assert_eq!(captured[0].target, "/rustfs/admin/v3/kms/backup");
    assert_eq!(captured[1].target, "/rustfs/admin/v3/kms/backup");
    assert_eq!(captured[2].target, "/rustfs/admin/v3/kms/restore/dry-run");
    assert_eq!(captured[3].target, "/rustfs/admin/v3/kms/restore");
    let restore_body: Value = serde_json::from_slice(&captured[3].body).expect("restore body");
    assert_eq!(restore_body["confirm_backup_id"], "bundle-1");
    assert_eq!(
        restore_body["confirm_conflict_policy"],
        "restore-into-empty-target"
    );
    assert_eq!(captured[4].target, "/rustfs/admin/v3/kms/restore/abort");
    assert_eq!(captured[5].target, "/rustfs/admin/v3/kms/keys/rekey");
    assert_eq!(captured[6].target, "/rustfs/admin/v3/kms/keys/rekey/status");
    assert_eq!(captured[7].target, "/rustfs/admin/v3/kms/keys/rekey/cancel");
    handle.join().expect("server thread");

    // 412 Precondition Failed maps to Conflict, and rekey 404 distinguishes no-sweep vs missing route.
    let (endpoint, _receiver, handle) = start_admin_sequence_server(vec![
        (
            "412 Precondition Failed",
            r#"{"success":false,"message":"RUSTFS_KMS_BACKUP_DIR is not set"}"#,
        ),
        ("404 Not Found", r#"{"error":"no rekey sweep has run"}"#),
        ("404 Not Found", r#"{"code":"NotFound"}"#),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    assert!(matches!(
        client
            .kms_backup_create(&KmsBackupCreateRequest::default())
            .await
            .expect_err("412 should be conflict"),
        Error::Conflict(_)
    ));
    assert!(matches!(
        client
            .kms_rekey_status()
            .await
            .expect_err("no sweep should be not found"),
        Error::NotFound(_)
    ));
    assert!(matches!(
        client
            .kms_rekey_status()
            .await
            .expect_err("missing route should be unsupported"),
        Error::UnsupportedFeature(_)
    ));
    handle.join().expect("server thread");
}
