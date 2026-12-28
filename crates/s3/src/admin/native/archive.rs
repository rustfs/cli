use super::*;
use std::io::{Seek, Write};
use uuid::Uuid;

impl AdminClient {
    fn diff_extensions(&self, v: &Value, known: &[&str]) -> Result<BTreeMap<String, Value>> {
        let mut extra = v
            .as_object()
            .ok_or_else(bad)?
            .iter()
            .filter(|(k, _)| !known.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        self.sanitize_replication_extensions(&mut extra);
        Ok(extra)
    }

    pub(in crate::admin) async fn v5_completed(&self, path: &str, body: Value) -> Result<Value> {
        let mut v = operation(
            self.v5(
                Method::POST,
                path,
                &[("requestId", &Uuid::new_v4().to_string())],
                Some(body),
            )
            .await?,
        )?;
        let name = field(&v, "name")?.to_string();
        for _ in 0..60 {
            if v["done"] == true {
                return v.get_mut("response").map(Value::take).ok_or_else(bad);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            v = operation(self.v5_operation(&name).await?)?;
        }
        Err(Error::General(format!(
            "Operation {name} is pending. Inspect it with rc admin operation before retrying."
        )))
    }
    pub(in crate::admin) async fn v5_download(
        &self,
        artifact: &Value,
        media: &str,
        max: usize,
    ) -> Result<Vec<u8>> {
        let path = resource("artifacts", id(field(artifact, "name")?, "artifacts")?)?;
        let size: usize = field(artifact, "sizeBytes")?.parse().map_err(|_| bad())?;
        if size > max {
            return Err(Error::RequestRejected(
                "Artifact exceeds the response limit".into(),
            ));
        }
        if field(artifact, "mediaType")? != media || size == 0 {
            return Err(bad());
        }
        let res = self
            .v5_send(
                Method::GET,
                &format!("media/v5/{path}"),
                &[],
                None,
                "application/octet-stream",
            )
            .await?;
        let bytes = read_bounded_response_body(res, size, "Admin artifact").await?;
        if bytes.len() != size || Self::sha256_hash(&bytes) != field(artifact, "sha256")? {
            return Err(Error::General("Artifact length or digest mismatch".into()));
        }
        Ok(bytes)
    }
    pub(in crate::admin) async fn v5_upload(
        &self,
        bytes: Vec<u8>,
        purpose: &str,
        target: &str,
    ) -> Result<String> {
        let size = bytes.len().to_string();
        let digest = Self::sha256_hash(&bytes);
        let binding = json!({"purpose":purpose,"target":target,"sizeBytes":size,"sha256":digest});
        let request_id = Uuid::new_v4().to_string();
        let v = self
            .v5(
                Method::POST,
                "uploads",
                &[("requestId", &request_id)],
                Some(binding),
            )
            .await?;
        let name = field(&v, "name")?;
        let path = resource("uploads", id(name, "uploads")?)?;
        if v["purpose"] != purpose
            || v["target"] != target
            || v["sha256"] != digest
            || v["sizeBytes"] != size
            || v["state"] != "PENDING"
            || (purpose == "KMS_RESTORE" && name != format!("uploads/kms-restore-{request_id}"))
        {
            return Err(bad());
        }
        let res = self
            .v5_send(
                Method::PUT,
                &format!("media/v5/{path}"),
                &[],
                Some(bytes),
                "application/octet-stream",
            )
            .await?;
        let receipt: Value = serde_json::from_slice(
            &read_bounded_response_body(res, 65536, "Upload receipt").await?,
        )
        .map_err(|_| bad())?;
        if receipt["name"] != name
            || receipt["sha256"] != digest
            || receipt["sizeBytes"] != size
            || receipt["state"] != "READY"
        {
            return Err(bad());
        }
        Ok(name.into())
    }
    pub(in crate::admin) async fn v5_archive_import(
        &self,
        bytes: Vec<u8>,
        iam: bool,
    ) -> Result<(usize, usize)> {
        let (purpose, target) = if iam {
            ("IAM_IMPORT", "iamImports")
        } else {
            ("BUCKET_METADATA_IMPORT", "bucketMetadataImports")
        };
        let upload = self.v5_upload(bytes, purpose, target).await?;
        let preview = self
            .v5_completed(target, json!({"upload":upload,"validateOnly":true}))
            .await?;
        if field(&preview, "failed")? != "0" {
            return Err(Error::Conflict("Archive validation failed".into()));
        }
        let report = self
            .v5_completed(
                target,
                json!({"upload":upload,"validateOnly":false,"planId":field(&preview,"planId")?}),
            )
            .await?;
        if field(&report, "failed")? != "0" || report.get("unconfirmed").is_some_and(|v| v != "0") {
            return Err(Error::General(
                "Archive was only partially applied. Check the destination before retrying.".into(),
            ));
        }
        Ok((
            field(&report, "applied")?.parse().map_err(|_| bad())?,
            field(&report, "skipped")?.parse().map_err(|_| bad())?,
        ))
    }
    pub(in crate::admin) async fn v5_inspect(
        &self,
        r: InspectArchiveTransportRequest,
        dir: &std::path::Path,
    ) -> Result<EncryptedInspectArchive> {
        let upload = self
            .v5_upload(
                r.public_key_pem.into_bytes(),
                "INSPECTION_PUBLIC_KEY",
                "inspectionArchives",
            )
            .await?;
        let v=self.v5_completed("inspectionArchives",json!({"targets":[{"bucket":r.bucket,"object":r.object}],"encryptionKeyRef":upload})).await?;
        let bytes = self
            .v5_download(
                &v,
                INSPECT_ARCHIVE_CONTENT_TYPE,
                r.max_bytes.min(MAX_INSPECT_ARCHIVE_BYTES),
            )
            .await?;
        let mut file = tempfile::NamedTempFile::new_in(dir)
            .map_err(|_| Error::InvalidPath("Cannot create private inspection archive".into()))?;
        file.write_all(&bytes)?;
        file.rewind()?;
        Ok(EncryptedInspectArchive {
            file,
            bytes: bytes.len() as u64,
        })
    }
    pub(in crate::admin) async fn v5_diff(
        &self,
        bucket: &str,
        prefix: Option<&str>,
    ) -> Result<ReplicationDiff> {
        let mut body = json!({"bucket":bucket});
        if let Some(prefix) = prefix {
            body["prefix"] = json!(prefix)
        }
        let v = self.v5_completed("replicationDiffs", body).await?;
        let bytes = self
            .v5_download(&v, "application/json", MAX_REPLICATION_DIFF_RESPONSE_BYTES)
            .await?;
        let report: Value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
        if report["bucket"] != bucket || report["prefix"] != prefix.unwrap_or_default() {
            return Err(bad());
        }
        let entries = report["entries"]
            .as_array()
            .ok_or_else(bad)?
            .iter()
            .map(|e| {
                Ok(rc_core::admin::ReplicationDiffEntry {
                    object: field(e, "object")?.into(),
                    version_id: e["versionId"].as_str().map(String::from),
                    size_bytes: field(e, "sizeBytes")?.parse().map_err(|_| bad())?,
                    delete_marker: e["deleteMarker"].as_bool().ok_or_else(bad)?,
                    replication_status: field(e, "replicationStatus")?.into(),
                    last_modified: serde_json::from_value(e["lastModified"].clone())?,
                    extra: self.diff_extensions(
                        e,
                        &[
                            "object",
                            "versionId",
                            "sizeBytes",
                            "deleteMarker",
                            "replicationStatus",
                            "lastModified",
                        ],
                    )?,
                })
            })
            .collect::<Result<_>>()?;
        Ok(ReplicationDiff {
            entries,
            is_truncated: report["truncated"].as_bool().ok_or_else(bad)?,
            scanned_versions: field(&report, "scannedVersions")?
                .parse()
                .map_err(|_| bad())?,
            extra: self.diff_extensions(
                &report,
                &[
                    "bucket",
                    "prefix",
                    "entries",
                    "truncated",
                    "scannedVersions",
                ],
            )?,
        })
    }
}
