use super::*;

fn pool_id(name: &str) -> Result<&str> {
    let key = name.strip_prefix("pools/").unwrap_or(name);
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::InvalidPath(
            "Use a stable pools/<id> from admin pool list".into(),
        ));
    }
    Ok(key)
}

pub(in crate::admin) fn operation(v: Value) -> Result<Value> {
    let name = field(&v, "name").map_err(|_| unknown_write())?;
    id(name, "operations").map_err(|_| unknown_write())?;
    let done = v["done"].as_bool().ok_or_else(unknown_write)?;
    if v.get("error").is_some_and(|e| !e.is_null())
        || matches!(
            v["metadata"]["state"].as_str(),
            Some("PARTIAL" | "FAILED" | "CANCELLED" | "ABORTED")
        )
    {
        return Err(Error::General(format!(
            "Admin operation {name} failed. Inspect its status before retrying."
        )));
    }
    if !done && v.get("response").is_some() {
        return Err(bad());
    }
    Ok(v)
}

impl AdminClient {
    /// Read one operation without resubmitting its original mutation.
    pub async fn v5_operation(&self, name: &str) -> Result<Value> {
        let key = name.strip_prefix("operations/").unwrap_or(name);
        let v = self.v5_resource("operations", key).await?;
        if !v["done"].is_boolean() {
            return Err(bad());
        }
        Ok(v)
    }

    pub async fn v5_scanner(&self, reset: bool) -> Result<Value> {
        let scanner = self.v5_get("scanner").await?;
        if !reset {
            return Ok(scanner);
        }
        operation(self.v5_post("scanner:resetCycle",json!({"etag":revision(&scanner)?,"reason":"Operator requested a full scanner cycle via rc"})).await?)
    }
    pub async fn v5_pool(&self, pool: Option<&str>) -> Result<Value> {
        if let Some(p) = pool {
            return self.v5_resource("pools", pool_id(p)?).await;
        }
        Ok(json!({"pools":self.pages("pools","pools",&[("view","OPERATIONS")],None).await?}))
    }
    pub async fn v5_decommission(&self, pool: Option<&str>, action: &str) -> Result<Value> {
        let name = pool.map(pool_id).transpose()?.map(|p| format!("pools/{p}"));
        if action == "start" {
            let name = name.ok_or_else(bad)?;
            let topology = self
                .v5(Method::GET, "pools", &[("view", "OPERATIONS")], None)
                .await?;
            return self
                .v5_post(
                    "decommissions",
                    json!({"pools":[name],"etag":field(&topology,"snapshotEtag")?}),
                )
                .await;
        }
        let q = name.as_deref().map(|n| [("pool", n)]);
        let records = self
            .pages(
                "decommissions",
                "decommissions",
                q.as_ref().map_or(&[], |q| q.as_slice()),
                None,
            )
            .await?;
        if action == "status" {
            return Ok(json!({"decommissions":records}));
        }
        let [record] = records.as_slice() else {
            return Err(Error::Conflict(
                "Expected exactly one decommission for this pool".into(),
            ));
        };
        if !matches!(action, "clear" | "cancel")
            || record["pools"] != json!([name.ok_or_else(bad)?])
        {
            return Err(bad());
        }
        let path = resource(
            "decommissions",
            id(field(record, "name")?, "decommissions")?,
        )?;
        self.v5_post(
            &format!("{path}:{action}"),
            json!({"etag":revision(record)?}),
        )
        .await
    }
    pub async fn v5_rebalance(&self, action: &str) -> Result<Value> {
        match action {
            "start" => operation(self.v5_post("cluster:startRebalance", json!({})).await?),
            "status" => self.v5_get("rebalance").await,
            "stop" => {
                let v = self.v5_get("rebalance").await?;
                let path = resource("operations", id(field(&v, "operation")?, "operations")?)?;
                self.v5_post(&format!("{path}:cancel"), json!({})).await
            }
            _ => Err(bad()),
        }
    }
    pub(in crate::admin) fn heal_body(r: &HealStartRequest) -> Result<Value> {
        if r.prefix.is_some() && r.bucket.as_deref().is_none_or(str::is_empty) {
            return Err(Error::InvalidPath(
                "Heal prefix requires a bucket target".into(),
            ));
        }

        let mut body = json!({"options":{"scanMode":r.scan_mode.to_string(),"recursive":r.recursive||r.prefix.is_none(),"remove":r.remove,"recreate":r.recreate,"dryRun":r.dry_run}});
        if let Some(bucket) = &r.bucket {
            body["bucket"] = json!(bucket);
        }
        if let Some(prefix) = &r.prefix {
            body["prefix"] = json!(prefix);
        }
        Ok(body)
    }
    pub async fn v5_heal_start(&self, r: &HealStartRequest) -> Result<Value> {
        let mut job = self.v5_post("healJobs", Self::heal_body(r)?).await?;
        job["client_token"] = json!(id(field(&job, "name")?, "healJobs")?);
        Ok(job)
    }
    pub async fn v5_heal(
        &self,
        token: Option<&str>,
        bucket: Option<&str>,
        prefix: Option<&str>,
        stop: bool,
    ) -> Result<Value> {
        if prefix.is_some() && bucket.is_none_or(str::is_empty) {
            return Err(Error::InvalidPath(
                "Heal prefix requires a bucket target".into(),
            ));
        }
        let Some(token) = token else {
            if stop || bucket.is_some() || prefix.is_some() {
                return Err(Error::InvalidPath(
                    "Provide --client-token from the v5 heal job".into(),
                ));
            }
            return self.v5_get("backgroundHeal").await;
        };
        let key = token.strip_prefix("healJobs/").unwrap_or(token);
        let job = self.v5_resource("healJobs", key).await?;
        if bucket.is_some_and(|b| job["bucket"] != b) || prefix.is_some_and(|p| job["prefix"] != p)
        {
            return Err(Error::Conflict(
                "Heal job target differs from the requested target".into(),
            ));
        }
        if !stop {
            return Ok(job);
        }
        let path = resource("healJobs", key)?;
        let receipt = self
            .v5_post(&format!("{path}:cancel"), json!({"etag":revision(&job)?}))
            .await?;
        if receipt["accepted"] != true {
            return Err(Error::Conflict("Heal cancellation not accepted".into()));
        }
        Ok(receipt)
    }
    pub async fn v5_node_action(&self, action: &str) -> Result<Value> {
        if !matches!(action, "freeze" | "unfreeze" | "stop" | "restart") {
            return Err(bad());
        }
        let cluster = self.v5_get("cluster").await?;
        let [node] = cluster["nodes"].as_array().ok_or_else(bad)?.as_slice() else {
            return Err(Error::InvalidPath(
                "Select an explicit node for a multi-node cluster".into(),
            ));
        };
        let path = resource("nodes", id(field(node, "name")?, "nodes")?)?;
        let receipt=self.v5_post(&format!("{path}:{action}"),json!({"etag":revision(node)?,"reason":format!("Operator requested {action} via rc")})).await?;
        let expected = match action {
            "freeze" => "FROZEN",
            "unfreeze" => "UNFROZEN",
            _ => "REQUESTED",
        };
        if receipt["accepted"] != true || receipt["state"] != expected {
            return Err(Error::Conflict(
                "Node action not confirmed. Check its status before retrying.".into(),
            ));
        }
        Ok(receipt)
    }
}

impl AdminClient {
    pub async fn v5_module_switches(
        &self,
        changes: Option<(Option<bool>, Option<bool>)>,
        dry_run: bool,
    ) -> Result<Value> {
        let current = self.v5_get("moduleSwitches").await?;
        let Some((notify, audit)) = changes else {
            return Ok(current);
        };
        let mut switches = Vec::new();
        for (name, setting) in [("NOTIFY", notify), ("AUDIT", audit)] {
            if let Some(enabled) = setting {
                switches.push(json!({"module":name,"enabled":enabled}));
            }
        }
        if switches.is_empty() {
            return Err(Error::InvalidPath("Select --notify or --audit".into()));
        }
        if dry_run {
            return Ok(json!({"dryRun":true,"current":current,"switches":switches}));
        }
        self.v5(
            Method::PATCH,
            "moduleSwitches",
            &[("updateMask", "switches")],
            Some(json!({"name":"moduleSwitches","etag":revision(&current)?,"switches":switches})),
        )
        .await
    }
    pub async fn v5_config_restore(&self, key: &str, dry_run: bool) -> Result<Value> {
        let key = key.strip_prefix("configRevisions/").unwrap_or(key);
        let current = self.v5_get("configuration").await?;
        let path = resource("configRevisions", key)?;
        operation(self.v5_post(&format!("{path}:restore"),json!({"validateOnly":dry_run,"etag":revision(&current)?,"requestId":uuid::Uuid::new_v4().to_string()})).await?)
    }

    pub(in crate::admin) async fn directives(&self, key: Option<&str>) -> Result<ConfigDocument> {
        let query = key.map(|key| [("key", key)]);
        let v = self
            .v5(
                Method::GET,
                "configuration/directives",
                query.as_ref().map_or(&[], |v| v.as_slice()),
                None,
            )
            .await?;
        Ok(ConfigDocument {
            content: v["directives"].as_str().ok_or_else(bad)?.into(),
            etag: revision(&v)?.into(),
        })
    }
    pub(in crate::admin) async fn write_directives(
        &self,
        mode: &str,
        directives: &str,
        etag: &str,
    ) -> Result<ConfigMutationResult> {
        let v=self.v5(Method::PUT,"configuration/directives",&[],Some(json!({"mode":mode,"directives":directives,"etag":etag,"requestId":uuid::Uuid::new_v4().to_string()}))).await?;
        Ok(ConfigMutationResult {
            applied_dynamically: !v["restartRequired"].as_bool().ok_or_else(bad)?,
        })
    }
}
