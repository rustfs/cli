use super::*;
use uuid::Uuid;

fn sites(v: &Value) -> Result<&Vec<Value>> {
    v["sites"].as_array().ok_or_else(bad)
}
fn site<'a>(v: &'a Value, key: &str) -> Result<&'a Value> {
    let mut found = sites(v)?.iter().filter(|s| {
        s["displayName"] == key
            || s["name"] == format!("replicationSites/{key}")
            || s["name"] == key
    });
    let row = found
        .next()
        .ok_or_else(|| Error::NotFound("Replication site not found".into()))?;
    if found.next().is_some() {
        return Err(Error::Conflict("Ambiguous site selector".into()));
    }
    Ok(row)
}

fn keep_fields(v: &mut Value, fields: &[&str]) -> Result<()> {
    let obj = v.as_object_mut().ok_or_else(bad)?;
    obj.retain(|k, _| fields.contains(&k.as_str()));
    Ok(())
}
fn counters(v: &Value, fields: &[&str]) -> Result<()> {
    for k in fields {
        let text = field(v, k)?;
        if text.parse::<u64>().map_err(|_| bad())?.to_string() != text {
            return Err(bad());
        }
    }
    Ok(())
}
fn resync_state(row: &Value) -> Result<()> {
    if !matches!(
        field(row, "state")?,
        "PENDING"
            | "RUNNING"
            | "COMPLETED"
            | "FAILED"
            | "CANCELLING"
            | "CANCELLED"
            | "CONFLICT"
            | "UNKNOWN"
    ) {
        return Err(bad());
    }
    Ok(())
}
fn validate_resync(v: &mut Value) -> Result<()> {
    id(field(v, "name")?, "siteResyncs")?;
    id(field(v, "site")?, "replicationSites")?;
    revision(v)?;
    keep_fields(
        v,
        &[
            "name",
            "site",
            "etag",
            "progress",
            "pendingBuckets",
            "runningBuckets",
            "failedBuckets",
            "canceledBuckets",
            "replicatedObjects",
            "replicatedBytes",
            "failedObjects",
            "failedBytes",
            "buckets",
            "nextPageToken",
        ],
    )?;
    counters(
        v,
        &[
            "pendingBuckets",
            "runningBuckets",
            "failedBuckets",
            "canceledBuckets",
            "replicatedObjects",
            "replicatedBytes",
            "failedObjects",
            "failedBytes",
        ],
    )?;
    let progress = &mut v["progress"];
    resync_state(progress)?;
    counters(progress, &["completed", "total"])?;
    keep_fields(progress, &["state", "completed", "total", "updateTime"])?;
    for row in v["buckets"].as_array_mut().ok_or_else(bad)? {
        field(row, "bucket")?;
        resync_state(row)?;
        counters(
            row,
            &[
                "replicatedObjects",
                "replicatedBytes",
                "failedObjects",
                "failedBytes",
            ],
        )?;
        keep_fields(
            row,
            &[
                "bucket",
                "state",
                "reason",
                "replicatedObjects",
                "replicatedBytes",
                "failedObjects",
                "failedBytes",
                "updateTime",
            ],
        )?;
        if let Some(reason) = row.get("reason")
            && !matches!(
                reason.as_str(),
                Some("RESYNC_CONFLICT" | "REPLICATION_FAILED")
            )
        {
            return Err(bad());
        }
    }
    Ok(())
}
impl AdminClient {
    pub async fn v5_site_info(&self) -> Result<Value> {
        let mut topology = self.v5_get("siteReplication").await?;
        if topology["name"] != "siteReplication" || !topology["enabled"].is_boolean() {
            return Err(bad());
        }
        revision(&topology)?;
        keep_fields(
            &mut topology,
            &[
                "name",
                "enabled",
                "localSite",
                "replicateIlmExpiry",
                "sites",
                "etag",
            ],
        )?;
        for row in topology["sites"].as_array_mut().ok_or_else(bad)? {
            id(field(row, "name")?, "replicationSites")?;
            field(row, "displayName")?;
            field(row, "s3Endpoint")?;
            revision(row)?;
            keep_fields(
                row,
                &[
                    "name",
                    "displayName",
                    "s3Endpoint",
                    "adminEndpoint",
                    "state",
                    "etag",
                ],
            )?;
            if row
                .as_object()
                .ok_or_else(bad)?
                .values()
                .any(|v| !v.is_string())
            {
                return Err(bad());
            }
        }
        Ok(topology)
    }
    pub(in crate::admin) async fn v5_peer_info(&self) -> Result<SiteReplicationInfo> {
        let current = self.v5_site_info().await?;
        let peers = sites(&current)?
            .iter()
            .map(|row| {
                Ok(json!({
                    "name":field(row,"displayName")?,
                    "deploymentID":id(field(row,"name")?,"replicationSites")?,
                    "endpoint":field(row,"s3Endpoint")?,
                    "apiVersion":"v5",
                    "etag":revision(row)?,
                    "adminEndpoint":row["adminEndpoint"]
                }))
            })
            .collect::<Result<Vec<_>>>()?;
        serde_json::from_value(json!({
            "enabled":current["enabled"],
            "name":"siteReplication",
            "sites":peers,
            "apiVersion":"v5"
        }))
        .map_err(|_| bad())
    }
    pub async fn v5_add_sites(
        &self,
        aliases: &[Alias],
        inputs: &[PeerSiteSpec],
        expiry: bool,
    ) -> Result<Value> {
        if aliases.len() != inputs.len() || aliases.is_empty() {
            return Err(Error::Config("Each site needs one configured alias".into()));
        }
        let rows = aliases
            .iter()
            .zip(inputs)
            .map(|(alias, site)| {
                if site.skip_tls_verify {
                    return Err(Error::Config(
                        "Site replication requires verified TLS".into(),
                    ));
                }
                let admin = alias
                    .resolve_admin_endpoint(None)?
                    .ok_or_else(|| Error::Config("Missing management endpoint".into()))?;
                if admin.path() != "/" {
                    return Err(Error::Config(format!(
                        "Site replication management endpoint for alias '{}' must be an origin without a path prefix",
                        alias.name
                    )));
                }
                let mut creds = json!({"accessKey":site.access_key,"secretKey":site.secret_key});
                if !site.ca_cert_pem.is_empty() {
                    creds["dataCaCertPem"] = json!(site.ca_cert_pem)
                }
                Ok(json!({
                    "displayName":site.name,
                    "s3Endpoint":site.endpoint.trim_end_matches('/'),
                    "adminEndpoint":admin.origin().ascii_serialization(),
                    "credentials":creds
                }))
            })
            .collect::<Result<Vec<_>>>()?;
        let topology = self.v5_site_info().await?;
        let body = json!({
            "sites":rows,
            "etag":revision(&topology)?,
            "requestId":Uuid::new_v4().to_string()
        });
        let result = operation(self.v5_post("siteReplication:addSites", body).await?)?;
        if expiry {
            if result["done"] != true {
                return Err(Error::General(format!(
                    "Site addition {} is pending. Check it before enabling ILM expiry.",
                    field(&result, "name")?
                )));
            }
            let current = self.v5_site_info().await?;
            self.v5(Method::PATCH,"siteReplication",&[("updateMask","replicateIlmExpiry")],Some(json!({"name":"siteReplication","etag":revision(&current)?,"replicateIlmExpiry":true}))).await.map_err(|_|Error::General("Sites added. Check ILM expiry replication separately.".into()))?;
        }
        Ok(result)
    }
    pub(in crate::admin) async fn v5_edit_site(
        &self,
        peer: &SiteReplicationPeer,
    ) -> Result<ReplicateEditStatus> {
        if peer.skip_tls_verify() == Some(true) || peer.ca_cert_pem().is_some_and(|v| !v.is_empty())
        {
            return Err(Error::Config(
                "Register the verified management endpoint before editing the site".into(),
            ));
        }
        let raw = serde_json::to_value(peer)?;
        let key = peer.deployment_id().ok_or_else(bad)?;
        let path = resource("replicationSites", key)?;
        let body = json!({"name":format!("replicationSites/{key}"),"etag":revision(&raw)?,"displayName":peer.name().ok_or_else(bad)?,"s3Endpoint":peer.endpoint().ok_or_else(bad)?});
        let result = self
            .v5(
                Method::PATCH,
                &path,
                &[("updateMask", "displayName,s3Endpoint")],
                Some(body),
            )
            .await?;
        if result["name"] != path {
            return Err(unknown_write());
        }
        Ok(ReplicateEditStatus {
            success: true,
            status: "Updated".into(),
            api_version: "v5".into(),
            ..Default::default()
        })
    }
    pub async fn v5_site_resync(
        &self,
        key: &str,
        action: SiteReplicationResyncOperation,
    ) -> Result<Value> {
        let mut current = if matches!(action, SiteReplicationResyncOperation::Start) {
            let info = self.v5_site_info().await?;
            let peer = field(site(&info, key)?, "name")?;
            if peer == field(&info, "localSite")? {
                return Err(Error::Config("Cannot resync the local site".into()));
            }
            let v = self.v5_post("siteResyncs", json!({"site":peer})).await?;
            if v["site"] != peer {
                return Err(unknown_write());
            }
            v
        } else {
            let key = key.strip_prefix("siteResyncs/").unwrap_or(key);
            let mut status = self.v5_resource("siteResyncs", key).await?;
            validate_resync(&mut status)?;
            if status["name"] != format!("siteResyncs/{key}") {
                return Err(bad());
            }
            if matches!(action, SiteReplicationResyncOperation::Cancel) {
                let result = self
                    .v5_post(
                        &format!("{}:cancel", resource("siteResyncs", key)?),
                        json!({"etag":revision(&status)?}),
                    )
                    .await?;
                if result["name"] != status["name"] || result["site"] != status["site"] {
                    return Err(unknown_write());
                }
                result
            } else {
                status
            }
        };
        validate_resync(&mut current).map_err(|e| {
            if matches!(action, SiteReplicationResyncOperation::Status) {
                e
            } else {
                unknown_write()
            }
        })?;
        let mut seen = std::collections::HashSet::new();
        while let Some(token) = current["nextPageToken"].as_str().filter(|t| !t.is_empty()) {
            if !seen.insert(token.to_owned()) || seen.len() > 1024 {
                return Err(bad());
            }
            let path = resource("siteResyncs", id(field(&current, "name")?, "siteResyncs")?)?;
            let mut page = self
                .v5(Method::GET, &path, &[("pageToken", token)], None)
                .await?;
            validate_resync(&mut page)?;
            if page["name"] != current["name"]
                || page["site"] != current["site"]
                || page["etag"] != current["etag"]
            {
                return Err(bad());
            }
            current["buckets"]
                .as_array_mut()
                .ok_or_else(bad)?
                .append(page["buckets"].as_array_mut().ok_or_else(bad)?);
            current["nextPageToken"] = page["nextPageToken"].take();
        }
        Ok(current)
    }
    pub async fn v5_remove_sites(&self, selectors: &[String], all: bool) -> Result<Value> {
        let topology = self.v5_site_info().await?;
        let selected = if all {
            sites(&topology)?.iter().collect()
        } else {
            selectors
                .iter()
                .map(|s| site(&topology, s))
                .collect::<Result<Vec<_>>>()?
        };
        let names = selected
            .iter()
            .map(|s| field(s, "name"))
            .collect::<Result<Vec<_>>>()?;
        let mut body = json!({"sites":names,"etag":revision(&topology)?,"validateOnly":true});
        let preview = operation(
            self.v5_post("siteReplication:removeSites", body.clone())
                .await?,
        )?;
        body["planId"] = json!(field(&preview["response"], "planId")?);
        body["validateOnly"] = json!(false);
        body["requestId"] = json!(Uuid::new_v4().to_string());
        operation(self.v5_post("siteReplication:removeSites", body).await?)
    }
    pub async fn v5_site_repair(&self, request_id: Option<&str>) -> Result<Value> {
        let topology = self
            .v5(Method::GET, "siteReplication", &[("view", "HEALTH")], None)
            .await?;
        let local = field(&topology, "localSite")?;
        let mut names = sites(&topology)?
            .iter()
            .map(|s| field(s, "name"))
            .collect::<Result<Vec<_>>>()?;
        names.retain(|n| *n != local);
        let mut body = json!({"sites":names,"validateOnly":request_id.is_none()});
        if let Some(key) = request_id {
            body["requestId"] = json!(key);
        }
        operation(self.v5_post("siteReplication:repair", body).await?)
    }
    pub(in crate::admin) async fn v5_site_status(
        &self,
        options: &SiteStatusOptions,
    ) -> Result<Value> {
        let mut base_query: Vec<(&str, &str)> = Vec::new();
        for (key, value) in [
            ("site", options.site.as_deref()),
            ("bucket", options.bucket.as_deref()),
            ("policy", options.policy.as_deref()),
            ("user", options.user.as_deref()),
            ("group", options.group.as_deref()),
        ] {
            if let Some(value) = value {
                if value.is_empty() {
                    return Err(Error::Config(format!(
                        "Site replication status filter '{key}' must not be empty"
                    )));
                }
                base_query.push((key, value));
            }
        }
        let mut status = self
            .v5(Method::GET, "siteReplication/status", &base_query, None)
            .await?;
        let mut seen = std::collections::HashSet::new();
        while let Some(token) = status
            .get("nextPageToken")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if !seen.insert(token.to_owned()) || seen.len() > 1024 {
                return Err(bad());
            }
            let mut page_query = base_query.clone();
            page_query.push(("pageToken", token));
            let mut page = self
                .v5(Method::GET, "siteReplication/status", &page_query, None)
                .await?;
            status["drift"]
                .as_array_mut()
                .ok_or_else(bad)?
                .append(page["drift"].as_array_mut().ok_or_else(bad)?);
            status["nextPageToken"] = page["nextPageToken"].take();
        }
        Ok(status)
    }
}
