use super::{AdminClient, BoundedJsonResponse};
use rc_core::admin::recovery::validate_recovery_uuid;
use rc_core::{Alias, Error, Result};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Confirms the requested action on the selected process.
#[derive(Debug, Deserialize, Serialize)]
pub struct NodeControlReceipt {
    pub accepted: bool,
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl AdminClient {
    /// Submit exactly one request to the registered management endpoint. A missing
    /// receipt must be reconciled with the selected node before any manual retry.
    pub async fn request_node_control_v5(
        alias: &Alias,
        action: &str,
        node: &str,
        etag: &str,
        reason: &str,
        request_id: Option<&str>,
    ) -> Result<NodeControlReceipt> {
        if !matches!(action, "restart" | "stop" | "freeze" | "unfreeze")
            || !node.strip_prefix("nodes/").is_some_and(|id| {
                id.len() == 64
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
            || !etag
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .is_some_and(|tag| tag.len() == 64 && tag.bytes().all(|b| b.is_ascii_hexdigit()))
            || reason.trim().is_empty()
            || reason.len() > 512
            || reason.chars().any(char::is_control)
        {
            return Err(Error::InvalidPath("Expected a node resource, its quoted generation etag and a non-empty reason of at most 512 bytes without control characters".into()));
        }
        let mut body = serde_json::json!({"etag":etag,"reason":reason});
        if let Some(id) = request_id {
            if validate_recovery_uuid(id).is_err()
                || id.bytes().any(|b| b.is_ascii_uppercase())
                || id.as_bytes()[14] != b'4'
                || !matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b')
            {
                return Err(Error::InvalidPath(
                    "Expected a lowercase UUIDv4 request ID".into(),
                ));
            }
            body["requestId"] = id.into();
        }
        let client = Self::for_recovery_write(alias)?;
        let bytes = serde_json::to_vec(&body)?;
        let request = client.request_bounded_bytes_url(
            Method::POST,
            format!("{}/rustfs/admin/v5/{node}:{action}", client.endpoint),
            None,
            Some(&bytes),
            BoundedJsonResponse {
                max_bytes: 16 * 1024,
                name: "node control",
                error_mapper: |_, status, _| match status {
                    StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                        Error::Auth("Node control denied".into())
                    }
                    StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => {
                        Error::Conflict("Check the selected node, generation and request ID".into())
                    }
                    StatusCode::NOT_FOUND
                    | StatusCode::METHOD_NOT_ALLOWED
                    | StatusCode::NOT_IMPLEMENTED => Error::UnsupportedFeature(
                        "Bound node control is unavailable on this server".into(),
                    ),
                    _ => Error::General(format!(
                        "No node control receipt (HTTP {status}). Check the node before retrying."
                    )),
                },
            },
        );
        let unknown = || {
            Error::Network(
                "Node control outcome is unknown. Check the node before retrying.".into(),
            )
        };
        let reply = tokio::time::timeout(Duration::from_secs(35), request)
            .await
            .map_err(|_| unknown())?
            .map_err(|err| match err {
                Error::Network(_) => unknown(),
                other => other,
            })?;
        let receipt: NodeControlReceipt = serde_json::from_slice(&reply).map_err(|_| unknown())?;
        let expected = match action {
            "freeze" => "FROZEN",
            "unfreeze" => "UNFROZEN",
            _ => "REQUESTED",
        };
        if !receipt.accepted || receipt.state != expected {
            return Err(unknown());
        }
        Ok(receipt)
    }
}
