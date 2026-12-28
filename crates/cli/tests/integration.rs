//! Integration tests for rc CLI
//!
//! These tests require a running S3-compatible server.
//!
//! Run with:
//! ```bash
//! # Start RustFS container with a public test-only SSE-S3 key (never use for real data).
//! docker run -d --name rustfs -p 9000:9000 -p 9001:9001 \
//!     -v rustfs-data:/data \
//!     -e RUSTFS_ROOT_USER=accesskey \
//!     -e RUSTFS_ROOT_PASSWORD=secretkey \
//!     -e RUSTFS_ACCESS_KEY=accesskey \
//!     -e RUSTFS_SECRET_KEY=secretkey \
//!     -e RUSTFS_SSE_S3_MASTER_KEY=QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI= \
//!     rustfs/rustfs:1.0.0-beta.10
//!
//! # Run tests
//! cargo test --features integration
//! ```

#![cfg(feature = "integration")]

use std::process::{Command, Output};
use std::time::Duration;
use tempfile::TempDir;

/// Get the path to the rc binary
fn rc_binary() -> std::path::PathBuf {
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_rc") {
        return std::path::PathBuf::from(path);
    }

    // Try release first, then debug
    let debug = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/debug/rc");

    if debug.exists() {
        return debug;
    }

    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/release/rc")
}

/// Set up isolated test environment with custom config directory
fn setup_test_env(config_dir: &std::path::Path) -> Vec<(String, String)> {
    vec![(
        "RC_CONFIG_DIR".to_string(),
        config_dir.to_string_lossy().to_string(),
    )]
}

/// Run rc command with test environment
fn run_rc(args: &[&str], config_dir: &std::path::Path) -> Output {
    let mut cmd = Command::new(rc_binary());
    cmd.args(args);

    for (key, value) in setup_test_env(config_dir) {
        cmd.env(key, value);
    }

    cmd.output().expect("Failed to execute rc command")
}

fn run_rc_with_environment(
    args: &[&str],
    config_dir: &std::path::Path,
    environment: &[(&str, &str)],
) -> Output {
    let mut cmd = Command::new(rc_binary());
    cmd.args(args);

    for (key, value) in setup_test_env(config_dir) {
        cmd.env(key, value);
    }
    for (key, value) in environment {
        cmd.env(key, value);
    }

    cmd.output().expect("Failed to execute rc command")
}

/// Run rc command with piped stdin in the test environment
fn run_rc_with_stdin(args: &[&str], config_dir: &std::path::Path, stdin: &str) -> Output {
    let mut cmd = Command::new(rc_binary());
    cmd.args(args);

    for (key, value) in setup_test_env(config_dir) {
        cmd.env(key, value);
    }

    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    let mut child = cmd.spawn().expect("Failed to spawn rc command");
    {
        use std::io::Write;
        let child_stdin = child.stdin.as_mut().expect("Failed to open stdin");
        child_stdin
            .write_all(stdin.as_bytes())
            .expect("Failed to write to stdin");
    }

    child.wait_with_output().expect("Failed to wait for rc")
}

/// Wait for the S3 service to respond to list requests
fn wait_for_s3_ready(config_dir: &std::path::Path) -> bool {
    for _ in 0..30 {
        let output = run_rc(&["ls", "test/", "--json"], config_dir);
        if output.status.success() {
            return true;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    false
}

/// Get S3 test configuration from environment
fn get_test_config() -> Option<(String, String, String)> {
    let endpoint = std::env::var("TEST_S3_ENDPOINT").ok()?;
    let access_key = std::env::var("TEST_S3_ACCESS_KEY").ok()?;
    let secret_key = std::env::var("TEST_S3_SECRET_KEY").ok()?;
    Some((endpoint, access_key, secret_key))
}

fn s3_only_alias_set_args(alias_name: &str, config: &(String, String, String)) -> Vec<String> {
    let mut args = vec![
        "alias".to_string(),
        "set".to_string(),
        alias_name.to_string(),
        config.0.clone(),
        config.1.clone(),
        config.2.clone(),
        "--bucket-lookup".to_string(),
        "path".to_string(),
    ];
    if let Ok(ca_bundle) = std::env::var("TEST_S3_CA_BUNDLE") {
        args.push("--ca-bundle".to_string());
        args.push(ca_bundle);
    }
    args
}

fn alias_set_args(config: &(String, String, String)) -> Vec<String> {
    let mut args = s3_only_alias_set_args("test", config);
    if let Ok(admin_endpoint) = std::env::var("TEST_ADMIN_ENDPOINT")
        && !admin_endpoint.is_empty()
    {
        args.push("--admin-endpoint".to_string());
        args.push(admin_endpoint);
    }
    args
}

fn apply_test_tls(alias: &mut rc_core::Alias) {
    alias.ca_bundle = std::env::var("TEST_S3_CA_BUNDLE").ok();
}

/// Test helper: setup alias and return config directory
fn setup_with_alias(bucket: &str) -> Option<(TempDir, String)> {
    let config = get_test_config()?;
    let config_dir = tempfile::tempdir().ok()?;
    let bucket_name = format!("test-{}-{}", bucket, uuid_suffix());

    // Set up alias
    let args = alias_set_args(&config);
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    let output = run_rc(&args, config_dir.path());

    if !output.status.success() {
        eprintln!(
            "Failed to set alias: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return None;
    }

    if !wait_for_s3_ready(config_dir.path()) {
        eprintln!("S3 service did not become ready in time");
        return None;
    }

    // Create test bucket
    let output = run_rc(&["mb", &format!("test/{}", bucket_name)], config_dir.path());

    if !output.status.success() {
        eprintln!(
            "Failed to create bucket: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return None;
    }

    Some((config_dir, bucket_name))
}

/// Test helper: setup alias only
fn setup_alias_only() -> Option<TempDir> {
    let config = get_test_config()?;
    let config_dir = tempfile::tempdir().ok()?;

    let args = alias_set_args(&config);
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    let output = run_rc(&args, config_dir.path());

    if !output.status.success() {
        eprintln!(
            "Failed to set alias: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        return None;
    }

    if !wait_for_s3_ready(config_dir.path()) {
        eprintln!("S3 service did not become ready in time");
        return None;
    }

    Some(config_dir)
}

/// Generate unique suffix for test resources
fn uuid_suffix() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{:x}", duration.as_nanos() % 0xFFFFFFFF)
}

/// Cleanup helper: delete bucket and all objects
fn cleanup_bucket(config_dir: &std::path::Path, bucket: &str) {
    // Delete all objects first
    let _ = run_rc(
        &["rm", "--recursive", "--force", &format!("test/{}/", bucket)],
        config_dir,
    );

    // Delete bucket
    let _ = run_rc(&["rb", &format!("test/{}", bucket)], config_dir);
}

mod checksum_operations {
    use super::*;
    use rc_core::{
        Alias, ChecksumAlgorithm, ChecksumRequest, Error, ObjectChecksum, ObjectStore,
        ObjectWriteOptions, RemotePath,
    };
    use rc_s3::S3Client;

    fn checksum_alias() -> Alias {
        let (endpoint, access_key, secret_key) =
            get_test_config().expect("S3 integration test setup failed");
        let mut alias = Alias::new("test", endpoint, access_key, secret_key);
        alias.bucket_lookup = "path".to_string();
        apply_test_tls(&mut alias);
        alias
    }

    #[tokio::test]
    async fn test_beta10_checksum_put_multipart_and_rejection() {
        let (config_dir, bucket_name) =
            setup_with_alias("checksum").expect("S3 integration test setup failed");
        let client = S3Client::new(checksum_alias())
            .await
            .expect("create checksum test client");
        let write = ObjectWriteOptions {
            checksum: Some(ChecksumRequest::Calculate(ChecksumAlgorithm::Sha256)),
            ..ObjectWriteOptions::default()
        };

        let put_path = RemotePath::new("test", &bucket_name, "checksum-put.bin");
        let put_source = tempfile::NamedTempFile::new().expect("create checksum source");
        std::fs::write(put_source.path(), b"rustfs-checksum").expect("write checksum source");
        let put_target = format!("test/{bucket_name}/checksum-put.bin");
        let put = run_rc(
            &[
                "cp",
                put_source.path().to_str().expect("checksum path is UTF-8"),
                &put_target,
                "--checksum",
                "sha256",
                "--metadata",
                "owner=cli",
                "--tags",
                "suite=beta10",
            ],
            config_dir.path(),
        );
        assert!(
            put.status.success(),
            "beta.10 CLI checksum upload failed: {}",
            String::from_utf8_lossy(&put.stderr)
        );
        let put_info = client
            .head_object(&put_path)
            .await
            .expect("head CLI checksum upload");
        assert_eq!(
            put_info
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get("owner"))
                .map(String::as_str),
            Some("cli")
        );

        let multipart_path = RemotePath::new("test", &bucket_name, "checksum-multipart.bin");
        let multipart_source =
            tempfile::NamedTempFile::new().expect("create multipart checksum source");
        multipart_source
            .as_file()
            .set_len(5 * 1024 * 1024 + 1)
            .expect("size multipart checksum source");
        client
            .put_object_from_path_with_options(
                &multipart_path,
                multipart_source.path(),
                &write,
                |_| {},
            )
            .await
            .expect("beta.10 multipart checksum should persist and verify");

        let rejected_path = RemotePath::new("test", &bucket_name, "checksum-rejected.bin");
        let invalid_checksum = ObjectChecksum::new(
            ChecksumAlgorithm::Sha256,
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        )
        .expect("valid precomputed checksum encoding");
        let rejection = client
            .put_object_with_options(
                &rejected_path,
                b"not-thirty-two-zero-bytes".to_vec(),
                &ObjectWriteOptions {
                    checksum: Some(ChecksumRequest::Precomputed(invalid_checksum)),
                    ..ObjectWriteOptions::default()
                },
            )
            .await
            .expect_err("beta.10 must reject a mismatched checksum");
        assert!(matches!(rejection, Error::Conflict(_)));
        assert!(matches!(
            client.head_object(&rejected_path).await,
            Err(Error::NotFound(_))
        ));

        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod atomic_object_lock_operations {
    use super::*;
    use rc_core::{
        Alias, CreateBucketOptions, DeleteRequestOptions, LegalHoldStatus, ObjectLockOptions,
        ObjectRetention, ObjectStore, ObjectVersionIdentifier, ObjectWriteOptions, RemotePath,
        RetentionMode,
    };
    use rc_s3::S3Client;

    fn test_alias() -> Alias {
        let (endpoint, access_key, secret_key) =
            get_test_config().expect("S3 integration test setup failed");
        let mut alias = Alias::new("test", endpoint, access_key, secret_key);
        alias.bucket_lookup = "path".to_string();
        apply_test_tls(&mut alias);
        alias
    }

    fn locked_write(
        legal_hold: LegalHoldStatus,
        retain_until: jiff::Timestamp,
    ) -> ObjectWriteOptions {
        ObjectWriteOptions {
            retention: Some(ObjectRetention {
                mode: RetentionMode::Governance,
                retain_until,
            }),
            legal_hold: Some(legal_hold),
            ..ObjectWriteOptions::default()
        }
    }

    async fn clear_locked_version(
        client: &S3Client,
        path: &RemotePath,
        version_id: String,
    ) -> ObjectVersionIdentifier {
        let lock_options =
            ObjectLockOptions::new(Some(version_id.clone()), true).expect("valid lock selection");
        client
            .put_object_legal_hold(path, LegalHoldStatus::Off, &lock_options)
            .await
            .expect("clear legal hold");
        ObjectVersionIdentifier {
            key: path.key.clone(),
            version_id: Some(version_id),
            is_delete_marker: false,
        }
    }

    #[tokio::test]
    async fn test_beta10_atomic_object_lock_put_copy_and_multipart() {
        let config_dir = setup_alias_only().expect("S3 integration test setup failed");
        let bucket_name = format!("test-object-lock-{}", uuid_suffix());
        let client = S3Client::new(test_alias())
            .await
            .expect("create Object Lock test client");
        let create_options =
            CreateBucketOptions::for_cli(None, true, true).expect("valid locked bucket options");
        client
            .create_bucket_with_options(&bucket_name, &create_options)
            .await
            .expect("create Object Lock enabled bucket");
        let retain_until = jiff::Timestamp::now()
            .checked_add(jiff::SignedDuration::from_secs(5))
            .expect("short test retention remains representable");

        let put_path = RemotePath::new("test", &bucket_name, "locked-put.bin");
        let put_source = tempfile::NamedTempFile::new().expect("create locked CLI source");
        std::fs::write(put_source.path(), b"atomic-object-lock").expect("write locked CLI source");
        let put_target = format!("test/{bucket_name}/locked-put.bin");
        let retain_until_arg = retain_until.to_string();
        let put = run_rc(
            &[
                "cp",
                put_source.path().to_str().expect("locked path is UTF-8"),
                &put_target,
                "--retention-mode",
                "GOVERNANCE",
                "--retain-until",
                &retain_until_arg,
                "--legal-hold",
                "ON",
            ],
            config_dir.path(),
        );
        assert!(
            put.status.success(),
            "beta.10 CLI object-lock upload failed: {}",
            String::from_utf8_lossy(&put.stderr)
        );
        let put = client
            .head_object(&put_path)
            .await
            .expect("head atomically locked CLI upload");
        let put_version = put.version_id.expect("locked put returns a version");
        let put_selection = ObjectLockOptions::new(Some(put_version.clone()), false)
            .expect("valid put version selection");
        assert_eq!(
            client
                .get_object_retention(&put_path, &put_selection)
                .await
                .expect("read put retention")
                .expect("put retention is present")
                .mode,
            RetentionMode::Governance
        );
        assert_eq!(
            client
                .get_object_legal_hold(&put_path, &put_selection)
                .await
                .expect("read put legal hold"),
            LegalHoldStatus::On
        );

        let copy_path = RemotePath::new("test", &bucket_name, "locked-copy.bin");
        let copy_source = format!("test/{bucket_name}/locked-put.bin");
        let copy_target = format!("test/{bucket_name}/locked-copy.bin");
        let copy = run_rc(
            &[
                "cp",
                &copy_source,
                &copy_target,
                "--preserve",
                "--retention-mode",
                "GOVERNANCE",
                "--retain-until",
                &retain_until_arg,
                "--legal-hold",
                "OFF",
            ],
            config_dir.path(),
        );
        assert!(
            copy.status.success(),
            "beta.10 CLI preserve copy failed: {}",
            String::from_utf8_lossy(&copy.stderr)
        );
        let copy = client
            .head_object(&copy_path)
            .await
            .expect("head atomically locked CLI copy");
        let copy_version = copy.version_id.expect("locked copy returns a version");
        let copy_selection = ObjectLockOptions::new(Some(copy_version.clone()), false)
            .expect("valid copy version selection");
        assert_eq!(
            client
                .get_object_retention(&copy_path, &copy_selection)
                .await
                .expect("read copy retention")
                .expect("copy retention is present")
                .mode,
            RetentionMode::Governance
        );
        assert_eq!(
            client
                .get_object_legal_hold(&copy_path, &copy_selection)
                .await
                .expect("read copy legal hold"),
            LegalHoldStatus::Off
        );

        let multipart_path = RemotePath::new("test", &bucket_name, "locked-multipart.bin");
        let multipart_source =
            tempfile::NamedTempFile::new().expect("create locked multipart source");
        multipart_source
            .as_file()
            .set_len(rc_s3::multipart::DEFAULT_PART_SIZE + 1)
            .expect("size locked multipart source");
        let multipart = client
            .put_object_from_path_with_options(
                &multipart_path,
                multipart_source.path(),
                &locked_write(LegalHoldStatus::On, retain_until),
                |_| {},
            )
            .await
            .expect("atomically lock multipart upload");
        let multipart_version = multipart
            .version_id
            .expect("locked multipart upload returns a version");
        let multipart_selection = ObjectLockOptions::new(Some(multipart_version.clone()), false)
            .expect("valid multipart version selection");
        assert_eq!(
            client
                .get_object_retention(&multipart_path, &multipart_selection)
                .await
                .expect("read multipart retention")
                .expect("multipart retention is present")
                .mode,
            RetentionMode::Governance
        );
        assert_eq!(
            client
                .get_object_legal_hold(&multipart_path, &multipart_selection)
                .await
                .expect("read multipart legal hold"),
            LegalHoldStatus::On
        );

        tokio::time::sleep(Duration::from_secs(6)).await;
        let locked_versions = vec![
            clear_locked_version(&client, &put_path, put_version).await,
            clear_locked_version(&client, &copy_path, copy_version).await,
            clear_locked_version(&client, &multipart_path, multipart_version).await,
        ];
        let cleanup = client
            .delete_object_versions_with_options(
                &bucket_name,
                locked_versions,
                DeleteRequestOptions {
                    version_id: None,
                    bypass_governance: true,
                    force_delete: true,
                },
            )
            .await
            .expect("delete unlocked object versions");
        assert!(
            cleanup.failures.is_empty(),
            "all unlocked object versions must be deleted: {:?}",
            cleanup.failures
        );
        assert_eq!(cleanup.deleted.len(), 3);
        client
            .delete_bucket(&bucket_name)
            .await
            .expect("delete Object Lock test bucket");
        drop(config_dir);
    }
}

mod sse_customer_operations {
    use super::*;
    use rc_core::{Alias, ObjectStore, RemotePath, SseCustomerKey, TransferReadOptions};
    use rc_s3::S3Client;

    fn test_alias() -> Alias {
        let (endpoint, access_key, secret_key) =
            get_test_config().expect("S3 integration test setup failed");
        let mut alias = Alias::new("test", endpoint, access_key, secret_key);
        alias.bucket_lookup = "path".to_string();
        apply_test_tls(&mut alias);
        alias
    }

    #[tokio::test]
    async fn test_beta10_sse_customer_put_head_get_wrong_key_and_multipart() {
        if std::env::var_os("TEST_S3_CA_BUNDLE").is_none() {
            eprintln!("SSE-C integration requires a trusted TLS test endpoint");
            return;
        }

        let (config_dir, bucket_name) =
            setup_with_alias("sse-c").expect("S3 integration test setup failed");
        let client = S3Client::new(test_alias())
            .await
            .expect("create SSE-C test client");
        let key = SseCustomerKey::new(b"0123456789abcdef0123456789abcdef".to_vec())
            .expect("valid customer key");
        let wrong_key = SseCustomerKey::new(b"abcdef0123456789abcdef0123456789".to_vec())
            .expect("valid wrong customer key");
        let read = TransferReadOptions {
            customer_key: Some(key.clone()),
            ..TransferReadOptions::default()
        };

        let raw_key = "0123456789abcdef0123456789abcdef";
        let encoded_key = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
        let key_md5 = "hRasmdxgYDKV3nvbahU1MA==";
        let key_file = tempfile::NamedTempFile::new().expect("create SSE-C key file");
        std::fs::write(key_file.path(), raw_key).expect("write SSE-C key file");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            std::fs::set_permissions(key_file.path(), std::fs::Permissions::from_mode(0o600))
                .expect("protect SSE-C key file");
        }

        let source = tempfile::NamedTempFile::new().expect("create SSE-C source");
        let payload = b"rustfs-sse-c".to_vec();
        std::fs::write(source.path(), &payload).expect("write SSE-C source");
        let put_target = format!("test/{bucket_name}/sse-c-put.bin");
        let upload = run_rc(
            &[
                "cp",
                source.path().to_str().expect("source path is UTF-8"),
                &put_target,
                "--enc-c-destination-key-file",
                key_file.path().to_str().expect("key path is UTF-8"),
                "--debug",
            ],
            config_dir.path(),
        );
        assert!(
            upload.status.success(),
            "SSE-C CLI upload failed: {}",
            String::from_utf8_lossy(&upload.stderr)
        );
        assert_secret_absent(&upload, raw_key, encoded_key, key_md5);

        let put_path = RemotePath::new("test", &bucket_name, "sse-c-put.bin");
        client
            .head_object_with_transfer_options(&put_path, &read)
            .await
            .expect("beta.10 HeadObject SSE-C should succeed");
        let downloaded = client
            .get_object_with_transfer_options(&put_path, &read)
            .await
            .expect("beta.10 GetObject SSE-C should succeed");
        assert_eq!(downloaded, payload);

        let download_path = config_dir.path().join("sse-c-downloaded.bin");
        let download = run_rc_with_environment(
            &[
                "cp",
                &put_target,
                download_path.to_str().expect("download path is UTF-8"),
                "--enc-c-source-key-env",
                "RC_TEST_SSE_C_KEY",
                "--json",
            ],
            config_dir.path(),
            &[("RC_TEST_SSE_C_KEY", raw_key)],
        );
        assert!(
            download.status.success(),
            "SSE-C CLI download failed: {}",
            String::from_utf8_lossy(&download.stderr)
        );
        assert_secret_absent(&download, raw_key, encoded_key, key_md5);
        assert_eq!(
            std::fs::read(download_path).expect("read SSE-C CLI download"),
            payload
        );

        let wrong_read = TransferReadOptions {
            customer_key: Some(wrong_key),
            ..TransferReadOptions::default()
        };
        let error = client
            .get_object_with_transfer_options(&put_path, &wrong_read)
            .await
            .expect_err("beta.10 must reject the wrong SSE-C key");
        let message = error.to_string();
        assert!(!message.contains("abcdef0123456789abcdef0123456789"));
        assert!(!message.contains("YWJjZGVmMDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODk="));
        assert!(!message.contains("Gr+pE+MuAh0hg7O1uwuKoQ=="));

        let wrong_download_path = config_dir.path().join("wrong-key-download.bin");
        let wrong_download = run_rc_with_environment(
            &[
                "cp",
                &put_target,
                wrong_download_path
                    .to_str()
                    .expect("wrong download path is UTF-8"),
                "--enc-c-source-key-env",
                "RC_TEST_WRONG_SSE_C_KEY",
                "--debug",
            ],
            config_dir.path(),
            &[(
                "RC_TEST_WRONG_SSE_C_KEY",
                "abcdef0123456789abcdef0123456789",
            )],
        );
        assert!(!wrong_download.status.success());
        assert_secret_absent(
            &wrong_download,
            "abcdef0123456789abcdef0123456789",
            "YWJjZGVmMDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODk=",
            "Gr+pE+MuAh0hg7O1uwuKoQ==",
        );

        let multipart_path = RemotePath::new("test", &bucket_name, "sse-c-multipart.bin");
        let multipart_source =
            tempfile::NamedTempFile::new().expect("create multipart SSE-C source");
        multipart_source
            .as_file()
            .set_len(rc_s3::multipart::DEFAULT_PART_SIZE + 1)
            .expect("size multipart SSE-C source");
        let multipart_target = format!("test/{bucket_name}/sse-c-multipart.bin");
        let multipart_upload = run_rc(
            &[
                "cp",
                multipart_source
                    .path()
                    .to_str()
                    .expect("multipart path is UTF-8"),
                &multipart_target,
                "--enc-c-destination-key-file",
                key_file.path().to_str().expect("key path is UTF-8"),
            ],
            config_dir.path(),
        );
        assert!(
            multipart_upload.status.success(),
            "SSE-C multipart CLI upload failed: {}",
            String::from_utf8_lossy(&multipart_upload.stderr)
        );
        assert_secret_absent(&multipart_upload, raw_key, encoded_key, key_md5);
        let multipart_info = client
            .head_object_with_transfer_options(&multipart_path, &read)
            .await
            .expect("beta.10 multipart SSE-C object should be readable");
        assert_eq!(
            multipart_info.size_bytes,
            Some((rc_s3::multipart::DEFAULT_PART_SIZE + 1) as i64)
        );

        let reencrypt = run_rc_with_environment(
            &[
                "cp",
                &put_target,
                &format!("test/{bucket_name}/sse-c-reencrypted.bin"),
                "--enc-c-source-key-env",
                "RC_TEST_SSE_C_KEY",
                "--enc-c-destination-key-env",
                "RC_TEST_SSE_C_KEY",
                "--json",
            ],
            config_dir.path(),
            &[("RC_TEST_SSE_C_KEY", raw_key)],
        );
        assert_eq!(reencrypt.status.code(), Some(7));
        assert_secret_absent(&reencrypt, raw_key, encoded_key, key_md5);

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    fn assert_secret_absent(output: &Output, raw: &str, encoded: &str, md5: &str) {
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        for secret in [raw, encoded, md5] {
            assert!(
                !combined.contains(secret),
                "SSE-C key material was disclosed"
            );
        }
    }
}

mod bucket_operations {
    use super::*;

    #[test]
    fn test_create_and_delete_bucket() {
        let (endpoint, access_key, secret_key) = match get_test_config() {
            Some(c) => c,
            None => panic!("S3 integration test setup failed"),
        };

        let config_dir = tempfile::tempdir().expect("Failed to create temp dir");
        let bucket_name = format!("test-bucket-{}", uuid_suffix());

        // Set up alias
        let output = run_rc(
            &[
                "alias",
                "set",
                "test",
                &endpoint,
                &access_key,
                &secret_key,
                "--bucket-lookup",
                "path",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to set alias");

        assert!(
            wait_for_s3_ready(config_dir.path()),
            "S3 service did not become ready in time"
        );

        // Create bucket
        let output = run_rc(
            &["mb", &format!("test/{}", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to create bucket: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("success"), "Expected success in output");
        assert!(
            stdout.contains(&bucket_name),
            "Expected bucket name in output"
        );

        // List buckets to verify
        let output = run_rc(&["ls", "test/", "--json"], config_dir.path());
        assert!(output.status.success(), "Failed to list buckets");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains(&bucket_name), "Bucket not found in listing");

        // Delete bucket
        let output = run_rc(
            &["rb", &format!("test/{}", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to delete bucket: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn test_mb_ignore_existing_first_and_second_run() {
        let (endpoint, access_key, secret_key) = match get_test_config() {
            Some(c) => c,
            None => panic!("S3 integration test setup failed"),
        };

        let config_dir = tempfile::tempdir().expect("Failed to create temp dir");
        let bucket_name = format!("test-ignore-existing-{}", uuid_suffix());

        // Set up alias
        let output = run_rc(
            &[
                "alias",
                "set",
                "test",
                &endpoint,
                &access_key,
                &secret_key,
                "--bucket-lookup",
                "path",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to set alias");

        assert!(
            wait_for_s3_ready(config_dir.path()),
            "S3 service did not become ready in time"
        );

        // First run: create a brand-new bucket with --ignore-existing
        let output = run_rc(
            &[
                "mb",
                &format!("test/{}", bucket_name),
                "--ignore-existing",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "First mb --ignore-existing failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("success"),
            "Expected success in first run output"
        );

        // Second run: same command should also succeed (bucket already exists)
        let output = run_rc(
            &[
                "mb",
                &format!("test/{}", bucket_name),
                "--ignore-existing",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Second mb --ignore-existing failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("success"),
            "Expected success in second run output"
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_bucket_cors_set_accepts_stdin_source() {
        let (config_dir, bucket_name) = match setup_with_alias("corsstdin") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let cors_config = r#"{
            "rules": [
                {
                    "id": "stdin-rule",
                    "allowedOrigins": ["https://app.example.com"],
                    "allowedMethods": ["get", "put"],
                    "allowedHeaders": ["Authorization"],
                    "exposeHeaders": ["ETag"],
                    "maxAgeSeconds": 600
                }
            ]
        }"#;

        let set_output = run_rc_with_stdin(
            &[
                "bucket",
                "cors",
                "set",
                &format!("test/{}", bucket_name),
                "-",
                "--json",
            ],
            config_dir.path(),
            cors_config,
        );
        assert!(
            set_output.status.success(),
            "Failed to set bucket CORS from stdin: {}",
            String::from_utf8_lossy(&set_output.stderr)
        );

        let list_output = run_rc(
            &[
                "bucket",
                "cors",
                "list",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            list_output.status.success(),
            "Failed to list bucket CORS after stdin set: {}",
            String::from_utf8_lossy(&list_output.stderr)
        );

        let stdout = String::from_utf8_lossy(&list_output.stdout);
        let listed: serde_json::Value =
            serde_json::from_str(&stdout).expect("Invalid JSON CORS list");
        assert_eq!(listed["bucket"].as_str(), Some(bucket_name.as_str()));

        let rules = listed["rules"]
            .as_array()
            .expect("CORS rules should be a JSON array");
        assert_eq!(rules.len(), 1, "Expected one CORS rule from stdin input");
        assert_eq!(rules[0]["id"].as_str(), Some("stdin-rule"));
        assert_eq!(
            rules[0]["allowedMethods"].as_array().map(|methods| methods
                .iter()
                .filter_map(|method| method.as_str())
                .collect::<Vec<_>>()),
            Some(vec!["GET", "PUT"])
        );

        let _ = run_rc(
            &["bucket", "cors", "remove", &format!("test/{}", bucket_name)],
            config_dir.path(),
        );
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod object_operations {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_upload_and_download_small_file() {
        let (config_dir, bucket_name) = match setup_with_alias("small") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create a small test file
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        let test_content = "Hello, S3 integration test!";
        std::fs::write(temp_file.path(), test_content).expect("Failed to write test file");

        // Upload file
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/test.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to upload: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify with stat
        let output = run_rc(
            &["stat", &format!("test/{}/test.txt", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to stat: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("test.txt"), "Expected filename in output");

        // Download file
        let download_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        let output = run_rc(
            &[
                "cp",
                &format!("test/{}/test.txt", bucket_name),
                download_file.path().to_str().unwrap(),
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to download: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify content
        let downloaded_content =
            std::fs::read_to_string(download_file.path()).expect("Failed to read downloaded file");
        assert_eq!(
            downloaded_content, test_content,
            "Downloaded content doesn't match"
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_upload_download_large_file_multipart() {
        let (config_dir, bucket_name) = match setup_with_alias("large") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create a large file (15 MiB to trigger multipart with 5 MiB parts)
        let file_size = 15 * 1024 * 1024;
        let temp_file = tempfile::Builder::new()
            .suffix(".bin")
            .tempfile()
            .expect("Failed to create temp file");

        {
            let mut file = std::fs::File::create(temp_file.path()).expect("Failed to create file");
            // Write deterministic pattern for verification
            let pattern: Vec<u8> = (0..1024).map(|i| (i % 256) as u8).collect();
            for _ in 0..(file_size / 1024) {
                file.write_all(&pattern).expect("Failed to write");
            }
        }

        // Upload large file
        let start = std::time::Instant::now();
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/large.bin", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        let upload_time = start.elapsed();

        assert!(
            output.status.success(),
            "Failed to upload large file: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        println!("Uploaded {} bytes in {:?}", file_size, upload_time);

        // Verify size with stat
        let output = run_rc(
            &["stat", &format!("test/{}/large.bin", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to stat large file");

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        let size = json["size_bytes"].as_i64().unwrap_or(0);
        assert_eq!(
            size, file_size as i64,
            "File size mismatch: expected {}, got {}",
            file_size, size
        );

        // Download and verify
        let download_file = tempfile::Builder::new()
            .suffix(".bin")
            .tempfile()
            .expect("Failed to create download file");

        let output = run_rc(
            &[
                "cp",
                &format!("test/{}/large.bin", bucket_name),
                download_file.path().to_str().unwrap(),
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to download large file: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify downloaded file size
        let downloaded_size = std::fs::metadata(download_file.path())
            .expect("Failed to get metadata")
            .len();
        assert_eq!(
            downloaded_size, file_size as u64,
            "Downloaded file size mismatch"
        );

        // Verify content by checking first and last bytes
        let downloaded_content =
            std::fs::read(download_file.path()).expect("Failed to read downloaded file");
        assert_eq!(
            downloaded_content.len(),
            file_size,
            "Content length mismatch"
        );

        // Check pattern integrity (first 1024 bytes should match our pattern)
        let pattern: Vec<u8> = (0..1024).map(|i| (i % 256) as u8).collect();
        assert_eq!(
            &downloaded_content[0..1024],
            &pattern[..],
            "Content pattern mismatch at start"
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_copy_object_between_paths() {
        let (config_dir, bucket_name) = match setup_with_alias("copy") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create test file
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "copy test content").expect("Failed to write");

        // Upload original
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/original.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to upload original");

        // Copy within S3
        let output = run_rc(
            &[
                "cp",
                &format!("test/{}/original.txt", bucket_name),
                &format!("test/{}/copied.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to copy: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify both exist
        let output = run_rc(
            &["ls", &format!("test/{}/", bucket_name), "--json"],
            config_dir.path(),
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("original.txt"), "Original file missing");
        assert!(stdout.contains("copied.txt"), "Copied file missing");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_move_object() {
        let (config_dir, bucket_name) = match setup_with_alias("move") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create and upload test file
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "move test content").expect("Failed to write");

        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/source.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to upload");

        // Move within S3
        let output = run_rc(
            &[
                "mv",
                &format!("test/{}/source.txt", bucket_name),
                &format!("test/{}/dest.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to move: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify source is gone and dest exists
        let output = run_rc(
            &["ls", &format!("test/{}/", bucket_name), "--json"],
            config_dir.path(),
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("source.txt"), "Source file should be gone");
        assert!(stdout.contains("dest.txt"), "Dest file should exist");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_move_recursive_prefix_s3_to_s3() {
        let (config_dir, bucket_name) = match setup_with_alias("mvrec") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let source_files = ["src/dir/a.txt", "src/dir/sub/b.txt"];
        for key in &source_files {
            let tmp = tempfile::NamedTempFile::new().expect("Failed to create temp file");
            std::fs::write(tmp.path(), format!("content for {}", key)).expect("Failed to write");
            let output = run_rc(
                &[
                    "cp",
                    tmp.path().to_str().unwrap(),
                    &format!("test/{}/{}", bucket_name, key),
                ],
                config_dir.path(),
            );
            assert!(output.status.success(), "Failed to upload {}", key);
        }

        let output = run_rc(
            &[
                "mv",
                "--recursive",
                "--continue-on-error",
                &format!("test/{}/src/", bucket_name),
                &format!("test/{}/dst/", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to recursive move: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["status"], "success");
        assert_eq!(json["errors"], 0);
        assert_eq!(json["moved"], 2);

        let output = run_rc(
            &[
                "ls",
                "--recursive",
                &format!("test/{}/", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to list bucket after recursive move"
        );
        let listing = String::from_utf8_lossy(&output.stdout);
        assert!(
            listing.contains("dst/dir/a.txt"),
            "Moved object dst/dir/a.txt not found"
        );
        assert!(
            listing.contains("dst/dir/sub/b.txt"),
            "Moved object dst/dir/sub/b.txt not found"
        );
        assert!(
            !listing.contains("src/dir/a.txt"),
            "Source object src/dir/a.txt should be removed"
        );
        assert!(
            !listing.contains("src/dir/sub/b.txt"),
            "Source object src/dir/sub/b.txt should be removed"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_delete_object() {
        let (config_dir, bucket_name) = match setup_with_alias("delete") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create and upload test file
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "delete test content").expect("Failed to write");

        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/to-delete.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to upload");

        // Delete object
        let output = run_rc(
            &[
                "rm",
                &format!("test/{}/to-delete.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to delete: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify it's gone
        let output = run_rc(
            &[
                "stat",
                &format!("test/{}/to-delete.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            !output.status.success(),
            "File should not exist after delete"
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod listing_operations {
    use super::*;

    #[test]
    fn test_list_objects_with_prefix() {
        let (config_dir, bucket_name) = match setup_with_alias("list") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create multiple files with different prefixes
        let files = ["dir1/file1.txt", "dir1/file2.txt", "dir2/file3.txt"];
        for file in &files {
            let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
            std::fs::write(temp_file.path(), format!("content for {}", file))
                .expect("Failed to write");

            let output = run_rc(
                &[
                    "cp",
                    temp_file.path().to_str().unwrap(),
                    &format!("test/{}/{}", bucket_name, file),
                ],
                config_dir.path(),
            );
            assert!(output.status.success(), "Failed to upload {}", file);
        }

        // List all
        let output = run_rc(
            &["ls", &format!("test/{}/", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to list all");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("dir1/"), "dir1 prefix missing");
        assert!(stdout.contains("dir2/"), "dir2 prefix missing");

        // List with prefix
        let output = run_rc(
            &["ls", &format!("test/{}/dir1/", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to list with prefix");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("file1.txt"), "file1 missing");
        assert!(stdout.contains("file2.txt"), "file2 missing");
        assert!(!stdout.contains("file3.txt"), "file3 should not be in dir1");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_recursive_listing() {
        let (config_dir, bucket_name) = match setup_with_alias("recursive") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create nested structure
        let files = ["a/b/c/deep.txt", "a/b/mid.txt", "a/shallow.txt", "top.txt"];
        for file in &files {
            let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
            std::fs::write(temp_file.path(), format!("content for {}", file))
                .expect("Failed to write");

            let output = run_rc(
                &[
                    "cp",
                    temp_file.path().to_str().unwrap(),
                    &format!("test/{}/{}", bucket_name, file),
                ],
                config_dir.path(),
            );
            assert!(output.status.success(), "Failed to upload {}", file);
        }

        // Recursive list
        let output = run_rc(
            &[
                "ls",
                &format!("test/{}/", bucket_name),
                "--recursive",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to recursive list");
        let stdout = String::from_utf8_lossy(&output.stdout);

        // All files should appear
        for file in &files {
            assert!(
                stdout.contains(file),
                "File {} missing in recursive listing",
                file
            );
        }

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod admin_operations {
    use super::*;

    #[test]
    fn test_admin_requires_management_endpoint_for_s3_only_alias() {
        let config = match get_test_config() {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };
        let config_dir = tempfile::tempdir().expect("Failed to create temp dir");

        let args = s3_only_alias_set_args("s3only", &config);
        let args = args.iter().map(String::as_str).collect::<Vec<_>>();
        let set_output = run_rc(&args, config_dir.path());
        assert!(
            set_output.status.success(),
            "Failed to configure S3-only alias: {}",
            String::from_utf8_lossy(&set_output.stderr)
        );

        let mut s3_ready = false;
        for _ in 0..30 {
            let ls_output = run_rc(&["ls", "s3only/", "--json"], config_dir.path());
            if ls_output.status.success() {
                s3_ready = true;
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        assert!(s3_ready, "S3-only alias did not become ready in time");

        let mut cmd = Command::new(rc_binary());
        cmd.args(["admin", "info", "cluster", "s3only", "--json"]);
        for (key, value) in setup_test_env(config_dir.path()) {
            cmd.env(key, value);
        }
        cmd.env_remove("RC_ADMIN_ENDPOINT_s3only");
        let output = cmd.output().expect("Failed to execute rc admin command");

        assert!(
            !output.status.success(),
            "Admin command must fail closed for an S3-only alias without --admin-endpoint; stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            combined.contains("management endpoint"),
            "Expected management-endpoint guidance in output: {combined}"
        );
        assert!(
            combined.contains("--admin-endpoint"),
            "Expected --admin-endpoint guidance in output: {combined}"
        );
        assert!(
            combined.contains("RC_ADMIN_ENDPOINT_s3only"),
            "Expected RC_ADMIN_ENDPOINT_s3only guidance in output: {combined}"
        );
    }

    #[test]
    fn test_admin_info_cluster() {
        let config_dir = match setup_alias_only() {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let output = run_rc(
            &["admin", "info", "cluster", "test", "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to run admin info cluster: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert!(json.get("mode").is_some(), "Expected mode in output");
        assert!(
            json.get("deploymentId").is_some(),
            "Expected deploymentId in output"
        );
    }

    #[test]
    fn test_admin_info_server() {
        let config_dir = match setup_alias_only() {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let output = run_rc(
            &["admin", "info", "server", "test", "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to run admin info server: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert!(json.get("servers").is_some(), "Expected servers in output");
    }

    #[test]
    fn test_admin_info_disk() {
        let config_dir = match setup_alias_only() {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let output = run_rc(
            &["admin", "info", "disk", "test", "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to run admin info disk: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert!(json.get("disks").is_some(), "Expected disks in output");
    }

    #[test]
    fn test_admin_heal_status() {
        let config_dir = match setup_alias_only() {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let output = run_rc(
            &["admin", "heal", "status", "test", "--json"],
            config_dir.path(),
        );

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let combined = format!("{stdout}{stderr}");
            if combined.contains("NotImplemented") || combined.contains("Not Implemented") {
                eprintln!("Skipping: heal status not supported by backend");
                return;
            }
            panic!("Failed to run admin heal status: {stderr}");
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert!(json.get("healId").is_some(), "Expected healId in output");
        assert!(json.get("healing").is_some(), "Expected healing in output");
    }
}

mod error_handling {
    use super::*;

    #[test]
    fn test_not_found_error() {
        let (config_dir, bucket_name) = match setup_with_alias("notfound") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Try to stat non-existent object
        let output = run_rc(
            &[
                "stat",
                &format!("test/{}/nonexistent.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            !output.status.success(),
            "Should fail for non-existent object"
        );

        // Exit code should be 5 (NOT_FOUND) or 3 (NETWORK_ERROR)
        let exit_code = output.status.code().unwrap_or(-1);
        assert!(
            exit_code == 5 || exit_code == 3,
            "Expected exit code 5 (NOT_FOUND) or 3 (NETWORK_ERROR), got {}",
            exit_code
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_bucket_not_found() {
        let (endpoint, access_key, secret_key) = match get_test_config() {
            Some(c) => c,
            None => panic!("S3 integration test setup failed"),
        };

        let config_dir = tempfile::tempdir().expect("Failed to create temp dir");

        // Set up alias
        let output = run_rc(
            &[
                "alias",
                "set",
                "test",
                &endpoint,
                &access_key,
                &secret_key,
                "--bucket-lookup",
                "path",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to set alias");

        // Try to delete non-existent bucket
        let output = run_rc(
            &["rb", "test/nonexistent-bucket-xyz123", "--json"],
            config_dir.path(),
        );
        assert!(
            !output.status.success(),
            "Should fail for non-existent bucket"
        );
    }
}

mod presigned_urls {
    use super::*;

    #[test]
    fn test_generate_presigned_url() {
        let (config_dir, bucket_name) = match setup_with_alias("presign") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Upload a test file first
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "presign test content").expect("Failed to write");

        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/presign.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to upload");

        // Generate presigned URL
        let output = run_rc(
            &[
                "share",
                &format!("test/{}/presign.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to generate presigned URL: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("http"), "URL should contain http");
        assert!(
            stdout.contains("presign.txt"),
            "URL should contain filename"
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod multipart_operations {
    use super::*;
    use rc_core::{
        Alias, MultipartCopyCancellation, MultipartCopyOptions, ObjectStore, RemotePath,
        S3_MULTIPART_COPY_MIN_PART_SIZE,
    };
    use rc_s3::S3Client;
    use std::io::Write;

    #[test]
    fn test_multipart_upload_exact_boundary() {
        // Test file that is exactly on part size boundary (10 MiB)
        let (config_dir, bucket_name) = match setup_with_alias("mpboundary") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create file exactly 10 MiB (2 parts at 5 MiB minimum)
        let file_size = 10 * 1024 * 1024;
        let temp_file = tempfile::Builder::new()
            .suffix(".bin")
            .tempfile()
            .expect("Failed to create temp file");

        {
            let mut file = std::fs::File::create(temp_file.path()).expect("Failed to create file");
            let pattern: Vec<u8> = vec![0xAB; 4096];
            for _ in 0..(file_size / 4096) {
                file.write_all(&pattern).expect("Failed to write");
            }
        }

        // Upload
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/boundary.bin", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to upload boundary file: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify size
        let output = run_rc(
            &[
                "stat",
                &format!("test/{}/boundary.bin", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to stat");

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON");
        let size = json["size_bytes"].as_i64().unwrap_or(0);
        assert_eq!(size, file_size as i64, "File size mismatch");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_multipart_upload_small_last_part() {
        // Test file with small last part (10 MiB + 1 byte)
        let (config_dir, bucket_name) = match setup_with_alias("mplastpart") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create file 10 MiB + 1 byte
        let file_size = 10 * 1024 * 1024 + 1;
        let temp_file = tempfile::Builder::new()
            .suffix(".bin")
            .tempfile()
            .expect("Failed to create temp file");

        {
            let mut file = std::fs::File::create(temp_file.path()).expect("Failed to create file");
            let pattern: Vec<u8> = vec![0xCD; 4096];
            for _ in 0..(file_size / 4096) {
                file.write_all(&pattern).expect("Failed to write");
            }
            // Write remaining bytes
            file.write_all(&[0xCD]).expect("Failed to write last byte");
        }

        // Upload
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/lastpart.bin", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to upload: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify size
        let output = run_rc(
            &[
                "stat",
                &format!("test/{}/lastpart.bin", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to stat");

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON");
        let size = json["size_bytes"].as_i64().unwrap_or(0);
        assert_eq!(size, file_size as i64, "File size mismatch");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_multipart_server_side_copy_direct_primitive() {
        let (endpoint, access_key, secret_key) = match get_test_config() {
            Some(config) => config,
            None => panic!("S3 integration test setup failed"),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build multipart copy test runtime");

        runtime.block_on(async {
            let bucket = format!("test-multipart-copy-{}", uuid_suffix());
            let source = RemotePath::new("test", &bucket, "source.bin");
            let destination = RemotePath::new("test", &bucket, "destination.bin");
            let mut alias = Alias::new("test", endpoint, access_key, secret_key);
            alias.bucket_lookup = "path".to_string();
            apply_test_tls(&mut alias);
            let client = S3Client::new(alias).await.expect("create direct S3 client");
            client
                .create_bucket(&bucket)
                .await
                .expect("create multipart copy bucket");

            let source_size = S3_MULTIPART_COPY_MIN_PART_SIZE + 1;
            let source_data = (0..source_size)
                .map(|index| (index % 251) as u8)
                .collect::<Vec<_>>();
            client
                .put_object(
                    &source,
                    source_data.clone(),
                    Some("application/octet-stream"),
                    None,
                )
                .await
                .expect("upload multipart copy source");
            let source_info = client
                .head_object(&source)
                .await
                .expect("head multipart copy source");
            let source_etag = source_info
                .etag
                .as_deref()
                .expect("source ETag")
                .to_string();
            let mut options = MultipartCopyOptions::new(source_size, source_etag)
                .expect("multipart copy options");
            options.preferred_part_size = Some(S3_MULTIPART_COPY_MIN_PART_SIZE);
            options.content_type = source_info.content_type.clone();
            options.metadata = source_info.metadata.unwrap_or_default();

            let copy = client
                .multipart_copy(
                    &source,
                    &destination,
                    &options,
                    &MultipartCopyCancellation::new(),
                    None,
                    &|_| {},
                )
                .await
                .expect("multipart server-side copy");
            let destination_info = client
                .head_object(&destination)
                .await
                .expect("head multipart copy destination");
            let destination_data = client
                .get_object(&destination)
                .await
                .expect("download multipart copy destination");

            let _ = client.delete_object(&destination).await;
            let _ = client.delete_object(&source).await;
            let _ = client.delete_bucket(&bucket).await;

            assert!(copy.part_count > 1);
            assert_eq!(copy.bytes_copied, source_size);
            assert_eq!(destination_info.size_bytes, Some(source_size as i64));
            assert_eq!(
                destination_info.content_type.as_deref(),
                Some("application/octet-stream")
            );
            assert_eq!(destination_data, source_data);
        });
    }
}

mod recursive_operations {
    use super::*;

    #[test]
    fn test_recursive_delete() {
        let (config_dir, bucket_name) = match setup_with_alias("recdel") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create nested structure
        let files = [
            "to-delete/a/1.txt",
            "to-delete/a/2.txt",
            "to-delete/b/3.txt",
            "keep/4.txt",
        ];

        for file in &files {
            let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
            std::fs::write(temp_file.path(), format!("content for {}", file))
                .expect("Failed to write");

            let output = run_rc(
                &[
                    "cp",
                    temp_file.path().to_str().unwrap(),
                    &format!("test/{}/{}", bucket_name, file),
                ],
                config_dir.path(),
            );
            assert!(output.status.success(), "Failed to upload {}", file);
        }

        // Recursive delete of to-delete/
        let output = run_rc(
            &[
                "rm",
                "--recursive",
                "--force",
                &format!("test/{}/to-delete/", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to recursive delete: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify to-delete is gone but keep remains
        let output = run_rc(
            &[
                "ls",
                &format!("test/{}/", bucket_name),
                "--recursive",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to list");
        let stdout = String::from_utf8_lossy(&output.stdout);

        assert!(!stdout.contains("to-delete"), "to-delete should be gone");
        assert!(stdout.contains("keep/4.txt"), "keep/4.txt should remain");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_recursive_copy() {
        let (config_dir, bucket_name) = match setup_with_alias("reccopy") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create source structure
        let files = ["src/a.txt", "src/b.txt", "src/sub/c.txt"];

        for file in &files {
            let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
            std::fs::write(temp_file.path(), format!("content for {}", file))
                .expect("Failed to write");

            let output = run_rc(
                &[
                    "cp",
                    temp_file.path().to_str().unwrap(),
                    &format!("test/{}/{}", bucket_name, file),
                ],
                config_dir.path(),
            );
            assert!(output.status.success(), "Failed to upload {}", file);
        }

        // Copy src/ to dst/ through the recursive same-endpoint planner.
        let output = run_rc(
            &[
                "cp",
                "--recursive",
                &format!("test/{}/src/", bucket_name),
                &format!("test/{}/dst/", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to recursively copy remote prefix: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify both src and dst exist
        let output = run_rc(
            &[
                "ls",
                &format!("test/{}/", bucket_name),
                "--recursive",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to list");
        let stdout = String::from_utf8_lossy(&output.stdout);

        // Source should still exist
        assert!(stdout.contains("src/a.txt"), "src/a.txt should exist");
        // Destination should have copies
        assert!(stdout.contains("dst/a.txt"), "dst/a.txt should exist");
        assert!(
            stdout.contains("dst/sub/c.txt"),
            "dst/sub/c.txt should exist"
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_recursive_download_prefix_keeps_paths_under_destination() {
        let (config_dir, bucket_name) = match setup_with_alias("cpdownloadprefix") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let source_key = "src/dir/a.txt";
        let source_content = "download prefix content";
        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file.path(), source_content).expect("Failed to write source file");

        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/{}", bucket_name, source_key),
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to upload source object: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let download_dir = tempfile::tempdir().expect("Failed to create download dir");
        let output = run_rc(
            &[
                "cp",
                "--recursive",
                &format!("test/{}/src/", bucket_name),
                download_dir.path().to_str().unwrap(),
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to download prefix: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let downloaded_path = download_dir.path().join("dir").join("a.txt");
        let downloaded_content =
            std::fs::read_to_string(&downloaded_path).expect("downloaded object should exist");
        assert_eq!(downloaded_content, source_content);

        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod concurrent_operations {
    use super::*;

    #[test]
    fn test_concurrent_uploads() {
        let (config_dir, bucket_name) = match setup_with_alias("concurrent") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create multiple test files
        let mut temp_files = Vec::new();
        for i in 0..5 {
            let temp_file = tempfile::Builder::new()
                .suffix(".txt")
                .tempfile()
                .expect("Failed to create temp file");
            std::fs::write(
                temp_file.path(),
                format!("File {} content with some data", i),
            )
            .expect("Failed to write");
            temp_files.push(temp_file);
        }

        // Upload all files sequentially (testing robustness of sequential uploads)
        for (i, temp_file) in temp_files.iter().enumerate() {
            let output = run_rc(
                &[
                    "cp",
                    temp_file.path().to_str().unwrap(),
                    &format!("test/{}/file{}.txt", bucket_name, i),
                ],
                config_dir.path(),
            );
            assert!(
                output.status.success(),
                "Failed to upload file{}: {}",
                i,
                String::from_utf8_lossy(&output.stderr)
            );
        }

        // Verify all files exist
        let output = run_rc(
            &["ls", &format!("test/{}/", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to list");
        let stdout = String::from_utf8_lossy(&output.stdout);

        for i in 0..5 {
            assert!(
                stdout.contains(&format!("file{}.txt", i)),
                "file{}.txt missing",
                i
            );
        }

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod edge_cases {
    use super::*;

    #[test]
    fn test_special_characters_in_key() {
        let (config_dir, bucket_name) = match setup_with_alias("special") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create test file with special characters in name
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "special character test").expect("Failed to write");

        // Test with spaces and unicode (not all S3 implementations support unicode well)
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/file with spaces.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to upload file with spaces: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify it exists
        let output = run_rc(
            &[
                "stat",
                &format!("test/{}/file with spaces.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to stat file with spaces: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_empty_file_upload() {
        let (config_dir, bucket_name) = match setup_with_alias("empty") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create empty file
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "").expect("Failed to write empty file");

        // Upload empty file
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/empty.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to upload empty file: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify size is 0
        let output = run_rc(
            &["stat", &format!("test/{}/empty.txt", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to stat empty file");

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON");
        let size = json["size_bytes"].as_i64().unwrap_or(-1);
        assert_eq!(size, 0, "Empty file should have size 0");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_deep_nested_path() {
        let (config_dir, bucket_name) = match setup_with_alias("deep") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create test file
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "deep nested content").expect("Failed to write");

        // Upload to deeply nested path
        let deep_path = "a/b/c/d/e/f/g/h/i/j/deep.txt";
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/{}", bucket_name, deep_path),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to upload to deep path: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify it exists
        let output = run_rc(
            &[
                "stat",
                &format!("test/{}/{}", bucket_name, deep_path),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to stat deep path: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod content_operations {
    use super::*;

    #[test]
    fn test_cat_object() {
        let (config_dir, bucket_name) = match setup_with_alias("cat") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create test file with known content
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        let test_content = "Line 1\nLine 2\nLine 3\nLine 4\nLine 5\n";
        std::fs::write(temp_file.path(), test_content).expect("Failed to write");

        // Upload file
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/cat-test.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to upload");

        // Test cat command
        let output = run_rc(
            &["cat", &format!("test/{}/cat-test.txt", bucket_name)],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to cat: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout, test_content, "Cat output doesn't match");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_head_object() {
        let (config_dir, bucket_name) = match setup_with_alias("head") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create test file with multiple lines
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        let test_content =
            "Line 1\nLine 2\nLine 3\nLine 4\nLine 5\nLine 6\nLine 7\nLine 8\nLine 9\nLine 10\n";
        std::fs::write(temp_file.path(), test_content).expect("Failed to write");

        // Upload file
        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/head-test.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to upload");

        // Test head command with default (10 lines)
        let output = run_rc(
            &["head", &format!("test/{}/head-test.txt", bucket_name)],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to head: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("Line 1"), "Should contain Line 1");
        assert!(stdout.contains("Line 10"), "Should contain Line 10");

        // Test head with -n 3
        let output = run_rc(
            &[
                "head",
                "-n",
                "3",
                &format!("test/{}/head-test.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to head with -n");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("Line 1"), "Should contain Line 1");
        assert!(stdout.contains("Line 3"), "Should contain Line 3");
        assert!(!stdout.contains("Line 4"), "Should not contain Line 4");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_pipe_to_object() {
        let (config_dir, bucket_name) = match setup_with_alias("pipe") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let test_content = "Piped content from stdin";

        // Test pipe command - use echo and pipe to rc
        let mut cmd = std::process::Command::new(rc_binary());
        cmd.args(["pipe", &format!("test/{}/piped.txt", bucket_name)]);

        for (key, value) in setup_test_env(config_dir.path()) {
            cmd.env(key, value);
        }

        cmd.stdin(std::process::Stdio::piped());
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());

        let mut child = cmd.spawn().expect("Failed to spawn");
        {
            use std::io::Write;
            let stdin = child.stdin.as_mut().expect("Failed to open stdin");
            stdin
                .write_all(test_content.as_bytes())
                .expect("Failed to write to stdin");
        }

        let output = child.wait_with_output().expect("Failed to wait");
        assert!(
            output.status.success(),
            "Failed to pipe: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify with cat
        let output = run_rc(
            &["cat", &format!("test/{}/piped.txt", bucket_name)],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to cat piped file");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout, test_content, "Piped content doesn't match");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod find_operations {
    use super::*;

    #[test]
    fn test_find_by_name() {
        let (config_dir, bucket_name) = match setup_with_alias("find") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create test files
        let files = [
            "documents/report.txt",
            "documents/summary.txt",
            "images/photo.jpg",
            "images/logo.png",
            "data/report.csv",
        ];

        for file in &files {
            let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
            std::fs::write(temp_file.path(), format!("content for {}", file))
                .expect("Failed to write");

            let output = run_rc(
                &[
                    "cp",
                    temp_file.path().to_str().unwrap(),
                    &format!("test/{}/{}", bucket_name, file),
                ],
                config_dir.path(),
            );
            assert!(output.status.success(), "Failed to upload {}", file);
        }

        // Find by name pattern
        let output = run_rc(
            &[
                "find",
                &format!("test/{}/", bucket_name),
                "--name",
                "*.txt",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to find: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("report.txt"), "Should find report.txt");
        assert!(stdout.contains("summary.txt"), "Should find summary.txt");
        assert!(!stdout.contains("photo.jpg"), "Should not find photo.jpg");

        // Find files in images directory by searching with prefix
        let output = run_rc(
            &["find", &format!("test/{}/images/", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to find in images path: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("photo.jpg"), "Should find photo.jpg");
        assert!(stdout.contains("logo.png"), "Should find logo.png");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_find_by_size() {
        let (config_dir, bucket_name) = match setup_with_alias("findsize") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create files of different sizes
        let small_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(small_file.path(), "small").expect("Failed to write"); // 5 bytes

        let large_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        let large_content = "x".repeat(10000); // 10KB
        std::fs::write(large_file.path(), &large_content).expect("Failed to write");

        // Upload files
        let output = run_rc(
            &[
                "cp",
                small_file.path().to_str().unwrap(),
                &format!("test/{}/small.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to upload small file");

        let output = run_rc(
            &[
                "cp",
                large_file.path().to_str().unwrap(),
                &format!("test/{}/large.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to upload large file");

        // Find files larger than 1KB
        let output = run_rc(
            &[
                "find",
                &format!("test/{}/", bucket_name),
                "--larger",
                "1K",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to find by size");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("large.txt"), "Should find large.txt");
        assert!(!stdout.contains("small.txt"), "Should not find small.txt");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod diff_operations {
    use super::*;

    #[test]
    fn test_diff_buckets() {
        let (config_dir, bucket_name) = match setup_with_alias("diff") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create second bucket for comparison
        let bucket_name2 = format!("{}-diff", bucket_name);
        let output = run_rc(
            &["mb", &format!("test/{}", bucket_name2)],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to create second bucket");

        // Create files in first bucket
        let temp_file1 = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file1.path(), "content1").expect("Failed to write");

        let temp_file2 = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file2.path(), "content2").expect("Failed to write");

        // Upload to first bucket
        run_rc(
            &[
                "cp",
                temp_file1.path().to_str().unwrap(),
                &format!("test/{}/file1.txt", bucket_name),
            ],
            config_dir.path(),
        );
        run_rc(
            &[
                "cp",
                temp_file2.path().to_str().unwrap(),
                &format!("test/{}/file2.txt", bucket_name),
            ],
            config_dir.path(),
        );

        // Upload only file1 to second bucket
        run_rc(
            &[
                "cp",
                temp_file1.path().to_str().unwrap(),
                &format!("test/{}/file1.txt", bucket_name2),
            ],
            config_dir.path(),
        );

        // Run diff
        // Note: diff command returns non-zero exit code when differences are found
        // (similar to Unix diff behavior), so we check stdout instead of exit code
        let output = run_rc(
            &[
                "diff",
                &format!("test/{}/", bucket_name),
                &format!("test/{}/", bucket_name2),
                "--json",
            ],
            config_dir.path(),
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        // Check that diff ran and produced output (not a hard error)
        assert!(
            !stdout.is_empty() || stderr.is_empty(),
            "Diff should produce output or succeed silently, stderr: {}",
            stderr
        );

        // file2.txt should be in the diff as it's only in first bucket
        assert!(
            stdout.contains("file2.txt"),
            "Should show file2.txt as different, stdout: {}, stderr: {}",
            stdout,
            stderr
        );

        // Cleanup both buckets
        cleanup_bucket(config_dir.path(), &bucket_name);
        cleanup_bucket(config_dir.path(), &bucket_name2);
    }
}

mod mirror_operations {
    use super::*;

    fn upload_text_object(config_dir: &std::path::Path, bucket: &str, key: &str, content: &str) {
        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file.path(), content).expect("Failed to write test object");
        let source = temp_file
            .path()
            .to_str()
            .expect("Temp file path is valid UTF-8");
        let output = run_rc(&["cp", source, &format!("test/{bucket}/{key}")], config_dir);
        assert!(
            output.status.success(),
            "Failed to upload {key}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn test_mirror_between_buckets() {
        let (config_dir, bucket_name) = match setup_with_alias("mirror") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create a second bucket for mirroring destination
        let bucket_name2 = format!("{}-dest", bucket_name);
        let output = run_rc(
            &["mb", &format!("test/{}", bucket_name2)],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to create destination bucket: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Upload files to source bucket
        let files = ["file1.txt", "file2.txt", "subdir/file3.txt"];
        for file in &files {
            let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
            std::fs::write(temp_file.path(), format!("content for {}", file))
                .expect("Failed to write");

            let output = run_rc(
                &[
                    "cp",
                    temp_file.path().to_str().unwrap(),
                    &format!("test/{}/source/{}", bucket_name, file),
                ],
                config_dir.path(),
            );
            assert!(output.status.success(), "Failed to upload {}", file);
        }

        // Mirror S3 to S3
        let output = run_rc(
            &[
                "mirror",
                &format!("test/{}/source/", bucket_name),
                &format!("test/{}/", bucket_name2),
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to mirror; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify all files exist in destination
        let output = run_rc(
            &[
                "ls",
                &format!("test/{}/", bucket_name2),
                "--recursive",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to list mirrored files");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("file1.txt"), "file1.txt should exist");
        assert!(stdout.contains("file2.txt"), "file2.txt should exist");
        assert!(
            stdout.contains("subdir/file3.txt") || stdout.contains("file3.txt"),
            "file3.txt should exist"
        );

        // Cleanup both buckets
        cleanup_bucket(config_dir.path(), &bucket_name);
        cleanup_bucket(config_dir.path(), &bucket_name2);
    }

    #[test]
    fn test_mirror_preserves_content_type() {
        let (config_dir, bucket_name) = match setup_with_alias("mirrorcontenttype") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let target_bucket = format!("{}-dest", bucket_name);
        let output = run_rc(
            &["mb", &format!("test/{}", target_bucket)],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to create destination bucket: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file.path(), b"not-a-real-jpeg").expect("Failed to write test file");

        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/source/photo.bin", bucket_name),
                "--content-type",
                "image/jpeg",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to upload source object: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let output = run_rc(
            &[
                "mirror",
                &format!("test/{}/source/", bucket_name),
                &format!("test/{}/", target_bucket),
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to mirror objects; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );

        let output = run_rc(
            &[
                "stat",
                &format!("test/{}/photo.bin", target_bucket),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to stat mirrored object: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["content_type"], "image/jpeg");

        cleanup_bucket(config_dir.path(), &bucket_name);
        cleanup_bucket(config_dir.path(), &target_bucket);
    }

    #[test]
    fn test_mirror_local_tree_to_rustfs() {
        let (config_dir, bucket_name) = match setup_with_alias("mirrorlocalremote") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };
        let source = tempfile::tempdir().expect("Failed to create local source");
        std::fs::create_dir(source.path().join("nested")).expect("Failed to create nested source");
        std::fs::write(source.path().join("root.txt"), b"root-data")
            .expect("Failed to write root source");
        std::fs::write(source.path().join("nested/file.txt"), b"nested-data")
            .expect("Failed to write nested source");

        let output = run_rc(
            &[
                "mirror",
                source.path().to_str().expect("Source path is UTF-8"),
                &format!("test/{}/local-mirror/", bucket_name),
                "--summary",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to mirror local tree; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let payload: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("Invalid mirror JSON output");
        assert_eq!(payload["copied"], 2);
        assert_eq!(payload["errors"], 0);

        let output = run_rc(
            &[
                "cat",
                &format!("test/{}/local-mirror/nested/file.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to read mirrored object");
        assert_eq!(output.stdout, b"nested-data");

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_mirror_rustfs_tree_to_new_local_root() {
        let (config_dir, bucket_name) = match setup_with_alias("mirrorremotelocal") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };
        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "remote-source/root.txt",
            "root-data",
        );
        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "remote-source/nested/file.txt",
            "nested-data",
        );
        let target_parent = tempfile::tempdir().expect("Failed to create target parent");
        let target = target_parent.path().join("new/deep/restore");

        let output = run_rc(
            &[
                "mirror",
                &format!("test/{}/remote-source/", bucket_name),
                target.to_str().expect("Target path is UTF-8"),
                "--summary",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to mirror RustFS tree locally: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let payload: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("Invalid mirror JSON output");
        assert_eq!(payload["copied"], 2);
        assert_eq!(payload["errors"], 0);
        assert_eq!(
            std::fs::read(target.join("root.txt")).expect("Read local root object"),
            b"root-data"
        );
        assert_eq!(
            std::fs::read(target.join("nested/file.txt")).expect("Read nested local object"),
            b"nested-data"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod tree_operations {
    use super::*;

    #[test]
    fn test_tree_display() {
        let (config_dir, bucket_name) = match setup_with_alias("tree") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create nested structure
        let files = [
            "root.txt",
            "dir1/file1.txt",
            "dir1/file2.txt",
            "dir1/subdir/deep.txt",
            "dir2/file3.txt",
        ];

        for file in &files {
            let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
            std::fs::write(temp_file.path(), format!("content for {}", file))
                .expect("Failed to write");

            let output = run_rc(
                &[
                    "cp",
                    temp_file.path().to_str().unwrap(),
                    &format!("test/{}/{}", bucket_name, file),
                ],
                config_dir.path(),
            );
            assert!(output.status.success(), "Failed to upload {}", file);
        }

        // Run tree command
        let output = run_rc(
            &["tree", &format!("test/{}/", bucket_name)],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to tree: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        // Tree output should show directory structure
        assert!(stdout.contains("dir1"), "Should show dir1");
        assert!(stdout.contains("dir2"), "Should show dir2");
        assert!(stdout.contains("root.txt"), "Should show root.txt");

        // Test with --json
        let output = run_rc(
            &["tree", &format!("test/{}/", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to tree with --json");

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod version_operations {
    use super::*;

    #[test]
    fn test_bucket_versioning() {
        let (config_dir, bucket_name) = match setup_with_alias("version") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Get versioning status
        let output = run_rc(
            &[
                "version",
                "info",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        // This may fail if versioning is not supported, which is OK
        if !output.status.success() {
            eprintln!(
                "Versioning not supported: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            cleanup_bucket(config_dir.path(), &bucket_name);
            return;
        }

        // Try to enable versioning
        let output = run_rc(
            &[
                "version",
                "enable",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );

        if !output.status.success() {
            eprintln!(
                "Enable versioning not supported: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            cleanup_bucket(config_dir.path(), &bucket_name);
            return;
        }

        // Verify versioning is enabled
        let output = run_rc(
            &[
                "version",
                "info",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to get versioning info");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("Enabled") || stdout.contains("enabled"),
            "Versioning should be enabled"
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_rm_purge_permanently_deletes_versioned_object() {
        let (config_dir, bucket_name) = match setup_with_alias("rmpurge") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let enable_output = run_rc(
            &[
                "version",
                "enable",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        if !enable_output.status.success() {
            eprintln!(
                "Enable versioning not supported: {}",
                String::from_utf8_lossy(&enable_output.stderr)
            );
            cleanup_bucket(config_dir.path(), &bucket_name);
            return;
        }

        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "versioned delete content").expect("Failed to write");

        let normal_key = "normal-delete.txt";
        let force_key = "force-delete.txt";
        let purge_key = "purge-delete.txt";

        let upload_output = run_rc(
            &[
                "cp",
                temp_file
                    .path()
                    .to_str()
                    .expect("Temp file path should be UTF-8"),
                &format!("test/{}/{}", bucket_name, normal_key),
            ],
            config_dir.path(),
        );
        assert!(
            upload_output.status.success(),
            "Failed to upload normal delete object: {}",
            String::from_utf8_lossy(&upload_output.stderr)
        );

        let delete_output = run_rc(
            &[
                "rm",
                &format!("test/{}/{}", bucket_name, normal_key),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            delete_output.status.success(),
            "Failed to delete versioned object: {}",
            String::from_utf8_lossy(&delete_output.stderr)
        );

        let normal_versions_output = run_rc(
            &[
                "version",
                "list",
                &format!("test/{}/{}", bucket_name, normal_key),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            normal_versions_output.status.success(),
            "Failed to list versions after normal rm: {}",
            String::from_utf8_lossy(&normal_versions_output.stderr)
        );

        let normal_stdout = String::from_utf8_lossy(&normal_versions_output.stdout);
        let normal_versions: serde_json::Value =
            serde_json::from_str(&normal_stdout).expect("Invalid JSON version list");
        let normal_versions = normal_versions
            .as_array()
            .expect("Version list should be a JSON array");
        assert_eq!(
            normal_versions.len(),
            2,
            "Expected one object version plus one delete marker after normal rm"
        );
        assert!(
            normal_versions.iter().any(|entry| {
                entry["is_delete_marker"].as_bool() == Some(true)
                    && entry["is_latest"].as_bool() == Some(true)
            }),
            "Expected latest version to be a delete marker after normal rm"
        );

        let force_upload_output = run_rc(
            &[
                "cp",
                temp_file
                    .path()
                    .to_str()
                    .expect("Temp file path should be UTF-8"),
                &format!("test/{}/{}", bucket_name, force_key),
            ],
            config_dir.path(),
        );
        assert!(
            force_upload_output.status.success(),
            "Failed to upload force delete object: {}",
            String::from_utf8_lossy(&force_upload_output.stderr)
        );

        let force_delete_output = run_rc(
            &[
                "rm",
                &format!("test/{}/{}", bucket_name, force_key),
                "--force",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            force_delete_output.status.success(),
            "Failed to force delete versioned object: {}",
            String::from_utf8_lossy(&force_delete_output.stderr)
        );

        let force_versions_output = run_rc(
            &[
                "version",
                "list",
                &format!("test/{}/{}", bucket_name, force_key),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            force_versions_output.status.success(),
            "Failed to list versions after force rm: {}",
            String::from_utf8_lossy(&force_versions_output.stderr)
        );

        let force_stdout = String::from_utf8_lossy(&force_versions_output.stdout);
        let force_versions: serde_json::Value =
            serde_json::from_str(&force_stdout).expect("Invalid JSON version list");
        let force_versions = force_versions
            .as_array()
            .expect("Version list should be a JSON array");
        assert_eq!(
            force_versions.len(),
            2,
            "Expected --force rm to keep the object version and create a delete marker"
        );
        assert!(
            force_versions.iter().any(|entry| {
                entry["is_delete_marker"].as_bool() == Some(true)
                    && entry["is_latest"].as_bool() == Some(true)
            }),
            "Expected latest version to be a delete marker after force rm"
        );

        let purge_upload_output = run_rc(
            &[
                "cp",
                temp_file
                    .path()
                    .to_str()
                    .expect("Temp file path should be UTF-8"),
                &format!("test/{}/{}", bucket_name, purge_key),
            ],
            config_dir.path(),
        );
        assert!(
            purge_upload_output.status.success(),
            "Failed to upload purge delete object: {}",
            String::from_utf8_lossy(&purge_upload_output.stderr)
        );

        let purge_delete_output = run_rc(
            &[
                "object",
                "remove",
                &format!("test/{}/{}", bucket_name, purge_key),
                "--purge",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            purge_delete_output.status.success(),
            "Failed to purge versioned object through object remove: {}",
            String::from_utf8_lossy(&purge_delete_output.stderr)
        );

        let purge_versions_output = run_rc(
            &[
                "version",
                "list",
                &format!("test/{}/{}", bucket_name, purge_key),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            purge_versions_output.status.success(),
            "Failed to list versions after purge rm: {}",
            String::from_utf8_lossy(&purge_versions_output.stderr)
        );

        let purge_stdout = String::from_utf8_lossy(&purge_versions_output.stdout);
        let purge_versions: serde_json::Value =
            serde_json::from_str(&purge_stdout).expect("Invalid JSON version list");
        let purge_versions = purge_versions
            .as_array()
            .expect("Version list should be a JSON array");
        assert!(
            purge_versions.is_empty(),
            "Expected purge rm to permanently remove all versions"
        );

        let normal_cleanup_output = run_rc(
            &[
                "rm",
                &format!("test/{}/{}", bucket_name, normal_key),
                "--purge",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            normal_cleanup_output.status.success(),
            "Failed to purge cleanup object: {}",
            String::from_utf8_lossy(&normal_cleanup_output.stderr)
        );

        let force_cleanup_output = run_rc(
            &[
                "rm",
                &format!("test/{}/{}", bucket_name, force_key),
                "--purge",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            force_cleanup_output.status.success(),
            "Failed to purge force cleanup object: {}",
            String::from_utf8_lossy(&force_cleanup_output.stderr)
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_ls_versions_lists_multiple_object_versions() {
        let (config_dir, bucket_name) = match setup_with_alias("lsversions") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let enable_output = run_rc(
            &[
                "version",
                "enable",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        if !enable_output.status.success() {
            eprintln!(
                "Enable versioning not supported: {}",
                String::from_utf8_lossy(&enable_output.stderr)
            );
            cleanup_bucket(config_dir.path(), &bucket_name);
            return;
        }

        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        let object_key = "multi-version.txt";

        std::fs::write(temp_file.path(), "first version").expect("Failed to write first version");
        let first_upload_output = run_rc(
            &[
                "cp",
                temp_file
                    .path()
                    .to_str()
                    .expect("Temp file path should be UTF-8"),
                &format!("test/{}/{}", bucket_name, object_key),
            ],
            config_dir.path(),
        );
        assert!(
            first_upload_output.status.success(),
            "Failed to upload first version: {}",
            String::from_utf8_lossy(&first_upload_output.stderr)
        );

        std::thread::sleep(Duration::from_secs(1));
        std::fs::write(temp_file.path(), "second version with more bytes")
            .expect("Failed to write second version");
        let second_upload_output = run_rc(
            &[
                "cp",
                temp_file
                    .path()
                    .to_str()
                    .expect("Temp file path should be UTF-8"),
                &format!("test/{}/{}", bucket_name, object_key),
            ],
            config_dir.path(),
        );
        assert!(
            second_upload_output.status.success(),
            "Failed to upload second version: {}",
            String::from_utf8_lossy(&second_upload_output.stderr)
        );

        let list_output = run_rc(
            &[
                "ls",
                &format!("test/{}/", bucket_name),
                "--versions",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            list_output.status.success(),
            "Failed to list versions through ls: {}",
            String::from_utf8_lossy(&list_output.stderr)
        );

        let stdout = String::from_utf8_lossy(&list_output.stdout);
        let payload: serde_json::Value =
            serde_json::from_str(&stdout).expect("Invalid JSON ls version output");
        let items = payload["items"]
            .as_array()
            .expect("ls version output should expose an items array");
        let matching_versions: Vec<&serde_json::Value> = items
            .iter()
            .filter(|entry| entry["key"].as_str() == Some(object_key))
            .collect();

        assert_eq!(
            matching_versions.len(),
            2,
            "Expected ls --versions to return both object versions"
        );
        assert!(
            matching_versions
                .iter()
                .any(|entry| entry["is_latest"].as_bool() == Some(true)),
            "Expected one listed version to be marked as latest"
        );
        assert!(
            matching_versions
                .iter()
                .all(|entry| entry["version_id"].as_str().is_some()),
            "Expected every listed version to carry a version_id"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_ls_versions_json_summary_reports_totals() {
        let (config_dir, bucket_name) = match setup_with_alias("lsversionssummary") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let enable_output = run_rc(
            &[
                "version",
                "enable",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        if !enable_output.status.success() {
            eprintln!(
                "Enable versioning not supported: {}",
                String::from_utf8_lossy(&enable_output.stderr)
            );
            cleanup_bucket(config_dir.path(), &bucket_name);
            return;
        }

        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        let object_key = "summary-version.txt";

        std::fs::write(temp_file.path(), "first version").expect("Failed to write first version");
        let first_upload_output = run_rc(
            &[
                "cp",
                temp_file
                    .path()
                    .to_str()
                    .expect("Temp file path should be UTF-8"),
                &format!("test/{}/{}", bucket_name, object_key),
            ],
            config_dir.path(),
        );
        assert!(
            first_upload_output.status.success(),
            "Failed to upload first version: {}",
            String::from_utf8_lossy(&first_upload_output.stderr)
        );

        std::thread::sleep(Duration::from_secs(1));
        std::fs::write(temp_file.path(), "second version with more bytes")
            .expect("Failed to write second version");
        let second_upload_output = run_rc(
            &[
                "cp",
                temp_file
                    .path()
                    .to_str()
                    .expect("Temp file path should be UTF-8"),
                &format!("test/{}/{}", bucket_name, object_key),
            ],
            config_dir.path(),
        );
        assert!(
            second_upload_output.status.success(),
            "Failed to upload second version: {}",
            String::from_utf8_lossy(&second_upload_output.stderr)
        );

        let list_output = run_rc(
            &[
                "ls",
                &format!("test/{}/", bucket_name),
                "--versions",
                "--summarize",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            list_output.status.success(),
            "Failed to list versions through ls --summarize: {}",
            String::from_utf8_lossy(&list_output.stderr)
        );

        let stdout = String::from_utf8_lossy(&list_output.stdout);
        let payload: serde_json::Value =
            serde_json::from_str(&stdout).expect("Invalid JSON ls version output");
        let items = payload["items"]
            .as_array()
            .expect("ls version output should expose an items array");
        let total_size_bytes: i64 = items
            .iter()
            .filter_map(|entry| entry["size_bytes"].as_i64())
            .sum();

        assert_eq!(payload["summary"]["total_versions"], 2);
        assert_eq!(payload["summary"]["total_size_bytes"], total_size_bytes);
        assert_eq!(
            payload["summary"]["total_size_human"],
            serde_json::Value::String(humansize::format_size(
                total_size_bytes as u64,
                humansize::BINARY
            ))
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_rm_recursive_purge_permanently_deletes_versioned_prefix() {
        let (config_dir, bucket_name) = match setup_with_alias("rmpurgeprefix") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let enable_output = run_rc(
            &[
                "version",
                "enable",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        if !enable_output.status.success() {
            eprintln!(
                "Enable versioning not supported: {}",
                String::from_utf8_lossy(&enable_output.stderr)
            );
            cleanup_bucket(config_dir.path(), &bucket_name);
            return;
        }

        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "recursive purge content").expect("Failed to write");

        let keys = ["purge-prefix/a.txt", "purge-prefix/nested/b.txt"];

        for key in keys {
            let upload_output = run_rc(
                &[
                    "cp",
                    temp_file
                        .path()
                        .to_str()
                        .expect("Temp file path should be UTF-8"),
                    &format!("test/{}/{}", bucket_name, key),
                ],
                config_dir.path(),
            );
            assert!(
                upload_output.status.success(),
                "Failed to upload recursive purge object {key}: {}",
                String::from_utf8_lossy(&upload_output.stderr)
            );
        }

        let purge_output = run_rc(
            &[
                "rm",
                "--recursive",
                "--purge",
                &format!("test/{}/purge-prefix/", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            purge_output.status.success(),
            "Failed to purge recursive prefix: {}",
            String::from_utf8_lossy(&purge_output.stderr)
        );

        for key in keys {
            let versions_output = run_rc(
                &[
                    "version",
                    "list",
                    &format!("test/{}/{}", bucket_name, key),
                    "--json",
                ],
                config_dir.path(),
            );
            assert!(
                versions_output.status.success(),
                "Failed to list versions after recursive purge for {key}: {}",
                String::from_utf8_lossy(&versions_output.stderr)
            );

            let stdout = String::from_utf8_lossy(&versions_output.stdout);
            let versions: serde_json::Value =
                serde_json::from_str(&stdout).expect("Invalid JSON version list");
            let versions = versions
                .as_array()
                .expect("Version list should be a JSON array");
            assert!(
                versions.is_empty(),
                "Expected recursive purge to permanently remove all versions for {key}"
            );
        }

        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod tag_operations {
    use super::*;

    #[test]
    fn test_object_tags() {
        let (config_dir, bucket_name) = match setup_with_alias("tag") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        // Create and upload test file
        let temp_file = tempfile::Builder::new()
            .suffix(".txt")
            .tempfile()
            .expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "tag test content").expect("Failed to write");

        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/tagged.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to upload");

        // Set tags
        let output = run_rc(
            &[
                "tag",
                "set",
                &format!("test/{}/tagged.txt", bucket_name),
                "environment=test",
                "project=rc-cli",
                "--json",
            ],
            config_dir.path(),
        );

        // Tags may not be supported by all S3 implementations
        if !output.status.success() {
            eprintln!(
                "Tags not supported: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            cleanup_bucket(config_dir.path(), &bucket_name);
            return;
        }

        // Get tags
        let output = run_rc(
            &[
                "tag",
                "ls",
                &format!("test/{}/tagged.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to get tags: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("environment"),
            "Should have environment tag"
        );
        assert!(stdout.contains("test"), "Should have test value");

        // Remove tags
        let output = run_rc(
            &[
                "tag",
                "rm",
                &format!("test/{}/tagged.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to remove tags: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Cleanup
        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod quota_operations {
    use super::*;

    #[test]
    fn test_bucket_quota_set_info_clear() {
        let (config_dir, bucket_name) = match setup_with_alias("quota") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let bucket_path = format!("test/{}", bucket_name);

        let output = run_rc(
            &["quota", "set", &bucket_path, "64MiB", "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to set quota: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let output = run_rc(
            &["quota", "info", &bucket_path, "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to get quota info: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["bucket"], bucket_name);
        assert_eq!(json["quota"], 64 * 1024 * 1024);
        assert_eq!(json["quotaType"], "HARD");

        let output = run_rc(
            &["quota", "clear", &bucket_path, "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to clear quota: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["bucket"], bucket_name);
        assert!(json["quota"].is_null());
        assert_eq!(json["quotaType"], "HARD");

        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod alias_operations {
    use super::*;

    #[test]
    fn test_alias_lifecycle() {
        let (endpoint, access_key, secret_key) = match get_test_config() {
            Some(c) => c,
            None => panic!("S3 integration test setup failed"),
        };

        let config_dir = tempfile::tempdir().expect("Failed to create temp dir");

        // Set alias
        let output = run_rc(
            &[
                "alias",
                "set",
                "myalias",
                &endpoint,
                &access_key,
                &secret_key,
                "--bucket-lookup",
                "path",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to set alias: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // List aliases
        let output = run_rc(&["alias", "list", "--json"], config_dir.path());
        assert!(
            output.status.success(),
            "Failed to list aliases: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("myalias"), "Should contain myalias");
        assert!(stdout.contains(&endpoint), "Should contain endpoint");

        // Remove alias
        let output = run_rc(&["alias", "remove", "myalias"], config_dir.path());
        assert!(
            output.status.success(),
            "Failed to remove alias: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Verify it's gone
        let output = run_rc(&["alias", "list", "--json"], config_dir.path());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("myalias"), "myalias should be removed");
    }
}

mod encryption_operations {
    use super::*;

    fn upload_text_object(config_dir: &std::path::Path, bucket: &str, key: &str, content: &str) {
        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file.path(), content).expect("Failed to write");

        let output = run_rc(
            &[
                "cp",
                temp_file
                    .path()
                    .to_str()
                    .expect("temp file path is valid utf-8"),
                &format!("test/{}/{}", bucket, key),
            ],
            config_dir,
        );
        assert!(
            output.status.success(),
            "Failed to upload {}: {}",
            key,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn test_bucket_encryption_set_info_clear() {
        let (config_dir, bucket_name) = match setup_with_alias("encryption") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let output = run_rc(
            &[
                "bucket",
                "encryption",
                "set",
                &format!("test/{}", bucket_name),
                "--mode",
                "sse-s3",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to set bucket encryption: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["bucket"], bucket_name);
        assert_eq!(json["status"], "Configured");
        assert_eq!(json["mode"], "SSE-S3");

        let output = run_rc(
            &[
                "bucket",
                "encryption",
                "info",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to get bucket encryption: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["bucket"], bucket_name);
        assert_eq!(json["status"], "Configured");
        assert_eq!(json["mode"], "SSE-S3");

        let output = run_rc(
            &[
                "bucket",
                "encryption",
                "clear",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to clear bucket encryption: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["bucket"], bucket_name);
        assert_eq!(json["status"], "Cleared");

        let output = run_rc(
            &[
                "bucket",
                "encryption",
                "info",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to verify cleared bucket encryption: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["bucket"], bucket_name);
        assert_eq!(json["status"], "Not configured");
        assert!(
            json.get("mode").is_none(),
            "mode should be omitted after clear"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_cp_enc_s3_upload() {
        let (config_dir, bucket_name) = match setup_with_alias("cpencs3") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file.path(), "encrypted cp payload").expect("Failed to write");

        let target = format!("test/{}/cp-sse-s3.txt", bucket_name);
        let output = run_rc(
            &[
                "cp",
                temp_file
                    .path()
                    .to_str()
                    .expect("temp file path is valid utf-8"),
                &target,
                "--enc-s3",
                &target,
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to upload via cp --enc-s3: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let output = run_rc(&["cat", &target], config_dir.path());
        assert!(output.status.success(), "Failed to read cp --enc-s3 object");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout, "encrypted cp payload");

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_mv_enc_s3_remote_copy() {
        let (config_dir, bucket_name) = match setup_with_alias("mvencs3") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "source.txt",
            "encrypted mv payload",
        );

        let source = format!("test/{}/source.txt", bucket_name);
        let target = format!("test/{}/dest.txt", bucket_name);
        let output = run_rc(
            &["mv", &source, &target, "--enc-s3", &target, "--json"],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to move via mv --enc-s3: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let output = run_rc(
            &["ls", &format!("test/{}/", bucket_name), "--json"],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to list moved objects");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("source.txt"),
            "source object should be removed"
        );
        assert!(
            stdout.contains("dest.txt"),
            "destination object should exist"
        );

        let output = run_rc(&["cat", &target], config_dir.path());
        assert!(output.status.success(), "Failed to read mv --enc-s3 object");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout, "encrypted mv payload");

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_pipe_enc_s3_upload() {
        let (config_dir, bucket_name) = match setup_with_alias("pipeencs3") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let target = format!("test/{}/piped-sse-s3.txt", bucket_name);
        let output = run_rc_with_stdin(
            &["pipe", &target, "--enc-s3", "--json"],
            config_dir.path(),
            "encrypted pipe payload",
        );
        assert!(
            output.status.success(),
            "Failed to upload via pipe --enc-s3: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let output = run_rc(&["cat", &target], config_dir.path());
        assert!(
            output.status.success(),
            "Failed to read pipe --enc-s3 object"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout, "encrypted pipe payload");

        cleanup_bucket(config_dir.path(), &bucket_name);
    }
}

mod option_behavior_operations {
    use super::*;

    fn upload_text_object(config_dir: &std::path::Path, bucket: &str, key: &str, content: &str) {
        let temp_file = tempfile::NamedTempFile::new().expect("Failed to create temp file");
        std::fs::write(temp_file.path(), content).expect("Failed to write");

        let output = run_rc(
            &[
                "cp",
                temp_file.path().to_str().unwrap(),
                &format!("test/{}/{}", bucket, key),
            ],
            config_dir,
        );
        assert!(
            output.status.success(),
            "Failed to upload {}: {}",
            key,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn test_cp_dry_run_does_not_create_target_object() {
        let (config_dir, bucket_name) = match setup_with_alias("cpdryrun") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "alpha-source.txt",
            "cp dry run source",
        );

        let output = run_rc(
            &[
                "cp",
                &format!("test/{}/alpha-source.txt", bucket_name),
                &format!("test/{}/beta-target.txt", bucket_name),
                "--dry-run",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "cp --dry-run failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let output = run_rc(
            &[
                "ls",
                "--recursive",
                &format!("test/{}/", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to list objects after cp --dry-run"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("alpha-source.txt"),
            "Source object should still exist"
        );
        assert!(
            !stdout.contains("beta-target.txt"),
            "Target object should not be created by --dry-run"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_mv_dry_run_keeps_source_and_skips_target() {
        let (config_dir, bucket_name) = match setup_with_alias("mvdryrun") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "move-source.txt",
            "mv dry run source",
        );

        let output = run_rc(
            &[
                "mv",
                &format!("test/{}/move-source.txt", bucket_name),
                &format!("test/{}/move-target.txt", bucket_name),
                "--dry-run",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "mv --dry-run failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let output = run_rc(
            &[
                "ls",
                "--recursive",
                &format!("test/{}/", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to list objects after mv --dry-run"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("move-source.txt"),
            "Source object should still exist"
        );
        assert!(
            !stdout.contains("move-target.txt"),
            "Target object should not be created by --dry-run"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_rm_dry_run_does_not_delete_object() {
        let (config_dir, bucket_name) = match setup_with_alias("rmdryrun") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "keep-me.txt",
            "rm dry run source",
        );

        let output = run_rc(
            &[
                "rm",
                &format!("test/{}/keep-me.txt", bucket_name),
                "--dry-run",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "rm --dry-run failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let output = run_rc(
            &[
                "ls",
                "--recursive",
                &format!("test/{}/", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to list objects after rm --dry-run"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("keep-me.txt"),
            "Object should still exist after rm --dry-run"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_rm_purge_dry_run_does_not_delete_versioned_object() {
        let (config_dir, bucket_name) = match setup_with_alias("rmpurgedryrun") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let enable_output = run_rc(
            &[
                "version",
                "enable",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        if !enable_output.status.success() {
            eprintln!(
                "Enable versioning not supported: {}",
                String::from_utf8_lossy(&enable_output.stderr)
            );
            cleanup_bucket(config_dir.path(), &bucket_name);
            return;
        }

        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "keep-version.txt",
            "rm purge dry run source",
        );

        let dry_run_output = run_rc(
            &[
                "rm",
                &format!("test/{}/keep-version.txt", bucket_name),
                "--purge",
                "--dry-run",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            dry_run_output.status.success(),
            "rm --purge --dry-run failed: {}",
            String::from_utf8_lossy(&dry_run_output.stderr)
        );

        let versions_output = run_rc(
            &[
                "version",
                "list",
                &format!("test/{}/keep-version.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            versions_output.status.success(),
            "Failed to list versions after rm --purge --dry-run: {}",
            String::from_utf8_lossy(&versions_output.stderr)
        );

        let versions_stdout = String::from_utf8_lossy(&versions_output.stdout);
        let versions: serde_json::Value =
            serde_json::from_str(&versions_stdout).expect("Invalid JSON version list");
        let versions = versions
            .as_array()
            .expect("Version list should be a JSON array");
        assert_eq!(
            versions.len(),
            1,
            "Object should keep its only version after rm --purge --dry-run"
        );
        assert_eq!(
            versions[0]["key"].as_str(),
            Some("keep-version.txt"),
            "Version list should still include the uploaded object"
        );
        assert_eq!(
            versions[0]["is_delete_marker"].as_bool(),
            Some(false),
            "rm --purge --dry-run must not create a delete marker"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_object_remove_purge_dry_run_does_not_delete_versioned_object() {
        let (config_dir, bucket_name) = match setup_with_alias("objectremovepurgedryrun") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let enable_output = run_rc(
            &[
                "version",
                "enable",
                &format!("test/{}", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        if !enable_output.status.success() {
            eprintln!(
                "Enable versioning not supported: {}",
                String::from_utf8_lossy(&enable_output.stderr)
            );
            cleanup_bucket(config_dir.path(), &bucket_name);
            return;
        }

        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "keep-object-remove-version.txt",
            "object remove purge dry run source",
        );

        let dry_run_output = run_rc(
            &[
                "object",
                "remove",
                &format!("test/{}/keep-object-remove-version.txt", bucket_name),
                "--purge",
                "--dry-run",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            dry_run_output.status.success(),
            "object remove --purge --dry-run failed: {}",
            String::from_utf8_lossy(&dry_run_output.stderr)
        );

        let versions_output = run_rc(
            &[
                "version",
                "list",
                &format!("test/{}/keep-object-remove-version.txt", bucket_name),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            versions_output.status.success(),
            "Failed to list versions after object remove --purge --dry-run: {}",
            String::from_utf8_lossy(&versions_output.stderr)
        );

        let versions_stdout = String::from_utf8_lossy(&versions_output.stdout);
        let versions: serde_json::Value =
            serde_json::from_str(&versions_stdout).expect("Invalid JSON version list");
        let versions = versions
            .as_array()
            .expect("Version list should be a JSON array");
        assert_eq!(
            versions.len(),
            1,
            "Object should keep its only version after object remove --purge --dry-run"
        );
        assert_eq!(
            versions[0]["key"].as_str(),
            Some("keep-object-remove-version.txt"),
            "Version list should still include the uploaded object"
        );
        assert_eq!(
            versions[0]["is_delete_marker"].as_bool(),
            Some(false),
            "object remove --purge --dry-run must not create a delete marker"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_head_bytes_returns_prefix_bytes() {
        let (config_dir, bucket_name) = match setup_with_alias("headbytes") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "bytes.txt",
            "ABCDEFGHIJ12345",
        );

        let output = run_rc(
            &[
                "head",
                "--bytes",
                "5",
                &format!("test/{}/bytes.txt", bucket_name),
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "head --bytes failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            output.stdout, b"ABCDE",
            "head --bytes should output exact prefix"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_find_count_json_reports_match_count() {
        let (config_dir, bucket_name) = match setup_with_alias("findcount") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(config_dir.path(), &bucket_name, "a.txt", "aaaaa");
        upload_text_object(config_dir.path(), &bucket_name, "b.txt", "bbbbb");
        upload_text_object(config_dir.path(), &bucket_name, "c.log", "ccccc");

        let output = run_rc(
            &[
                "find",
                &format!("test/{}/", bucket_name),
                "--name",
                "*.txt",
                "--count",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "find --count failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["count"], 2, "Expected exactly 2 txt matches");
        assert!(json["total_size_bytes"].as_i64().unwrap_or(0) > 0);

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_share_upload_generates_upload_url_with_expiration() {
        let (config_dir, bucket_name) = match setup_with_alias("shareupload") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let object_path = format!("test/{}/upload-target.bin", bucket_name);
        let output = run_rc(
            &[
                "share",
                &object_path,
                "--upload",
                "--content-type",
                "application/octet-stream",
                "--expire",
                "1h",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "share --upload failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["type"], "upload");
        assert_eq!(json["path"], object_path);
        assert_eq!(json["expires_secs"], 3600);
        assert!(
            json["url"].as_str().unwrap_or_default().starts_with("http"),
            "Expected a valid presigned URL"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_share_rejects_expiration_over_seven_days() {
        let config_dir = tempfile::tempdir().expect("Failed to create temp dir");
        let output = run_rc(
            &[
                "share",
                "test/demo-bucket/demo.txt",
                "--expire",
                "8d",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            !output.status.success(),
            "share with expiration > 7 days should fail"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Expiration cannot exceed 7 days"),
            "Unexpected error output: {}",
            stderr
        );
    }

    #[test]
    fn test_find_print_outputs_full_remote_path() {
        let (config_dir, bucket_name) = match setup_with_alias("findprint") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "dir/sample.txt",
            "print me",
        );

        let full_path = format!("test/{}/dir/sample.txt", bucket_name);
        let output = run_rc(
            &[
                "find",
                &format!("test/{}/", bucket_name),
                "--name",
                "*.txt",
                "--print",
                "--no-color",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "find --print failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(&full_path),
            "Expected full remote path in output when using --print, got: {}",
            stdout
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_find_exec_runs_command_with_full_remote_path() {
        let (config_dir, bucket_name) = match setup_with_alias("findexec") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(config_dir.path(), &bucket_name, "exec-a.txt", "a");
        upload_text_object(config_dir.path(), &bucket_name, "exec-b.txt", "b");

        let path_a = format!("test/{}/exec-a.txt", bucket_name);
        let path_b = format!("test/{}/exec-b.txt", bucket_name);
        let output = run_rc(
            &[
                "find",
                &format!("test/{}/", bucket_name),
                "--name",
                "*.txt",
                "--exec",
                "echo EXEC:{}",
                "--no-color",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "find --exec failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains(&format!("EXEC:{}", path_a)),
            "Expected command output for first match, got: {}",
            stdout
        );
        assert!(
            stdout.contains(&format!("EXEC:{}", path_b)),
            "Expected command output for second match, got: {}",
            stdout
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_find_exec_rejects_json_output() {
        let (config_dir, bucket_name) = match setup_with_alias("findexecjson") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(config_dir.path(), &bucket_name, "x.txt", "x");

        let output = run_rc(
            &[
                "find",
                &format!("test/{}/", bucket_name),
                "--name",
                "*.txt",
                "--exec",
                "echo EXEC:{}",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            !output.status.success(),
            "find --exec --json should fail with usage error"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("--exec cannot be used with --json output"),
            "Unexpected error output: {}",
            stderr
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_find_maxdepth_excludes_deeper_matches() {
        let (config_dir, bucket_name) = match setup_with_alias("finddepth") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(config_dir.path(), &bucket_name, "top.txt", "top");
        upload_text_object(config_dir.path(), &bucket_name, "one/file.txt", "one");
        upload_text_object(config_dir.path(), &bucket_name, "one/two/deep.txt", "deep");

        let output = run_rc(
            &[
                "find",
                &format!("test/{}/", bucket_name),
                "--name",
                "*.txt",
                "--maxdepth",
                "1",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "find --maxdepth failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("top.txt"), "top.txt should be matched");
        assert!(
            stdout.contains("one/file.txt"),
            "one/file.txt should be matched"
        );
        assert!(
            !stdout.contains("one/two/deep.txt"),
            "one/two/deep.txt should be excluded by maxdepth=1"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_mirror_remove_with_parallel_synchronizes_destination() {
        let (config_dir, bucket_name) = match setup_with_alias("mirroropt") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let target_bucket = format!("{}-dest", bucket_name);
        let output = run_rc(
            &["mb", &format!("test/{}", target_bucket)],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to create destination bucket: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        upload_text_object(config_dir.path(), &bucket_name, "src/keep-1.txt", "keep-1");
        upload_text_object(
            config_dir.path(),
            &bucket_name,
            "src/nested/keep-2.txt",
            "keep-2",
        );
        upload_text_object(
            config_dir.path(),
            &target_bucket,
            "mirror-stale.txt",
            "should be removed",
        );

        let output = run_rc(
            &[
                "mirror",
                &format!("test/{}/src/", bucket_name),
                &format!("test/{}/", target_bucket),
                "--remove",
                "--overwrite",
                "--parallel",
                "2",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "mirror --remove --parallel failed; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["errors"], 0);
        assert!(json["copied"].as_u64().unwrap_or(0) >= 2);
        assert!(json["removed"].as_u64().unwrap_or(0) >= 1);

        let output = run_rc(
            &[
                "ls",
                "--recursive",
                &format!("test/{}/", target_bucket),
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to list destination after mirror: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("keep-1.txt"),
            "Expected keep-1.txt in destination"
        );
        assert!(
            stdout.contains("nested/keep-2.txt") || stdout.contains("keep-2.txt"),
            "Expected keep-2.txt in destination"
        );
        assert!(
            !stdout.contains("mirror-stale.txt"),
            "Stale destination file should be removed"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
        cleanup_bucket(config_dir.path(), &target_bucket);
    }

    #[test]
    fn test_mirror_concurrency_zero_returns_usage_error() {
        let (config_dir, bucket_name) = match setup_with_alias("mirrorparallelzero") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let target_bucket = format!("{}-dest", bucket_name);
        let output = run_rc(
            &["mb", &format!("test/{}", target_bucket)],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "Failed to create destination bucket"
        );

        let output = run_rc(
            &[
                "mirror",
                &format!("test/{}/", bucket_name),
                &format!("test/{}/", target_bucket),
                "--concurrency",
                "0",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            !output.status.success(),
            "mirror --concurrency 0 should fail with usage error"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Transfer concurrency must be between 1 and 256"),
            "Unexpected error output: {}",
            stderr
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
        cleanup_bucket(config_dir.path(), &target_bucket);
    }

    #[test]
    fn test_tree_option_combination_filters_expected_nodes() {
        let (config_dir, bucket_name) = match setup_with_alias("treeopts") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        upload_text_object(config_dir.path(), &bucket_name, "dir/a.txt", "A");
        upload_text_object(config_dir.path(), &bucket_name, "dir/b.log", "B");
        upload_text_object(config_dir.path(), &bucket_name, "dir/deep/c.txt", "C");

        let output = run_rc(
            &[
                "tree",
                &format!("test/{}/", bucket_name),
                "--pattern",
                "*.txt",
                "--level",
                "2",
                "--full-path",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "tree option combination failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let json: serde_json::Value = serde_json::from_str(&stdout).expect("Invalid JSON output");
        assert_eq!(json["name"], format!("test/{}/", bucket_name));
        assert!(stdout.contains("a.txt"), "Expected a.txt to match pattern");
        assert!(
            !stdout.contains("b.log"),
            "b.log should be filtered by pattern"
        );
        assert!(
            !stdout.contains("deep/c.txt"),
            "deep/c.txt should be excluded by level=2"
        );

        // dirs-only should remove all files from output tree
        let output = run_rc(
            &[
                "tree",
                &format!("test/{}/", bucket_name),
                "--dirs-only",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            output.status.success(),
            "tree --dirs-only failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("a.txt"), "dirs-only should exclude files");
        assert!(!stdout.contains("b.log"), "dirs-only should exclude files");

        cleanup_bucket(config_dir.path(), &bucket_name);
    }

    #[test]
    fn test_diff_diff_only_excludes_same_entries() {
        let (config_dir, bucket_name) = match setup_with_alias("diffonly") {
            Some(v) => v,
            None => panic!("S3 integration test setup failed"),
        };

        let second_bucket = format!("{}-second", bucket_name);
        let output = run_rc(
            &["mb", &format!("test/{}", second_bucket)],
            config_dir.path(),
        );
        assert!(output.status.success(), "Failed to create second bucket");

        upload_text_object(config_dir.path(), &bucket_name, "same.txt", "same-content");
        upload_text_object(
            config_dir.path(),
            &second_bucket,
            "same.txt",
            "same-content",
        );
        upload_text_object(config_dir.path(), &bucket_name, "only-first.txt", "first");

        let base_args = [
            "diff",
            &format!("test/{}/", bucket_name),
            &format!("test/{}/", second_bucket),
        ];

        let output = run_rc(
            &[base_args[0], base_args[1], base_args[2], "--json"],
            config_dir.path(),
        );
        assert!(
            !output.status.success(),
            "diff with differences should return non-zero"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("same.txt"),
            "baseline diff should include same entries"
        );

        let output = run_rc(
            &[
                "diff",
                &format!("test/{}/", bucket_name),
                &format!("test/{}/", second_bucket),
                "--diff-only",
                "--json",
            ],
            config_dir.path(),
        );
        assert!(
            !output.status.success(),
            "diff --diff-only with differences should return non-zero"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("\"status\":\"same\""),
            "diff-only output must exclude same entries"
        );
        assert!(
            stdout.contains("only-first.txt"),
            "diff-only output should include real differences"
        );

        cleanup_bucket(config_dir.path(), &bucket_name);
        cleanup_bucket(config_dir.path(), &second_bucket);
    }
}
