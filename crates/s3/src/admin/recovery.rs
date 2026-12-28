use super::{AdminClient, BoundedJsonResponse};
use async_trait::async_trait;
use rc_core::admin::recovery::*;
use rc_core::{Alias, Error, Result};
use reqwest::Method;
use reqwest::header::{HeaderMap, HeaderValue};
use serde::de::DeserializeOwned;
use serde_json::Value;

const MRF_ROOT: &str = "/healResponsibilities";

const DEPLOYMENT: &str = "x-rustfs-deployment-id";
const EXPECTED_DEPLOYMENT: &str = "x-rustfs-expected-deployment-id";

fn response_deployment(headers: &HeaderMap, expected: Option<&str>) -> Result<Option<String>> {
    let invalid =
        || Error::General("recovery response did not confirm the management deployment".into());
    let mut values = headers.get_all(DEPLOYMENT).iter();
    let Some(first) = values.next() else {
        return if expected.is_none() {
            Ok(None)
        } else {
            Err(invalid())
        };
    };
    let id = first.to_str().map_err(|_| invalid())?;
    if values.next().is_some()
        || validate_recovery_uuid(id).is_err()
        || id.bytes().any(|b| b.is_ascii_uppercase())
        || expected.is_some_and(|expected| expected != id)
    {
        return Err(invalid());
    }
    Ok(Some(id.to_owned()))
}

impl AdminClient {
    /// Recovery writes require reconciliation after a lost response, even on HTTP/2.
    pub fn for_recovery_write(alias: &Alias) -> Result<Self> {
        Self::with_management_builder(
            alias,
            None,
            reqwest::Client::builder().retry(reqwest::retry::never()),
        )
    }

    async fn recovery_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Vec<u8>>,
    ) -> Result<(T, Option<String>)> {
        self.recovery_json_with_budget(
            method,
            path,
            query,
            body,
            std::time::Duration::from_secs(35),
            None,
        )
        .await
    }

    pub(super) async fn recovery_json_with_budget<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<Vec<u8>>,
        budget: std::time::Duration,
        expected: Option<&str>,
    ) -> Result<(T, Option<String>)> {
        let url = format!("{}/rustfs/admin/v5{path}", self.endpoint);
        let mut headers = HeaderMap::new();
        if let Some(id) = expected {
            validate_recovery_uuid(id)?;
            headers.insert(
                EXPECTED_DEPLOYMENT,
                HeaderValue::from_str(id)
                    .map_err(|_| Error::InvalidPath("invalid expected deployment ID".into()))?,
            );
        }
        let (bytes, headers) = tokio::time::timeout(budget, self.request_bounded_bytes_url_with_headers(method, url, Some(query), body.as_deref(), BoundedJsonResponse {
            max_bytes: 8 * 1024 * 1024, name: "recovery", error_mapper: Self::map_recovery_error,
        }, headers)).await.map_err(|_| Error::Network("recovery request exceeded its total time budget; reconcile mutations by the original ID before retrying".into()))??;
        // Deserialization errors may include attacker-controlled field or variant names.
        let value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::General("invalid recovery response format".into()))?;
        Ok((value, response_deployment(&headers, expected)?))
    }

    async fn mrf_page(
        &self,
        active: bool,
        cursor: Option<&str>,
        limit: u16,
    ) -> Result<MrfObservation> {
        if !(1..=256).contains(&limit) {
            return Err(Error::InvalidPath("MRF page limit must be 1..256".into()));
        }
        let limit = limit.to_string();
        let mut query = vec![("view", "DETAIL"), ("limit", limit.as_str())];
        if active {
            query.push(("active", "true"));
        }
        if let Some(cursor) = cursor {
            query.push(("cursor", cursor));
        }
        observation(
            self.recovery_json(Method::GET, MRF_ROOT, &query, None)
                .await?,
            "list",
            None,
        )
    }

    fn map_recovery_error(&self, status: reqwest::StatusCode, body: &str) -> Error {
        use reqwest::StatusCode;
        let code = super::parse_admin_error(body).and_then(|error| error.code);
        match status {
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => Error::Auth("permission denied for recovery administration".into()),
            StatusCode::NOT_FOUND if matches!(code.as_deref(), Some("NoSuchBucket" | "NoSuchKey" | "NoSuchObject")) => Error::NotFound("integrity bucket or job was not found".into()),
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => Error::UnsupportedFeature("this server does not support the requested recovery API".into()),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => Error::InvalidPath("server rejected the recovery selector, cursor, action, or job; refresh topology and review the documented eligibility limits".into()),
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => Error::Conflict("job, target, or bucket identity changed; inspect the saved job".into()),
            _ => Error::Network(format!("recovery request failed with HTTP {}; inspect the same responsibility or job before retrying a mutation", status.as_u16())),
        }
    }
}

fn bucket_path(bucket: &str) -> Result<String> {
    rc_core::admin::validate_local_bucket(bucket)?;
    Ok(format!("/buckets/{}", urlencoding::encode(bucket)))
}

fn observation(
    (mut value, deployment_id): (MrfObservation, Option<String>),
    kind: &str,
    target: Option<(&str, &str)>,
) -> Result<MrfObservation> {
    value.deployment_id = deployment_id;
    if value.contract_version != 1 {
        return Err(Error::UnsupportedFeature(
            "unsupported MRF observation contract".into(),
        ));
    }
    let mut seen = std::collections::HashSet::new();
    if value.expected_nodes == 0
        || value.nodes.len() > value.expected_nodes
        || value
            .nodes
            .iter()
            .any(|node| validate_mrf_node_id(&node.node_id).is_err() || !seen.insert(&node.node_id))
        || target.is_some_and(|(node, _)| value.nodes.len() != 1 || value.nodes[0].node_id != node)
    {
        return Err(Error::General("invalid MRF node coverage".into()));
    }
    for node in &value.nodes {
        if node.state != "ok" {
            continue;
        }
        let valid = match (&node.reply, kind) {
            (Some(MrfReply::Summary { summary }), "summary") => {
                summary.contract_version == 1 && summary.checkpoint_readable
            }
            (Some(MrfReply::List { snapshot, .. }), "list") => {
                snapshot.metadata.get("contractVersion") == Some(&Value::from(2))
                    && snapshot.metadata.get("nodeLocal") == Some(&Value::Bool(true))
            }
            (Some(MrfReply::Get { observation }), "get") => {
                observation.contract_version == 1
                    && observation.revision.as_deref().is_none_or(|revision| {
                        observation.responsibility.is_some()
                            && validate_mrf_revision(revision).is_ok()
                    })
                    && observation.responsibility.as_ref().is_none_or(|row| {
                        target.is_some_and(|(_, id)| row.responsibility_id.eq_ignore_ascii_case(id))
                    })
            }
            (Some(MrfReply::Diagnostics { diagnostics }), "diagnostics") => {
                diagnostics.contract_version == 1
                    && validate_recovery_uuid(&diagnostics.process_epoch).is_ok()
                    && target.is_some_and(|(_, id)| {
                        diagnostics.responsibility_id.eq_ignore_ascii_case(id)
                    })
            }
            (Some(MrfReply::Receipt { receipt }), "receipt") => {
                receipt.contract_version == 1
                    && validate_recovery_uuid(&receipt.request_id).is_ok()
                    && target
                        .is_some_and(|(_, id)| receipt.responsibility_id.eq_ignore_ascii_case(id))
                    && receipt.action.as_ref().is_none_or(|action| {
                        !action.data_verified
                            && action.durable_responsibility_retained
                            && action
                                .responsibility_id
                                .eq_ignore_ascii_case(&receipt.responsibility_id)
                            && matches!(
                                action.state.as_str(),
                                "refreshed" | "active" | "operatorAcceptedUnverified"
                            )
                    })
                    && receipt
                        .expected_revision
                        .as_deref()
                        .is_none_or(|revision| validate_mrf_revision(revision).is_ok())
                    && receipt
                        .request_digest
                        .as_deref()
                        .is_none_or(|digest| validate_mrf_revision(digest).is_ok())
            }
            (Some(MrfReply::Action { action }), "action") => {
                !action.data_verified
                    && action.durable_responsibility_retained
                    && target
                        .is_some_and(|(_, id)| action.responsibility_id.eq_ignore_ascii_case(id))
            }
            _ => false,
        };
        if !valid {
            return Err(Error::General(
                "MRF response does not match the requested observation".into(),
            ));
        }
    }
    Ok(value)
}

fn job(
    (mut value, deployment_id): (IntegrityJob, Option<String>),
    bucket: &str,
    id: Option<&str>,
) -> Result<IntegrityJob> {
    value.deployment_id = deployment_id;
    if value.format_version != 1 {
        return Err(Error::UnsupportedFeature(
            "unsupported integrity job format".into(),
        ));
    }
    if value.bucket != bucket
        || id.is_some_and(|id| !value.id.eq_ignore_ascii_case(id))
        || validate_recovery_uuid(&value.id).is_err()
        || validate_recovery_uuid(&value.bucket_incarnation).is_err()
        || value.results.len() != value.request.items.len()
        || !(1..=64).contains(&value.results.len())
        || !["audit", "migrate"].contains(&value.request.mode.as_str())
    {
        return Err(Error::General(
            "integrity result does not identify the requested job".into(),
        ));
    }
    Ok(value)
}

#[async_trait]
impl RecoveryApi for AdminClient {
    async fn mrf_summary(&self, cursor: Option<&str>) -> Result<MrfObservation> {
        let query: Vec<_> = std::iter::once(("view", "SUMMARY"))
            .chain(cursor.map(|cursor| ("cursor", cursor)))
            .collect();
        observation(
            self.recovery_json(Method::GET, MRF_ROOT, &query, None)
                .await?,
            "summary",
            None,
        )
    }

    async fn mrf_list(&self, cursor: Option<&str>, limit: u16) -> Result<MrfObservation> {
        self.mrf_page(false, cursor, limit).await
    }

    async fn mrf_active(&self, cursor: Option<&str>, limit: u16) -> Result<MrfObservation> {
        let page = self.mrf_page(true, cursor, limit).await?;
        if page.nodes.iter().any(|node| {
            matches!(&node.reply, Some(MrfReply::List { snapshot, .. })
                if node.state == "ok" && snapshot.responsibilities.iter().any(|row| row.status != "active"))
        }) {
            return Err(Error::General("invalid responsibility in the active MRF page".into()));
        }
        Ok(page)
    }

    async fn mrf_diagnostics(&self, node: &str, id: &str) -> Result<MrfObservation> {
        validate_mrf_node_id(node)?;
        validate_recovery_uuid(id)?;
        observation(
            self.recovery_json(
                Method::GET,
                &format!("/nodes/{node}{MRF_ROOT}/{id}"),
                &[("view", "DIAGNOSTICS")],
                None,
            )
            .await?,
            "diagnostics",
            Some((node, id)),
        )
    }

    async fn mrf_action_receipt(
        &self,
        node: &str,
        id: &str,
        request_id: &str,
    ) -> Result<MrfObservation> {
        validate_mrf_node_id(node)?;
        validate_recovery_uuid(id)?;
        validate_recovery_uuid(request_id)?;
        let reply = observation(
            self.recovery_json(
                Method::GET,
                &format!("/nodes/{node}{MRF_ROOT}/{id}"),
                &[("view", "RECEIPT"), ("requestId", request_id)],
                None,
            )
            .await?,
            "receipt",
            Some((node, id)),
        )?;
        if reply.nodes.iter().filter(|node| node.state == "ok").any(|node| {
            !matches!(&node.reply, Some(MrfReply::Receipt { receipt }) if receipt.request_id.eq_ignore_ascii_case(request_id))
        }) {
            return Err(Error::General("MRF receipt did not match the request ID".into()));
        }
        Ok(reply)
    }

    async fn mrf_versioned_action(&self, action: &MrfVersionedAction) -> Result<MrfObservation> {
        self.submit_mrf_action(action, None).await
    }

    async fn mrf_versioned_action_on(
        &self,
        action: &MrfVersionedAction,
        deployment: &str,
    ) -> Result<MrfObservation> {
        self.submit_mrf_action(action, Some(deployment)).await
    }

    async fn mrf_get(&self, node: &str, id: &str) -> Result<MrfObservation> {
        validate_mrf_node_id(node)?;
        validate_recovery_uuid(id)?;
        observation(
            self.recovery_json(
                Method::GET,
                &format!("/nodes/{node}{MRF_ROOT}/{id}"),
                &[("view", "DETAIL")],
                None,
            )
            .await?,
            "get",
            Some((node, id)),
        )
    }

    async fn mrf_action(&self, action: &MrfAction) -> Result<MrfObservation> {
        action.request.validate_disposition(None)?;
        let row = self
            .mrf_get(&action.node_id, &action.request.responsibility_id)
            .await?;
        let Some(MrfReply::Get { observation }) = &row.nodes[0].reply else {
            return Err(super::native::bad());
        };
        let mut request = action.request.clone();
        request
            .request_id
            .get_or_insert_with(|| uuid::Uuid::new_v4().to_string());
        self.submit_mrf_action(
            &MrfVersionedAction {
                node_id: action.node_id.clone(),
                expected_revision: observation
                    .revision
                    .clone()
                    .ok_or_else(super::native::bad)?,
                request,
            },
            row.deployment_id.as_deref(),
        )
        .await
    }

    async fn integrity_readiness(&self) -> Result<Value> {
        self.recovery_json(
            Method::GET,
            "/integrityReadiness",
            &[("view", "DETAIL")],
            None,
        )
        .await
        .map(|(value, _)| value)
    }

    async fn integrity_inventory(
        &self,
        bucket: &str,
        query: &IntegrityInventoryQuery,
    ) -> Result<IntegrityInventory> {
        if !(1..=100).contains(&query.limit)
            || query.prefix.len() > 1024
            || (query.version_marker.is_some() && query.key_marker.is_none())
        {
            return Err(Error::InvalidPath("inventory limit must be 1..100, prefix at most 1024 bytes, and version marker requires key marker".into()));
        }
        let limit = query.limit.to_string();
        let mut params = vec![
            ("view", "DETAIL"),
            ("prefix", query.prefix.as_str()),
            ("limit", limit.as_str()),
        ];
        if let Some(marker) = &query.key_marker {
            params.push(("keyMarker", marker));
        }
        if let Some(marker) = &query.version_marker {
            params.push(("versionMarker", marker));
        }
        self.recovery_json(
            Method::GET,
            &format!("{}/integrityInventory", bucket_path(bucket)?),
            &params,
            None,
        )
        .await
        .map(|(value, _)| value)
    }

    async fn integrity_create(
        &self,
        bucket: &str,
        request: &IntegrityJobRequest,
    ) -> Result<IntegrityJob> {
        let mut request = request.clone();
        request.validate_and_normalize()?;
        job(
            self.recovery_json(
                Method::POST,
                &format!("{}/integrityJobs:createFromManifest", bucket_path(bucket)?),
                &[],
                Some(serde_json::to_vec(&request)?),
            )
            .await?,
            bucket,
            None,
        )
    }

    async fn integrity_job(&self, bucket: &str, id: &str) -> Result<IntegrityJob> {
        validate_recovery_uuid(id)?;
        job(
            self.recovery_json(
                Method::GET,
                &format!("{}/integrityJobs/{id}", bucket_path(bucket)?),
                &[("view", "DETAIL")],
                None,
            )
            .await?,
            bucket,
            Some(id),
        )
    }

    async fn integrity_control(
        &self,
        bucket: &str,
        id: &str,
        operation: &str,
    ) -> Result<IntegrityJob> {
        self.control_integrity_job(bucket, id, operation, None)
            .await
    }

    async fn integrity_resume_on(
        &self,
        bucket: &str,
        id: &str,
        deployment: &str,
    ) -> Result<IntegrityJob> {
        self.control_integrity_job(bucket, id, "resume", Some(deployment))
            .await
    }
}

impl AdminClient {
    async fn submit_mrf_action(
        &self,
        action: &MrfVersionedAction,
        expected: Option<&str>,
    ) -> Result<MrfObservation> {
        validate_mrf_node_id(&action.node_id)?;
        validate_mrf_revision(&action.expected_revision)?;
        validate_recovery_uuid(&action.request.responsibility_id)?;
        validate_recovery_uuid(action.request.request_id.as_deref().unwrap_or_default())?;
        if let Some(id) = &action.request.expected_bucket_incarnation_id {
            validate_recovery_uuid(id)?;
        }
        action
            .request
            .validate_disposition(Some(&action.expected_revision))?;
        let node = &action.node_id;
        let id = &action.request.responsibility_id;
        let request_id = action
            .request
            .request_id
            .as_deref()
            .ok_or_else(super::native::bad)?;
        let mut body = serde_json::to_value(&action.request)?;
        let fields = body.as_object_mut().ok_or_else(super::native::bad)?;
        fields.retain(|key, value| {
            !matches!(key.as_str(), "action" | "responsibilityId") && !value.is_null()
        });
        body["expectedRevision"] = Value::from(action.expected_revision.clone());
        let (_, deployment) = self
            .recovery_json_with_budget::<Value>(
                Method::POST,
                &format!("/nodes/{node}{MRF_ROOT}/{id}:{}", action.request.action),
                &[],
                Some(serde_json::to_vec(&body)?),
                std::time::Duration::from_secs(35),
                expected,
            )
            .await?;
        let mut reply = self.mrf_action_receipt(node, id, request_id).await?;
        if deployment.is_some() && reply.deployment_id != deployment {
            return Err(super::native::bad());
        }
        let Some(MrfReply::Receipt { receipt }) = reply.nodes[0].reply.take() else {
            return Err(super::native::bad());
        };
        if receipt
            .expected_revision
            .as_ref()
            .is_some_and(|r| r != &action.expected_revision)
        {
            return Err(super::native::bad());
        }
        let confirmed = receipt.action.ok_or_else(super::native::bad)?;
        if Some(confirmed.state.as_str()) != action.request.acknowledged_state() {
            return Err(super::native::bad());
        }
        reply.nodes[0].reply = Some(MrfReply::Action { action: confirmed });
        Ok(reply)
    }

    async fn control_integrity_job(
        &self,
        bucket: &str,
        id: &str,
        operation: &str,
        expected: Option<&str>,
    ) -> Result<IntegrityJob> {
        validate_recovery_uuid(id)?;
        if !["pause", "resume", "cancel"].contains(&operation) {
            return Err(Error::InvalidPath(
                "expected pause, resume or cancel".into(),
            ));
        }
        let path = format!("{}/integrityJobs/{id}", bucket_path(bucket)?);
        let budget = std::time::Duration::from_secs(35);
        let (current, deployment) = self
            .recovery_json_with_budget::<Value>(
                Method::GET,
                &path,
                &[("view", "DETAIL")],
                None,
                budget,
                expected,
            )
            .await?;
        let etag = super::native::revision(&current)?.to_owned();
        job(
            (
                serde_json::from_value(current).map_err(|_| super::native::bad())?,
                deployment.clone(),
            ),
            bucket,
            Some(id),
        )?;
        let expected = expected.or(deployment.as_deref());
        self.recovery_json_with_budget::<Value>(
            Method::POST,
            &format!("{path}:{operation}"),
            &[],
            Some(serde_json::to_vec(
                &serde_json::json!({"etag":etag,"requestId":uuid::Uuid::new_v4().to_string()}),
            )?),
            budget,
            expected,
        )
        .await?;
        job(
            self.recovery_json_with_budget(
                Method::GET,
                &path,
                &[("view", "DETAIL")],
                None,
                budget,
                expected,
            )
            .await?,
            bucket,
            Some(id),
        )
    }
}
