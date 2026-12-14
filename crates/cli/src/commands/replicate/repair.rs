//! Explicit, resumable repair of replicas named by a historical evidence manifest.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use rc_core::{ListObjectVersionsOptions, ObjectStore as _, RemotePath};
use rc_s3::{AdminClient, S3Client};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::exit_code::ExitCode;
use crate::output::{Formatter, OutputConfig};

#[derive(Args, Debug)]
pub struct RepairArgs {
    /// Source alias and bucket.
    path: String,
    /// JSON file containing the target ARN and historical evidence entries.
    #[arg(
        long,
        required_unless_present = "target_arn",
        conflicts_with = "target_arn"
    )]
    manifest: Option<PathBuf>,
    /// Inventory a configured target without historical evidence or writes.
    #[arg(long)]
    target_arn: Option<String>,
    /// Limit an inventory to keys beginning with this prefix.
    #[arg(long, requires = "target_arn")]
    prefix: Option<String>,
    /// Apply exactly the manifest digest returned by a preview.
    #[arg(long, requires_all = ["progress", "manifest"])]
    apply: Option<String>,
    /// Durable task checkpoint. Reuse it with the same manifest to resume.
    #[arg(long, requires = "apply")]
    progress: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    target_arn: String,
    entries: Vec<Value>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Progress {
    manifest_sha256: String,
    verified: BTreeSet<usize>,
}

#[derive(Debug)]
struct SourceVersion<'a> {
    key: &'a str,
    version: &'a str,
    target: &'a str,
    category: &'a str,
}

fn evidence_version<'a>(entry: &'a Value, bucket: &str) -> Result<SourceVersion<'a>, String> {
    let string = |pointer| {
        entry
            .pointer(pointer)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("Missing evidence field {pointer}"))
    };
    if string("/source/bucket")? != bucket {
        return Err("The evidence names a different source bucket".into());
    }
    let category = string("/repair/kind")?;
    if !matches!(category, "tags" | "crc32") {
        return Err("The server contract accepts only audited tags and CRC32".into());
    }
    Ok(SourceVersion {
        key: string("/key")?,
        version: string("/source/version_id")?,
        target: string("/target/version_id")?,
        category,
    })
}

fn expected_result(report: &Value, source: &SourceVersion<'_>) -> bool {
    if report["source_version_id"] != source.version || report["target_version_id"] != source.target
    {
        return false;
    }
    match source.category {
        "tags" => report["tags"] == "equal",
        "crc32" => report["checksums"].as_array().is_some_and(|checksums| {
            checksums.iter().any(|value| {
                value["algorithm"] == "crc32"
                    && value["protocol"] == "match"
                    && value["user_metadata"] == "absent"
            })
        }),
        _ => false,
    }
}

fn read_bounded(path: &Path, maximum: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(maximum + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Repair input exceeds size limit",
        ));
    }
    Ok(bytes)
}

fn checkpoint(path: &Path, progress: &Progress) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file_mut(), progress)?;
    file.as_file_mut().flush()?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}

async fn run(
    args: RepairArgs,
    client: &AdminClient,
    bucket: &str,
    formatter: &Formatter,
) -> Result<bool, String> {
    let manifest_path = args
        .manifest
        .as_ref()
        .ok_or("A manifest is required for this operation")?;
    let raw = read_bounded(manifest_path, 16 * 1024 * 1024).map_err(|err| err.to_string())?;
    let mut digest = Sha256::new();
    // An approval also binds the alias and source bucket used by the command.
    digest.update(args.path.as_bytes());
    digest.update([0]);
    digest.update(&raw);
    let digest = hex::encode(digest.finalize());
    let manifest: Manifest = serde_json::from_slice(&raw).map_err(|err| err.to_string())?;
    if manifest.target_arn.is_empty() || manifest.entries.is_empty() {
        return Err("The manifest requires a target ARN and at least one evidence entry".into());
    }
    let mut unique = BTreeSet::new();
    let mut entries = Vec::new();
    for entry in &manifest.entries {
        let source = evidence_version(entry, bucket)?;
        if !unique.insert((source.key, source.version, source.category)) {
            return Err("The manifest contains duplicate repair entries".into());
        }
        let body = serde_json::to_vec(entry).map_err(|err| err.to_string())?;
        if body.len() > 64 * 1024 {
            return Err("A historical evidence entry exceeds the server limit".into());
        }
        entries.push((source, body));
    }

    let progress_path = match &args.apply {
        None => None,
        Some(expected) if *expected == digest => args.progress.as_deref(),
        Some(_) => return Err("The manifest digest differs from the approved preview".into()),
    };
    let mut progress = Progress {
        manifest_sha256: digest.clone(),
        ..Progress::default()
    };
    // Keep a process-owned advisory lock on a separate file. A crash drops
    // the lock and an atomic checkpoint replacement cannot change its inode.
    let _lock = progress_path
        .map(|path| -> Result<File, String> {
            let mut lock = path.as_os_str().to_os_string();
            lock.push(".lock");
            let lock = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(lock)
                .map_err(|err| err.to_string())?;
            lock.try_lock()
                .map_err(|err| format!("Cannot lock repair progress: {err}"))?;
            match read_bounded(path, 32 * 1024 * 1024) {
                Ok(data) => {
                    progress = serde_json::from_slice(&data).map_err(|err| err.to_string())?
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    checkpoint(path, &progress).map_err(|err| err.to_string())?;
                }
                Err(err) => return Err(err.to_string()),
            }
            if progress.manifest_sha256 != digest
                || progress
                    .verified
                    .iter()
                    .any(|index| *index >= entries.len())
            {
                return Err("The checkpoint does not belong to this manifest".into());
            }
            Ok(lock)
        })
        .transpose()?;

    let mut all_verified = true;
    for (index, (source, body)) in entries.iter().enumerate() {
        let result = async {
            let read = || {
                client.legacy_replica_metadata(
                    bucket,
                    source.key,
                    source.version,
                    &manifest.target_arn,
                    None,
                )
            };
            let observed = read().await.map_err(|err| err.to_string())?;
            if progress_path.is_none() {
                return Ok(("preview", observed));
            }
            if progress.verified.contains(&index) {
                return if expected_result(&observed, source) {
                    Ok(("verified", observed))
                } else {
                    Err("A previously verified version now differs".into())
                };
            }
            if observed["target_version_id"] != source.target {
                return Err("The reported target version does not match the evidence".into());
            }
            // Do not infer successful repair from apparent equality after lost
            // responses. Resubmit the same evidence to the guarded, idempotent API.
            let written = client
                .legacy_replica_metadata(
                    bucket,
                    source.key,
                    source.version,
                    &manifest.target_arn,
                    Some(body),
                )
                .await
                .map_err(|err| err.to_string())?;
            if written["audited_repair"] != "repaired" {
                return Err(format!(
                    "Replica repair did not complete: {}",
                    written["audited_repair"]
                ));
            }
            let verified = read().await.map_err(|err| err.to_string())?;
            if !expected_result(&verified, source) {
                return Err("The target version failed readback".into());
            }
            Ok(("verified", verified))
        }
        .await;
        match result {
            Ok((status, report)) => {
                if let Some(path) = progress_path {
                    progress.verified.insert(index);
                    checkpoint(path, &progress).map_err(|err| err.to_string())?;
                }
                formatter.json_line(
                    &serde_json::json!({"entry": index, "status": status, "report": report}),
                );
            }
            Err(reason) => {
                all_verified = false;
                formatter.json_line(
                    &serde_json::json!({"entry": index, "status": "unverified", "reason": reason}),
                );
            }
        }
    }
    formatter.json_line(&serde_json::json!({
        "manifestSha256": digest, "entries": entries.len(), "verified": progress.verified.len(),
    }));
    Ok(all_verified)
}

async fn inventory(
    client: &AdminClient,
    s3: &S3Client,
    path: &RemotePath,
    arn: &str,
    formatter: &Formatter,
) -> Result<bool, String> {
    let mut options = ListObjectVersionsOptions {
        max_keys: Some(1_000),
        ..Default::default()
    };
    let mut cursors = BTreeSet::new();
    let mut errors = 0_u64;
    let mut inspected = 0_u64;
    let mut skipped = 0_u64;
    loop {
        let page = s3
            .list_object_versions_page_with_options(path, &options)
            .await
            .map_err(|error| error.to_string())?;
        for version in page.items {
            if version.is_delete_marker
                || matches!(
                    version.version_id.as_str(),
                    "" | "null" | "00000000-0000-0000-0000-000000000000"
                )
            {
                skipped += 1;
                formatter.try_json_line(&serde_json::json!({
                    "key": version.key, "versionId": version.version_id, "status": "unsupported_version",
                })).map_err(|error| error.to_string())?;
                continue;
            }
            let result = client
                .legacy_replica_metadata(&path.bucket, &version.key, &version.version_id, arn, None)
                .await;
            let record = match result {
                Ok(report) => {
                    inspected += 1;
                    serde_json::json!({"key": version.key, "versionId": version.version_id, "status": "inspected", "report": report})
                }
                Err(error) => {
                    errors += 1;
                    serde_json::json!({"key": version.key, "versionId": version.version_id, "status": "unverified", "reason": error.to_string()})
                }
            };
            formatter
                .try_json_line(&record)
                .map_err(|error| error.to_string())?;
        }
        if !page.truncated {
            break;
        }
        let key_marker = page
            .continuation_token
            .ok_or("Missing key marker for a truncated version listing")?;
        if !cursors.insert((key_marker.clone(), page.version_id_marker.clone())) {
            return Err("The source repeated a version listing cursor".into());
        }
        options.key_marker = Some(key_marker);
        options.version_id_marker = page.version_id_marker;
    }
    formatter
        .try_json_line(
            &serde_json::json!({"inspected": inspected, "skipped": skipped, "errors": errors}),
        )
        .map_err(|error| error.to_string())?;
    Ok(errors == 0)
}

pub(super) async fn execute(args: RepairArgs, output_config: OutputConfig) -> ExitCode {
    let formatter = Formatter::new(output_config);
    let (alias, bucket) = match super::parse_bucket_path(&args.path) {
        Ok(path) => path,
        Err(error) => return formatter.fail(ExitCode::UsageError, &error),
    };
    let client = match super::setup_admin_client(&alias, &formatter) {
        Ok(client) => client,
        Err(code) => return code,
    };
    let result = if let Some(arn) = args.target_arn.as_deref() {
        let s3 = match super::setup_s3_client(&alias, &bucket, false, &formatter).await {
            Ok(client) => client,
            Err(code) => return code,
        };
        let path = RemotePath::new(&alias, &bucket, args.prefix.as_deref().unwrap_or_default());
        inventory(&client, &s3, &path, arn, &formatter).await
    } else {
        run(args, &client, &bucket, &formatter).await
    };
    match result {
        Ok(true) => ExitCode::Success,
        Ok(false) => ExitCode::GeneralError,
        Err(err) => formatter.fail(ExitCode::GeneralError, &err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_the_requested_category_and_target_version() {
        let entry = serde_json::json!({
            "key": "report",
            "source": {"bucket": "source", "version_id": "source-version"},
            "target": {"version_id": "target-version"},
            "repair": {"kind": "crc32"}
        });
        let source = evidence_version(&entry, "source").unwrap();
        assert!(evidence_version(&entry, "some-other-bucket").is_err());
        let mut report = serde_json::json!({
            "source_version_id": "source-version",
            "target_version_id": "target-version",
            "checksums": [{"algorithm": "crc32", "protocol": "match", "user_metadata": "absent"}],
        });
        assert!(expected_result(&report, &source));
        report["checksums"][0]["user_metadata"] = "preserve_same_name".into();
        assert!(!expected_result(&report, &source));
        report["checksums"][0]["user_metadata"] = "absent".into();
        report["target_version_id"] = "wrong-version".into();
        assert!(!expected_result(&report, &source));
    }
}
