use super::*;
use async_trait::async_trait;
use rc_core::RemotePath;
use rc_core::admin::{
    KmsBackendCapabilities, KmsBackendKind, KmsBackupResponsibility, KmsCacheSummary,
    KmsConfigSummary, KmsKeyPage, KmsKeyReference, KmsKeyReferenceKind, KmsKeyState, KmsKeyUsage,
    KmsReferenceCompleteness, KmsReferenceCoverage, KmsReferenceScope, KmsRekeyJobState,
    KmsRestoreDryRunReport,
};
use std::sync::Mutex;

struct FakeDiagnosticStore {
    permission_denied: bool,
    uploaded: Mutex<Vec<u8>>,
    cleanup_attempts: Mutex<u32>,
}

#[async_trait]
impl KmsDiagnosticStore for FakeDiagnosticStore {
    async fn put_kms_diagnostic_object(
        &self,
        _path: &RemotePath,
        content: Zeroizing<Vec<u8>>,
        _key_id: &str,
    ) -> Result<()> {
        if self.permission_denied {
            return Err(Error::Auth("SECRET_DETAIL".to_string()));
        }
        *self.uploaded.lock().expect("uploaded content lock") = content.to_vec();
        Ok(())
    }

    async fn get_kms_diagnostic_object(
        &self,
        _path: &RemotePath,
        _max_bytes: usize,
    ) -> Result<Zeroizing<Vec<u8>>> {
        Ok(Zeroizing::new(
            self.uploaded.lock().expect("uploaded content lock").clone(),
        ))
    }

    async fn delete_kms_diagnostic_object(&self, _path: &RemotePath) -> Result<()> {
        *self.cleanup_attempts.lock().expect("cleanup counter lock") += 1;
        Ok(())
    }
}

fn fake_store(permission_denied: bool) -> FakeDiagnosticStore {
    FakeDiagnosticStore {
        permission_denied,
        uploaded: Mutex::new(Vec::new()),
        cleanup_attempts: Mutex::new(0),
    }
}

struct FakeKmsApi {
    error: Option<fn() -> Error>,
}

impl FakeKmsApi {
    fn ok() -> Self {
        Self { error: None }
    }

    fn err(factory: fn() -> Error) -> Self {
        Self {
            error: Some(factory),
        }
    }

    fn check(&self) -> Result<()> {
        match self.error {
            Some(factory) => Err(factory()),
            None => Ok(()),
        }
    }
}

fn sample_key(key_id: &str) -> KmsKey {
    KmsKey {
        key_id: key_id.to_string(),
        state: KmsKeyState::Enabled,
        usage: KmsKeyUsage::EncryptDecrypt,
        description: Some("Archive key".to_string()),
        algorithm: Some("AES_256".to_string()),
        version: Some(2),
        created_at: Some("2026-12-01T00:00:00Z".to_string()),
        deletion_date: None,
        rotated_at: None,
        origin: Some("AWS_KMS".to_string()),
        manager: Some("CUSTOMER".to_string()),
        tags: BTreeMap::from([("env".to_string(), "prod".to_string())]),
    }
}

#[async_trait]
impl KmsApi for FakeKmsApi {
    async fn kms_status(&self) -> Result<KmsStatus> {
        self.check()?;
        Ok(KmsStatus {
            state: KmsServiceState::Running,
            backend: Some(KmsBackendKind::Aws),
            healthy: Some(true),
            error_message: None,
            config: Some(KmsConfigSummary {
                backend: KmsBackendKind::Aws,
                default_key_id: Some("default-key".to_string()),
                timeout_seconds: Some(30),
                retry_attempts: Some(3),
                cache: KmsCacheSummary {
                    enabled: true,
                    max_keys: Some(500),
                    ttl_seconds: Some(300),
                    metrics_enabled: Some(true),
                },
                endpoint: None,
                auth_method: None,
                credentials_configured: None,
                tls_verification_disabled: None,
            }),
            capabilities: Some(KmsBackendCapabilities {
                encrypt: true,
                decrypt: true,
                generate_data_key: true,
                rotate: false,
                enable_disable: true,
                schedule_deletion: true,
                versioning: false,
                physical_delete: false,
                update_key_metadata: true,
                rewrap: false,
                production_supported: true,
            }),
        })
    }

    async fn kms_list_keys(&self, _limit: u32, _marker: Option<&str>) -> Result<KmsKeyPage> {
        self.check()?;
        Ok(KmsKeyPage {
            keys: vec![sample_key("key-1")],
            truncated: false,
            next_marker: None,
            unreadable_key_ids: vec!["corrupt-key".to_string()],
        })
    }

    async fn kms_describe_key_with_impact(
        &self,
        key_id: &str,
        include_impact: bool,
    ) -> Result<KmsDescribeKeyResult> {
        self.check()?;
        let impact = include_impact.then(|| KmsKeyImpact {
            key_id: key_id.to_string(),
            completeness: KmsReferenceCompleteness::Exact,
            coverage: KmsReferenceCoverage {
                scanned: vec![
                    KmsReferenceScope::BucketDefaultEncryption,
                    KmsReferenceScope::ServiceDefaultKey,
                ],
                not_scanned: vec![
                    KmsReferenceScope::ObjectEnvelopes,
                    KmsReferenceScope::InProgressMultipartUploads,
                ],
            },
            references: vec![KmsKeyReference {
                kind: KmsKeyReferenceKind::BucketDefaultEncryption,
                id: "archive".to_string(),
                detail: "bucket default SSE-KMS".to_string(),
            }],
        });
        Ok(KmsDescribeKeyResult {
            key: sample_key(key_id),
            impact,
        })
    }

    async fn kms_create_key(&self, _request: &KmsCreateKeyRequest) -> Result<KmsCreateKeyResult> {
        self.check()?;
        Ok(KmsCreateKeyResult {
            key_id: "key-1".to_string(),
            key: Some(sample_key("key-1")),
        })
    }

    async fn kms_delete_key(&self, request: &KmsDeleteKeyRequest) -> Result<KmsDeleteKeyResult> {
        request.validate()?;
        self.check()?;
        Ok(KmsDeleteKeyResult {
            key_id: request.key_id.clone(),
            deletion_date: (!request.force_immediate).then(|| "2026-12-26T00:00:00Z".to_string()),
            immediate: request.force_immediate,
            impact: None,
        })
    }

    async fn kms_cancel_key_deletion(&self, key_id: &str) -> Result<KmsCancelKeyDeletionResult> {
        self.check()?;
        Ok(KmsCancelKeyDeletionResult {
            key_id: key_id.to_string(),
            key: Some(sample_key(key_id)),
        })
    }

    async fn kms_rotate_key(&self, key_id: &str) -> Result<KmsKeyMutationResult> {
        self.check()?;
        Ok(KmsKeyMutationResult {
            key_id: key_id.to_string(),
            key: Some(sample_key(key_id)),
        })
    }

    async fn kms_enable_key(&self, key_id: &str) -> Result<KmsKeyMutationResult> {
        self.check()?;
        Ok(KmsKeyMutationResult {
            key_id: key_id.to_string(),
            key: Some(sample_key(key_id)),
        })
    }

    async fn kms_disable_key(&self, key_id: &str) -> Result<KmsKeyMutationResult> {
        self.check()?;
        Ok(KmsKeyMutationResult {
            key_id: key_id.to_string(),
            key: Some(sample_key(key_id)),
        })
    }

    async fn kms_update_key_description(
        &self,
        request: &KmsUpdateKeyDescriptionRequest,
    ) -> Result<KmsKeyMutationResult> {
        request.validate()?;
        self.check()?;
        Ok(KmsKeyMutationResult {
            key_id: request.key_id.clone(),
            key: Some(sample_key(&request.key_id)),
        })
    }

    async fn kms_tag_key(&self, request: &KmsTagKeyRequest) -> Result<KmsKeyMutationResult> {
        request.validate()?;
        self.check()?;
        Ok(KmsKeyMutationResult {
            key_id: request.key_id.clone(),
            key: Some(sample_key(&request.key_id)),
        })
    }

    async fn kms_untag_key(&self, request: &KmsUntagKeyRequest) -> Result<KmsKeyMutationResult> {
        request.validate()?;
        self.check()?;
        Ok(KmsKeyMutationResult {
            key_id: request.key_id.clone(),
            key: Some(sample_key(&request.key_id)),
        })
    }

    async fn kms_configure(&self, _request: &KmsConfigureRequest) -> Result<KmsServiceState> {
        self.check()?;
        Ok(KmsServiceState::Configured)
    }

    async fn kms_reconfigure(&self, _request: &KmsConfigureRequest) -> Result<KmsServiceState> {
        self.check()?;
        Ok(KmsServiceState::Running)
    }

    async fn kms_reload(&self) -> Result<KmsServiceState> {
        self.check()?;
        Ok(KmsServiceState::Running)
    }

    async fn kms_clear_cache(&self) -> Result<KmsClearCacheResult> {
        self.check()?;
        Ok(KmsClearCacheResult {
            status: "success".to_string(),
        })
    }

    async fn kms_start(&self, _force: bool) -> Result<KmsServiceState> {
        self.check()?;
        Ok(KmsServiceState::Running)
    }

    async fn kms_stop(&self) -> Result<KmsServiceState> {
        self.check()?;
        Ok(KmsServiceState::Configured)
    }

    async fn kms_backup_status(&self) -> Result<KmsBackupStatus> {
        self.check()?;
        Ok(KmsBackupStatus {
            service_state: KmsServiceState::Running,
            backend: Some(KmsBackendKind::Local),
            responsibility: Some(KmsBackupResponsibility::FullMaterial),
            export_supported: true,
            deployment_identity: Some("dep-1".to_string()),
            backup_root: Some("/backups".to_string()),
            backup_kek_configured: true,
            backup_kek_id: Some("kek-1".to_string()),
            backup_kek_version: Some(1),
            target_key_dir: Some("/var/lib/kms".to_string()),
            unavailable_reason: None,
        })
    }

    async fn kms_backup_create(
        &self,
        request: &KmsBackupCreateRequest,
    ) -> Result<KmsBackupCreateResult> {
        request.validate()?;
        self.check()?;
        Ok(KmsBackupCreateResult {
            backup_id: request
                .backup_id
                .clone()
                .unwrap_or_else(|| "backup-auto".to_string()),
            snapshot_generation: 42,
            deployment_identity: "dep-1".to_string(),
            artifact_count: 3,
            manifest_digest: "sha256:abc".to_string(),
            backup_kek_id: "kek-1".to_string(),
            backup_kek_version: 1,
            sanitized_config_included: true,
        })
    }

    async fn kms_restore_dry_run(
        &self,
        request: &KmsRestoreDryRunRequest,
    ) -> Result<KmsRestoreDryRunResult> {
        request.validate()?;
        self.check()?;
        Ok(KmsRestoreDryRunResult {
            report: KmsRestoreDryRunReport {
                backup_id: request.bundle.clone(),
                target_deployment_identity: "dep-1".to_string(),
                blockers: Vec::new(),
                conflicts: Vec::new(),
                external_mismatches: Vec::new(),
            },
            config_comparison: None,
        })
    }

    async fn kms_restore(&self, request: &KmsRestoreRequest) -> Result<KmsRestoreResult> {
        request.validate()?;
        self.check()?;
        Ok(KmsRestoreResult {
            backup_id: request.confirm_backup_id.clone(),
            snapshot_generation: 42,
            restored_key_ids: vec!["key-1".to_string()],
            salt_restored: true,
            resumed: false,
        })
    }

    async fn kms_restore_abort(
        &self,
        request: &KmsRestoreAbortRequest,
    ) -> Result<KmsRestoreAbortResult> {
        request.validate()?;
        self.check()?;
        Ok(KmsRestoreAbortResult {
            target_key_dir: request.confirm_target_key_dir.clone(),
            aborted: true,
        })
    }

    async fn kms_rekey_start(&self, request: &KmsRekeyStartRequest) -> Result<KmsRekeyStatus> {
        request.validate()?;
        self.check()?;
        Ok(KmsRekeyStatus {
            job_id: "job-1".to_string(),
            state: KmsRekeyJobState::Running,
            buckets: request.buckets.clone(),
            current_bucket: request.buckets.first().cloned(),
            scanned: 0,
            rewrapped: 0,
            already_current: 0,
            not_applicable: 0,
            failed: 0,
        })
    }

    async fn kms_rekey_status(&self) -> Result<KmsRekeyStatus> {
        self.check()?;
        Ok(KmsRekeyStatus {
            job_id: "job-1".to_string(),
            state: KmsRekeyJobState::Completed,
            buckets: vec!["archive".to_string()],
            current_bucket: None,
            scanned: 10,
            rewrapped: 5,
            already_current: 4,
            not_applicable: 1,
            failed: 0,
        })
    }

    async fn kms_rekey_cancel(&self) -> Result<KmsRekeyStatus> {
        self.check()?;
        Ok(KmsRekeyStatus {
            job_id: "job-1".to_string(),
            state: KmsRekeyJobState::Cancelled,
            buckets: vec!["archive".to_string()],
            current_bucket: None,
            scanned: 6,
            rewrapped: 3,
            already_current: 3,
            not_applicable: 0,
            failed: 0,
        })
    }
}

fn quiet_formatter() -> Formatter {
    Formatter::new(crate::output::OutputConfig {
        quiet: true,
        ..Default::default()
    })
}

#[tokio::test]
async fn roundtrip_command_has_success_and_auth_exit_codes() {
    let formatter = quiet_formatter();
    let success = fake_store(false);
    assert_eq!(
        execute_roundtrip_with_store("bucket", "key-1", &success, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        *success
            .cleanup_attempts
            .lock()
            .expect("cleanup counter lock"),
        1
    );

    let denied = fake_store(true);
    assert_eq!(
        execute_roundtrip_with_store("bucket", "key-1", &denied, &formatter).await,
        ExitCode::AuthError
    );
    assert_eq!(
        *denied
            .cleanup_attempts
            .lock()
            .expect("cleanup counter lock"),
        1
    );
}

#[test]
fn roundtrip_requires_confirmation_and_resolves_default_key() {
    let args = KmsRoundtripArgs {
        alias: "local".to_string(),
        bucket: "diagnostic-bucket".to_string(),
        key_id: None,
        yes: false,
    };
    validate_roundtrip_args(&args).expect_err("missing confirmation should fail");

    let status = KmsStatus {
        state: KmsServiceState::Running,
        backend: None,
        healthy: Some(true),
        error_message: None,
        config: Some(rc_core::admin::KmsConfigSummary {
            backend: KmsBackendKind::Local,
            default_key_id: Some("default-key".to_string()),
            timeout_seconds: None,
            retry_attempts: None,
            cache: rc_core::admin::KmsCacheSummary {
                enabled: false,
                max_keys: None,
                ttl_seconds: None,
                metrics_enabled: None,
            },
            endpoint: None,
            auth_method: None,
            credentials_configured: None,
            tls_verification_disabled: None,
        }),
        capabilities: None,
    };
    assert_eq!(
        resolve_roundtrip_key_id(None, &status).expect("default key should resolve"),
        "default-key"
    );
}

#[test]
fn roundtrip_json_matches_v3_and_contains_no_probe_artifacts() {
    let report = KmsRoundTripReport {
        bucket: "diagnostic-bucket".to_string(),
        key_id: "key-1".to_string(),
        passed: true,
        cleanup_passed: true,
        timings: rc_core::admin::KmsRoundTripTimings {
            write_ms: 1,
            read_ms: 2,
            cleanup_ms: 3,
            total_ms: 6,
        },
    };
    let output = KmsSuccessOutput {
        schema_version: 3,
        output_type: "kms",
        status: "success",
        data: KmsRoundTripData {
            operation: "roundtrip",
            report: &report,
        },
    };
    let value = serde_json::to_value(output).expect("roundtrip output should serialize");
    let schema_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/output_v3.json");
    let schema: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&schema_path)
            .unwrap_or_else(|error| panic!("failed to read {}: {error}", schema_path.display())),
    )
    .expect("output v3 schema should parse");
    let validator = jsonschema::validator_for(&schema).expect("output v3 should compile");
    let errors = validator
        .iter_errors(&value)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    assert!(
        errors.is_empty(),
        "invalid v3 output: {}",
        errors.join("\n")
    );

    let serialized = value.to_string();
    for forbidden in ["object_name", "content", "ciphertext", "digest", "data_key"] {
        assert!(!serialized.contains(forbidden));
    }
}

#[tokio::test]
async fn service_status_reload_and_clear_cache_have_multiple_exit_codes() {
    let formatter = quiet_formatter();
    let ok = FakeKmsApi::ok();
    let denied = FakeKmsApi::err(|| Error::Auth("denied".to_string()));
    let unsupported = FakeKmsApi::err(|| Error::UnsupportedFeature("unavailable".to_string()));

    assert_eq!(
        execute_status_with_api(&ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_status_with_api(&denied, &formatter).await,
        ExitCode::AuthError
    );

    assert_eq!(
        execute_reload_with_api(&ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_reload_with_api(&unsupported, &formatter).await,
        ExitCode::UnsupportedFeature
    );

    assert_eq!(
        execute_clear_cache_with_api(&ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_clear_cache_with_api(&denied, &formatter).await,
        ExitCode::AuthError
    );
}

#[tokio::test]
async fn key_lifecycle_and_metadata_commands_have_multiple_exit_codes() {
    let formatter = quiet_formatter();
    let ok = FakeKmsApi::ok();
    let missing = FakeKmsApi::err(|| Error::NotFound("missing".to_string()));
    let unsupported = FakeKmsApi::err(|| Error::UnsupportedFeature("unsupported".to_string()));
    let denied = FakeKmsApi::err(|| Error::Auth("denied".to_string()));

    assert_eq!(
        execute_key_list_with_api(100, None, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_key_list_with_api(100, None, &missing, &formatter).await,
        ExitCode::UnsupportedFeature
    );

    assert_eq!(
        execute_key_status_with_api(Some("key-1"), true, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_key_status_with_api(Some("key-1"), true, &missing, &formatter).await,
        ExitCode::NotFound
    );

    for (operation, prefix, ctx, err_api, expected_err) in [
        (
            "key_rotate",
            "Rotated KMS key",
            "Failed to rotate KMS key",
            &unsupported,
            ExitCode::UnsupportedFeature,
        ),
        (
            "key_enable",
            "Enabled KMS key",
            "Failed to enable KMS key",
            &missing,
            ExitCode::NotFound,
        ),
        (
            "key_disable",
            "Disabled KMS key",
            "Failed to disable KMS key",
            &denied,
            ExitCode::AuthError,
        ),
    ] {
        assert_eq!(
            execute_key_lifecycle_mutation_with_api(
                "key-1", operation, prefix, ctx, &ok, &formatter
            )
            .await,
            ExitCode::Success
        );
        assert_eq!(
            execute_key_lifecycle_mutation_with_api(
                "key-1", operation, prefix, ctx, err_api, &formatter,
            )
            .await,
            expected_err
        );
    }

    let desc_req = build_set_description_request(&KmsKeySetDescriptionArgs {
        alias: "local".to_string(),
        key_id: "key-1".to_string(),
        description: None,
        description_flag: Some("Updated".to_string()),
        clear: false,
    })
    .expect("valid description request");
    assert_eq!(
        execute_key_set_description_with_api(&desc_req, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_key_set_description_with_api(&desc_req, &missing, &formatter).await,
        ExitCode::NotFound
    );

    let tag_req = build_tag_request(&KmsKeyTagArgs {
        alias: "local".to_string(),
        key_id: "key-1".to_string(),
        tag_flags: vec!["env=prod".to_string()],
        tags: Vec::new(),
    })
    .expect("valid tag request");
    assert_eq!(
        execute_key_tag_with_api(&tag_req, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_key_tag_with_api(&tag_req, &denied, &formatter).await,
        ExitCode::AuthError
    );

    let untag_req = build_untag_request(&KmsKeyUntagArgs {
        alias: "local".to_string(),
        key_id: "key-1".to_string(),
        tag_key_flags: vec!["env".to_string()],
        tag_keys: Vec::new(),
    })
    .expect("valid untag request");
    assert_eq!(
        execute_key_untag_with_api(&untag_req, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_key_untag_with_api(&untag_req, &missing, &formatter).await,
        ExitCode::NotFound
    );
}

#[tokio::test]
async fn backup_restore_and_rekey_commands_have_multiple_exit_codes_and_strict_gates() {
    let formatter = quiet_formatter();
    let ok = FakeKmsApi::ok();
    let conflict = FakeKmsApi::err(|| Error::Conflict("conflict".to_string()));
    let missing = FakeKmsApi::err(|| Error::NotFound("no sweep".to_string()));

    assert_eq!(
        execute_backup_status_with_api(&ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_backup_status_with_api(&conflict, &formatter).await,
        ExitCode::Conflict
    );

    let create_req = build_backup_create_request(&KmsBackupCreateArgs {
        request_id: None,
        artifact: false,
        alias: "local".to_string(),
        backup_id: Some("bundle-001".to_string()),
    })
    .expect("valid backup create");
    assert_eq!(
        execute_backup_create_with_api(&create_req, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_backup_create_with_api(&create_req, &conflict, &formatter).await,
        ExitCode::Conflict
    );

    // Default restore without confirmation flags runs dry-run preflight.
    let dry_plan = build_restore_plan(&KmsRestoreArgs {
        request_id: None,
        plan_id: None,
        local: false,
        command: None,
        alias: Some("local".to_string()),
        bundle: Some("bundle-001".to_string()),
        observed_generation: Some(10),
        dry_run: false,
        execute: false,
        confirm_backup_id: None,
        confirm_conflict_policy: None,
    })
    .expect("default dry-run plan");
    assert!(matches!(dry_plan, KmsRestorePlan::DryRun(_)));
    assert_eq!(
        execute_restore_plan_with_api(&dry_plan, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_restore_plan_with_api(&dry_plan, &conflict, &formatter).await,
        ExitCode::Conflict
    );

    // Partial or weak restore confirmations are rejected locally before network access.
    for invalid in [
        KmsRestoreArgs {
            request_id: None,
            plan_id: None,
            local: false,
            command: None,
            alias: Some("local".to_string()),
            bundle: Some("bundle-001".to_string()),
            observed_generation: None,
            dry_run: false,
            execute: true,
            confirm_backup_id: None,
            confirm_conflict_policy: None,
        },
        KmsRestoreArgs {
            request_id: None,
            plan_id: None,
            local: false,
            command: None,
            alias: Some("local".to_string()),
            bundle: Some("bundle-001".to_string()),
            observed_generation: None,
            dry_run: false,
            execute: false,
            confirm_backup_id: Some("bundle-001".to_string()),
            confirm_conflict_policy: None,
        },
        KmsRestoreArgs {
            request_id: None,
            plan_id: None,
            local: false,
            command: None,
            alias: Some("local".to_string()),
            bundle: Some("bundle-001".to_string()),
            observed_generation: None,
            dry_run: false,
            execute: false,
            confirm_backup_id: None,
            confirm_conflict_policy: Some("restore-into-empty-target".to_string()),
        },
        KmsRestoreArgs {
            request_id: None,
            plan_id: None,
            local: false,
            command: None,
            alias: Some("local".to_string()),
            bundle: Some("bundle-001".to_string()),
            observed_generation: None,
            dry_run: false,
            execute: true,
            confirm_backup_id: Some("bundle-001".to_string()),
            confirm_conflict_policy: Some("fail".to_string()),
        },
    ] {
        assert_eq!(
            build_restore_plan(&invalid)
                .expect_err("partial or fail confirmation must be refused")
                .exit_code(),
            ExitCode::UsageError.as_i32()
        );
    }

    let exec_plan = build_restore_plan(&KmsRestoreArgs {
        request_id: None,
        plan_id: None,
        local: false,
        command: None,
        alias: Some("local".to_string()),
        bundle: Some("bundle-001".to_string()),
        observed_generation: Some(10),
        dry_run: false,
        execute: false,
        confirm_backup_id: Some("bundle-001".to_string()),
        confirm_conflict_policy: Some("restore-into-empty-target".to_string()),
    })
    .expect("confirmed restore execution plan");
    assert!(matches!(exec_plan, KmsRestorePlan::Execute(_)));
    assert_eq!(
        execute_restore_plan_with_api(&exec_plan, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_restore_plan_with_api(&exec_plan, &conflict, &formatter).await,
        ExitCode::Conflict
    );

    assert_eq!(
        build_restore_abort_request(&KmsRestoreAbortArgs {
            request_id: None,
            operation: Some("create-kms-restore-test".to_string()),
            alias: "local".to_string(),
            confirm_target_key_dir: None,
        })
        .expect_err("missing target dir confirmation must fail")
        .exit_code(),
        ExitCode::UsageError.as_i32()
    );
    let abort_req = build_restore_abort_request(&KmsRestoreAbortArgs {
        request_id: None,
        operation: None,
        alias: "local".to_string(),
        confirm_target_key_dir: Some("/var/lib/kms".to_string()),
    })
    .expect("confirmed abort request");
    assert_eq!(
        execute_restore_abort_with_api(&abort_req, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_restore_abort_with_api(&abort_req, &conflict, &formatter).await,
        ExitCode::Conflict
    );

    // Immediate delete requires matching --confirm-key-id when provided.
    assert_eq!(
        build_delete_request(&KmsKeyDeleteArgs {
            alias: "local".to_string(),
            key_id: "key-a".to_string(),
            pending_window_days: None,
            immediate: true,
            yes: true,
            confirm_key_id: Some("wrong-key".to_string()),
            confirm_immediate: false,
        })
        .expect_err("mismatched confirm_key_id must fail")
        .exit_code(),
        ExitCode::UsageError.as_i32()
    );
    let immediate_del = build_delete_request(&KmsKeyDeleteArgs {
        alias: "local".to_string(),
        key_id: "key-a".to_string(),
        pending_window_days: None,
        immediate: true,
        yes: true,
        confirm_key_id: Some("key-a".to_string()),
        confirm_immediate: false,
    })
    .expect("matching confirm_key_id must succeed");
    assert_eq!(immediate_del.confirm_key_id.as_deref(), Some("key-a"));
    assert_eq!(
        execute_key_delete_with_api(&immediate_del, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_key_delete_with_api(&immediate_del, &conflict, &formatter).await,
        ExitCode::Conflict
    );

    // Rekey start, status, and cancel.
    let rekey_req = build_rekey_start_request(&KmsRekeyStartArgs {
        alias: "local".to_string(),
        buckets: vec!["archive".to_string()],
        prefix: Some("logs/".to_string()),
    })
    .expect("valid rekey start");
    assert_eq!(
        execute_rekey_start_with_api(&rekey_req, &ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_rekey_start_with_api(&rekey_req, &conflict, &formatter).await,
        ExitCode::Conflict
    );
    assert_eq!(
        execute_rekey_status_with_api(&ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_rekey_status_with_api(&missing, &formatter).await,
        ExitCode::NotFound
    );
    assert_eq!(
        execute_rekey_cancel_with_api(&ok, &formatter).await,
        ExitCode::Success
    );
    assert_eq!(
        execute_rekey_cancel_with_api(&missing, &formatter).await,
        ExitCode::NotFound
    );
}
