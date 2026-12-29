use super::*;
use rc_core::lifecycle::{HourlyLifecycleFilter, LifecycleRuleStatus};
use rc_core::replication::{BucketTarget, RemoteTargetUpdateGroup as Change};

fn decimal(v: &Value, key: &str) -> Result<Option<u64>> {
    v.get(key)
        .map(|_| field(v, key)?.parse().map_err(|_| bad()))
        .transpose()
}
fn hourly_rule(v: &Value) -> Result<HourlyLifecycleRule> {
    let bound = |key| {
        decimal(v, key)?
            .map(|n| i64::try_from(n).map_err(|_| bad()))
            .transpose()
    };
    Ok(HourlyLifecycleRule {
        id: field(v, "id")?.into(),
        status: if v["enabled"].as_bool().ok_or_else(bad)? {
            LifecycleRuleStatus::Enabled
        } else {
            LifecycleRuleStatus::Disabled
        },
        hours: serde_json::from_value(v["expireHours"].clone())?,
        filter: HourlyLifecycleFilter {
            prefix: v["prefix"].as_str().map(String::from),
            tags: v
                .get("tags")
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default(),
            object_size_greater_than: bound("objectSizeGreaterThan")?,
            object_size_less_than: bound("objectSizeLessThan")?,
        },
    })
}
fn encode_rule(rule: &HourlyLifecycleRule) -> Value {
    let mut v = json!({"id":rule.id,"enabled":matches!(rule.status,LifecycleRuleStatus::Enabled),"expireHours":rule.hours,"tags":rule.filter.tags});
    if let Some(p) = &rule.filter.prefix {
        v["prefix"] = json!(p);
    }
    if let Some(n) = rule.filter.object_size_greater_than {
        v["objectSizeGreaterThan"] = json!(n.to_string());
    }
    if let Some(n) = rule.filter.object_size_less_than {
        v["objectSizeLessThan"] = json!(n.to_string());
    }
    v
}
fn target_path(bucket: &str) -> Result<String> {
    Ok(format!(
        "{}/replicationTargets",
        resource("buckets", bucket)?
    ))
}
fn target_row(v: &Value, bucket: &str) -> Result<BucketTarget> {
    let s = &v["source"];
    let opts = &v["options"];
    let endpoint = field(s, "endpoint")?;
    let host = endpoint
        .strip_prefix("https://")
        .or_else(|| endpoint.strip_prefix("http://"))
        .ok_or_else(bad)?;
    Ok(BucketTarget {
        source_bucket: bucket.into(),
        endpoint: host.trim_end_matches('/').into(),
        secure: endpoint.starts_with("https://"),
        target_bucket: field(s, "bucket")?.into(),
        arn: field(v, "arn")?.into(),
        target_type: "replication".into(),
        api: "s3v4".into(),
        skip_tls_verify: opts["skipTlsVerify"].as_bool(),
        region: s["region"].as_str().unwrap_or_default().into(),
        replication_sync: opts["replicationSync"].as_bool().unwrap_or_default(),
        bandwidth_limit: opts["bandwidthLimit"].as_i64().unwrap_or_default(),
        disable_proxy: opts["disableProxy"].as_bool().unwrap_or_default(),
        path: opts["path"].as_str().unwrap_or_default().into(),
        health_check_duration: decimal(opts, "healthCheckDuration")?.unwrap_or_default(),
        storage_class: opts["storageClass"].as_str().unwrap_or_default().into(),
        ..Default::default()
    })
}
impl AdminClient {
    pub(in crate::admin) async fn v5_hourly(
        &self,
        bucket: &str,
        change: Option<(&str, &[HourlyLifecycleRule])>,
    ) -> Result<HourlyLifecycleConfiguration> {
        let path = format!("{}/hourlyLifecycle", resource("buckets", bucket)?);
        let name = format!("buckets/{bucket}/hourlyLifecycle");
        let v = if let Some((rev, rules)) = change {
            let body = json!({"name":name,"etag":format!("\"{rev}\""),"rules":rules.iter().map(encode_rule).collect::<Vec<_>>()});
            self.v5(Method::PATCH, &path, &[("updateMask", "rules")], Some(body))
                .await?
        } else {
            self.v5_get(&path).await?
        };
        if field(&v, "name")? != name {
            return Err(bad());
        }
        Ok(HourlyLifecycleConfiguration {
            version: HOURLY_LIFECYCLE_VERSION,
            revision: revision(&v)?.trim_matches('"').to_string(),
            rules: v["rules"]
                .as_array()
                .ok_or_else(bad)?
                .iter()
                .map(hourly_rule)
                .collect::<Result<_>>()?,
        })
    }
    pub(in crate::admin) async fn v5_quota(
        &self,
        bucket: &str,
        change: Option<u64>,
    ) -> Result<BucketQuota> {
        let path = format!("{}/quota", resource("buckets", bucket)?);
        let mut v = self.v5_get(&path).await?;
        if field(&v, "name")? != format!("buckets/{bucket}/quota") {
            return Err(bad());
        }
        if let Some(bytes) = change {
            let etag = revision(&v)?;
            v = if bytes == 0 {
                self.v5_post(&format!("{path}:clear"), json!({"etag":etag}))
                    .await?
            } else {
                self.v5(
                    Method::PATCH,
                    &path,
                    &[("updateMask", "limitBytes")],
                    Some(json!({"name":v["name"],"etag":etag,"limitBytes":bytes.to_string()})),
                )
                .await?
            };
            if field(&v, "reloadState")? != "COMPLETE" {
                return Err(Error::General("Quota was saved but reload was not confirmed. Check the quota before retrying.".into()));
            }
        }
        Ok(BucketQuota {
            bucket: bucket.into(),
            quota: decimal(&v, "limitBytes")?,
            size: decimal(&v, "usedBytes")?,
            quota_type: field(&v, "mode")?.into(),
        })
    }
    async fn v5_targets(&self, bucket: &str) -> Result<Vec<Value>> {
        self.pages(&target_path(bucket)?, "replicationTargets", &[], None)
            .await
    }
    pub(in crate::admin) async fn v5_list_targets(
        &self,
        bucket: &str,
    ) -> Result<Vec<BucketTarget>> {
        self.v5_targets(bucket)
            .await?
            .iter()
            .map(|v| target_row(v, bucket))
            .collect()
    }
    async fn v5_target(&self, bucket: &str, arn: &str) -> Result<Option<(String, Value)>> {
        let rows = self.v5_targets(bucket).await?;
        let mut matches = rows.into_iter().filter(|v| v["arn"] == arn);
        let Some(v) = matches.next() else {
            return Ok(None);
        };
        if matches.next().is_some() {
            return Err(bad());
        }
        let path = target_path(bucket)?;
        let key = id(field(&v, "name")?, &path)?;
        Ok(Some((resource(&path, key)?, v)))
    }
    pub(in crate::admin) async fn v5_remove_target(&self, bucket: &str, arn: &str) -> Result<()> {
        let Some((path, v)) = self.v5_target(bucket, arn).await? else {
            return Ok(());
        };
        self.v5(Method::DELETE, &path, &[("etag", revision(&v)?)], None)
            .await
            .map(|_| ())
    }
    pub(in crate::admin) async fn v5_write_target(
        &self,
        bucket: &str,
        t: BucketTarget,
        changes: Option<&[Change]>,
    ) -> Result<String> {
        let changed = |c| changes.is_none_or(|l| l.contains(&c));
        let mut body = json!({});
        let mut options = json!({});
        if changed(Change::Connection) {
            let creds = t
                .credentials
                .ok_or_else(|| Error::General("Replication target requires credentials".into()))?;
            let endpoint = format!(
                "{}://{}",
                if t.secure { "https" } else { "http" },
                t.endpoint
            );
            body["source"] = json!({"provider":"S3","endpoint":endpoint,"bucket":t.target_bucket});
            if !t.region.is_empty() {
                body["source"]["region"] = json!(t.region)
            }
            body["credentials"] =
                json!({"accessKey":creds.access_key,"secretKey":creds.secret_key});
            if let Some(skip) = t.skip_tls_verify {
                options["skipTlsVerify"] = json!(skip)
            }
            if let Some(pem) = t.ca_cert_pem {
                options["caCertPem"] = json!(pem)
            }
        }
        if changed(Change::Sync) {
            options["replicationSync"] = json!(t.replication_sync)
        }
        if changed(Change::Bandwidth) {
            options["bandwidthLimit"] = json!(t.bandwidth_limit)
        }
        if changed(Change::Proxy) {
            options["disableProxy"] = json!(t.disable_proxy)
        }
        if changed(Change::Path) && (!t.path.is_empty() || changes.is_some()) {
            options["path"] = json!(t.path)
        }
        if changed(Change::HealthCheck) && (t.health_check_duration != 0 || changes.is_some()) {
            options["healthCheckDuration"] = json!(t.health_check_duration.to_string())
        }
        if changes.is_none() && !t.storage_class.is_empty() {
            options["storageClass"] = json!(t.storage_class)
        }
        if options != json!({}) {
            body["options"] = options;
        }
        let v = if changes.is_some() {
            let mask = body
                .as_object()
                .ok_or_else(bad)?
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .join(",");
            if mask.is_empty() {
                return Err(Error::General("No target changes selected".into()));
            }
            let (path, current) = self
                .v5_target(bucket, &t.arn)
                .await?
                .ok_or_else(|| Error::NotFound("Replication target".into()))?;
            if changed(Change::Connection)
                && current["options"]["hasCaCert"] == true
                && body["options"].get("caCertPem").is_none()
            {
                return Err(Error::InvalidPath(
                    "Provide the target CA certificate to change this connection".into(),
                ));
            }
            body["name"] = current["name"].clone();
            body["etag"] = json!(revision(&current)?);
            self.v5(Method::PATCH, &path, &[("updateMask", &mask)], Some(body))
                .await?
        } else {
            self.v5_post(&target_path(bucket)?, body).await?
        };
        let arn = field(&v, "arn")?;
        if changes.is_some() && arn != t.arn {
            return Err(bad());
        }
        Ok(arn.into())
    }
}
