use super::*;

fn pool_id(name: &str) -> Result<&str> {
    let key = name.strip_prefix("pools/").unwrap_or(name);
    if key.len() != 64
        || !key
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(Error::InvalidPath(
            "Use a stable pools/<id> from admin pool list".into(),
        ));
    }
    Ok(key)
}

fn select_pool<'a>(rows: &'a [Value], selector: &str, by_id: bool) -> Result<&'a Value> {
    let (key, expected) = if let Ok(id) = pool_id(selector) {
        ("name", json!(format!("pools/{id}")))
    } else if by_id {
        (
            "poolIndex",
            json!(
                selector
                    .parse::<usize>()
                    .map_err(|_| Error::InvalidPath("Expected a zero-based pool index".into()))?
            ),
        )
    } else {
        (
            "endpointSetHash",
            json!(format!(
                "sha256:{}",
                hex::encode(Sha256::digest(selector.as_bytes()))
            )),
        )
    };
    let mut matches = rows.iter().filter(|row| row[key] == expected);
    let row = matches
        .next()
        .ok_or_else(|| Error::NotFound("Pool".into()))?;
    if matches.next().is_some() {
        return Err(Error::Conflict("Ambiguous pool selector".into()));
    }
    pool_id(id(field(row, "name")?, "pools")?)?;
    Ok(row)
}

fn check_decommission(value: Value, pool: &str, task: Option<&str>) -> Result<Value> {
    let name = field(&value, "name").map_err(|_| unknown_write())?;
    let state = value["progress"]["state"].as_str();
    if id(name, "decommissions").and_then(pool_id).is_err()
        || value["pools"] != json!([pool])
        || revision(&value).is_err()
        || match task {
            Some(expected) => name != expected || state != Some("CANCELLED"),
            None => !matches!(state, Some("RUNNING" | "QUEUED" | "COMPLETE")),
        }
    {
        return Err(unknown_write());
    }
    Ok(value)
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
    async fn pool_detail(&self, path: &str, selector: Option<&str>, by_id: bool) -> Result<Value> {
        let snapshot = self
            .v5(Method::GET, path, &[("view", "DETAIL")], None)
            .await?;
        field(&snapshot, "snapshotEtag")?;
        let rows = snapshot["pools"].as_array().ok_or_else(bad)?;
        for row in rows {
            pool_id(id(field(row, "name")?, "pools")?)?;
            field(row, "cmdline")?;
            row["id"].as_u64().ok_or_else(bad)?;
        }
        let Some(selector) = selector else {
            return Ok(snapshot);
        };
        let (field, value) =
            if let Ok(key) = pool_id(selector) {
                ("name", json!(format!("pools/{key}")))
            } else if by_id {
                (
                    "id",
                    json!(selector.parse::<u64>().map_err(|_| Error::InvalidPath(
                        "Expected a zero-based pool index".into()
                    ))?),
                )
            } else {
                ("cmdline", json!(selector))
            };
        let mut matches = rows.iter().filter(|row| row[field] == value);
        let row = matches
            .next()
            .ok_or_else(|| Error::NotFound("Pool".into()))?;
        if matches.next().is_some() {
            return Err(Error::Conflict("Ambiguous pool selector".into()));
        }
        Ok(row.clone())
    }

    pub async fn v5_pool_detail(&self, selector: Option<&str>, by_id: bool) -> Result<Value> {
        self.pool_detail("pools", selector, by_id).await
    }

    pub async fn v5_decommission_detail(
        &self,
        selector: Option<&str>,
        by_id: bool,
    ) -> Result<Value> {
        self.pool_detail("decommissions", selector, by_id).await
    }

    pub async fn v5_rebalance_detail(&self) -> Result<Value> {
        let status = self
            .v5(Method::GET, "rebalance", &[("view", "DETAIL")], None)
            .await?;
        if field(&status, "name")? != "rebalance" {
            return Err(bad());
        }
        if field(&status, "state")? != "NOT_STARTED" {
            let run = field(&status["detail"], "id")?;
            if field(&status, "operation")? != format!("operations/rebalance-{run}") {
                return Err(bad());
            }
        }
        Ok(status)
    }

    pub async fn v5_pool(&self, pool: Option<&str>) -> Result<Value> {
        if let Some(p) = pool {
            return self.v5_resource("pools", pool_id(p)?).await;
        }
        Ok(json!({"pools":self.pages("pools","pools",&[("view","OPERATIONS")],None).await?}))
    }

    pub async fn v5_pool_target(&self, pool: Option<&str>, by_id: bool) -> Result<Value> {
        let Some(target) = pool.filter(|s| pool_id(s).is_err()) else {
            return self.v5_pool(pool).await;
        };
        let rows = self
            .pages("pools", "pools", &[("view", "OPERATIONS")], None)
            .await?;
        Ok(select_pool(&rows, target, by_id)?.clone())
    }

    pub async fn v5_decommission(&self, pool: Option<&str>, action: &str) -> Result<Value> {
        if let Some(p) = pool {
            pool_id(p)?;
        }
        self.v5_decommission_target(pool, false, action).await
    }

    pub async fn v5_decommission_target(
        &self,
        pool: Option<&str>,
        by_id: bool,
        action: &str,
    ) -> Result<Value> {
        if action == "start" {
            let selectors = pool.ok_or_else(bad)?;
            let (rows, snapshot) = self
                .pages_with_snapshot("pools", "pools", &[("view", "OPERATIONS")], None)
                .await?;
            let etag = snapshot.ok_or_else(bad)?;
            let mut names = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for part in selectors.split(',') {
                if part.is_empty() {
                    return Err(Error::InvalidPath("Empty pool selector".into()));
                }
                let name = field(select_pool(&rows, part, by_id)?, "name")?;
                if !seen.insert(name) {
                    return Err(Error::InvalidPath("Duplicate pool selector".into()));
                }
                names.push(name);
            }
            // The server reserves the whole batch atomically and returns the first source's progress.
            let value = self
                .v5(
                    Method::POST,
                    "decommissions",
                    &[("requestId", &uuid::Uuid::new_v4().to_string())],
                    Some(json!({"pools":names,"etag":etag})),
                )
                .await?;
            return check_decommission(value, names[0], None);
        }
        let name = match pool {
            None => None,
            Some(p) => Some(if let Ok(key) = pool_id(p) {
                format!("pools/{key}")
            } else {
                field(&self.v5_pool_target(Some(p), by_id).await?, "name")?.to_owned()
            }),
        };
        let q = name.as_deref().map(|n| [("pool", n)]);
        let records = self
            .pages(
                "decommissions",
                "decommissions",
                q.as_ref().map_or(&[], |q| q.as_slice()),
                None,
            )
            .await?;
        for record in &records {
            pool_id(id(field(record, "name")?, "decommissions")?)?;
            if name.as_ref().is_some_and(|n| record["pools"] != json!([n])) {
                return Err(bad());
            }
        }
        if action == "status" {
            return Ok(json!({"decommissions":records}));
        }
        let [record] = records.as_slice() else {
            return Err(Error::Conflict(
                "Expected exactly one decommission for this pool".into(),
            ));
        };
        if !matches!(action, "clear" | "cancel") || name.is_none() {
            return Err(bad());
        }
        let path = resource(
            "decommissions",
            id(field(record, "name")?, "decommissions")?,
        )?;
        let receipt = self
            .v5_post(
                &format!("{path}:{action}"),
                json!({"etag":revision(record)?,"requestId":uuid::Uuid::new_v4().to_string()}),
            )
            .await?;
        if action == "clear" {
            return if receipt == json!({}) {
                Ok(receipt)
            } else {
                Err(unknown_write())
            };
        }
        check_decommission(receipt, name.as_deref().ok_or_else(bad)?, Some(&path))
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
