//! Explicit v5 group operations. Legacy group commands keep their merge semantics.

use super::{AdminClient, read_bounded_response_body};
use bytes::Bytes;
use rc_core::{Error, Result, admin::MAX_DIAGNOSTIC_RESPONSE_BYTES};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};

/// A group mutation returns no membership or policy bindings.
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct AdminV5Group {
    pub name: String,
    pub status: String,
}

/// The direct references visible to a caller with GetGroup permission.
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AdminV5GroupDetails {
    pub name: String,
    pub status: String,
    pub members: Vec<String>,
    pub member_count: String,
    pub policies: Vec<String>,
    /// Opaque quoted revision of membership and status, excluding policy bindings.
    /// A server without conditional writes may omit it.
    pub etag: Option<String>,
}

#[derive(Serialize)]
struct GroupWriteRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    etag: Option<&'a str>,
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    members: &'a [String],
}

enum GroupWrite<'a> {
    Create(&'a [String]),
    AddMembers(&'a [String], &'a str),
    RemoveMembers(&'a [String], &'a str),
    Enable(&'a str),
    Disable(&'a str),
}

fn valid_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id.trim() == id
        && !id.contains(['/', '\\'])
        && !id.chars().any(char::is_control)
}

fn valid_etag(etag: &str) -> bool {
    etag.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .is_some_and(|s| !s.is_empty() && !s.contains('"'))
}

fn valid_member(resource: &str) -> bool {
    resource
        .strip_prefix("users/")
        .is_some_and(|id| id.len() <= 255 && valid_id(id))
}

fn unknown_write(operation: &str) -> Error {
    Error::General(format!(
        "{operation} outcome is unknown. Check the group before trying again."
    ))
}

impl AdminClient {
    /// Get the group's direct members, policies, and optional conditional-write etag.
    pub async fn get_v5_group(&self, group_id: &str) -> Result<AdminV5GroupDetails> {
        if !valid_id(group_id) {
            return Err(Error::InvalidPath("Invalid GetGroup group ID".into()));
        }
        let url = format!(
            "{}/rustfs/admin/v5/groups/{}",
            self.endpoint,
            urlencoding::encode(group_id)
        );
        let bytes = self.request_v5_group("GetGroup", url, None).await?;
        let group: AdminV5GroupDetails = serde_json::from_slice(&bytes)
            .map_err(|_| Error::General("Invalid GetGroup response".into()))?;
        if group.name != format!("groups/{group_id}")
            || !matches!(group.status.as_str(), "ENABLED" | "DISABLED")
            || group.etag.as_deref().is_some_and(|tag| !valid_etag(tag))
            || group.member_count != group.members.len().to_string()
            || !group.members.iter().all(|name| valid_member(name))
            || !group.policies.iter().all(|name| {
                name.strip_prefix("policies/")
                    .is_some_and(|id| !id.is_empty())
            })
        {
            return Err(Error::General("Invalid GetGroup response".into()));
        }
        Ok(group)
    }

    /// Create an enabled group on the configured v5 management endpoint.
    ///
    /// Supply a bare group ID and direct user resource names such as
    /// `users/alice`. An empty slice creates an empty group. An existing group
    /// is a conflict and its membership is never modified.
    ///
    /// # Errors
    ///
    /// This operation has no request ID, automatic replay, or legacy fallback.
    /// If the result is unknown, check the group before trying again.
    pub async fn create_v5_group(
        &self,
        group_id: &str,
        members: &[String],
    ) -> Result<AdminV5Group> {
        self.write_v5_group(group_id, GroupWrite::Create(members))
            .await
    }

    /// Add direct `users/<id>` references using the quoted etag from GetGroup.
    /// A disabled group stays disabled. Conflicts are never retried.
    pub async fn add_v5_group_members(
        &self,
        group_id: &str,
        members: &[String],
        etag: &str,
    ) -> Result<AdminV5Group> {
        self.write_v5_group(group_id, GroupWrite::AddMembers(members, etag))
            .await
    }

    /// Remove direct `users/<id>` references using the quoted etag from GetGroup.
    /// Removing the last member retains the group. Conflicts are never retried.
    pub async fn remove_v5_group_members(
        &self,
        group_id: &str,
        members: &[String],
        etag: &str,
    ) -> Result<AdminV5Group> {
        self.write_v5_group(group_id, GroupWrite::RemoveMembers(members, etag))
            .await
    }

    /// Enable the group with its GetGroup etag, without changing membership or retrying conflicts.
    pub async fn enable_v5_group(&self, group_id: &str, etag: &str) -> Result<AdminV5Group> {
        self.write_v5_group(group_id, GroupWrite::Enable(etag))
            .await
    }

    /// Disable the group with its GetGroup etag, without changing membership or retrying conflicts.
    pub async fn disable_v5_group(&self, group_id: &str, etag: &str) -> Result<AdminV5Group> {
        self.write_v5_group(group_id, GroupWrite::Disable(etag))
            .await
    }

    async fn write_v5_group(&self, group_id: &str, write: GroupWrite<'_>) -> Result<AdminV5Group> {
        let (operation, action, etag, members) = match write {
            GroupWrite::Create(members) => ("CreateGroup", "", None, members),
            GroupWrite::AddMembers(members, tag) => {
                ("AddGroupMembers", ":addMembers", Some(tag), members)
            }
            GroupWrite::RemoveMembers(members, tag) => {
                ("RemoveGroupMembers", ":removeMembers", Some(tag), members)
            }
            GroupWrite::Enable(tag) => ("EnableGroup", ":enable", Some(tag), &[][..]),
            GroupWrite::Disable(tag) => ("DisableGroup", ":disable", Some(tag), &[][..]),
        };
        if !valid_id(group_id)
            || (matches!(write, GroupWrite::Create(_))
                && (group_id.len() > 250 || group_id.chars().any(char::is_whitespace)))
        {
            return Err(Error::InvalidPath(format!("Invalid {operation} group ID")));
        }
        if etag.is_some_and(|tag| !valid_etag(tag)) {
            return Err(Error::InvalidPath(format!(
                "{operation} requires a quoted GetGroup etag"
            )));
        }
        if (matches!(
            write,
            GroupWrite::AddMembers(..) | GroupWrite::RemoveMembers(..)
        ) && members.is_empty())
            || !members.iter().all(|member| valid_member(member))
        {
            return Err(Error::InvalidPath(format!(
                "{operation} requires direct users/<id> references"
            )));
        }
        let body = serde_json::to_vec(&GroupWriteRequest { etag, members })?;
        if body.len() > 1024 * 1024 {
            return Err(Error::InvalidPath(format!(
                "{operation} request exceeds 1 MiB"
            )));
        }
        let id = urlencoding::encode(group_id);
        let url = if matches!(write, GroupWrite::Create(_)) {
            format!("{}/rustfs/admin/v5/groups?groupId={id}", self.endpoint)
        } else {
            // The action delimiter is literal, even when the ID contains an encoded colon.
            format!("{}/rustfs/admin/v5/groups/{id}{action}", self.endpoint)
        };
        let bytes = self.request_v5_group(operation, url, Some(body)).await?;
        let group: AdminV5Group =
            serde_json::from_slice(&bytes).map_err(|_| unknown_write(operation))?;
        let valid_status = match write {
            GroupWrite::Create(_) | GroupWrite::Enable(_) => group.status == "ENABLED",
            GroupWrite::Disable(_) => group.status == "DISABLED",
            GroupWrite::AddMembers(..) | GroupWrite::RemoveMembers(..) => {
                matches!(group.status.as_str(), "ENABLED" | "DISABLED")
            }
        };
        if group.name != format!("groups/{group_id}") || !valid_status {
            return Err(unknown_write(operation));
        }
        Ok(group)
    }

    async fn request_v5_group(
        &self,
        operation: &'static str,
        url: String,
        body: Option<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let read = body.is_none();
        let method = if read { Method::GET } else { Method::POST };
        let bytes = body.as_deref().unwrap_or_default();
        let headers = self.request_headers(bytes)?;
        let signed = self.sign_request(&method, &url, &headers, bytes).await?;
        let mut request = self.http_client.request(method, url).headers(signed);
        if let Some(body) = body {
            // A streaming body cannot be cloned for a transport-level retry.
            let body = http_body_util::Full::new(Bytes::from(body));
            request = request.body(reqwest::Body::wrap(body));
        }
        let failure = || {
            if read {
                Error::Network("GetGroup request failed".into())
            } else {
                unknown_write(operation)
            }
        };
        let response = request.send().await.map_err(|_| failure())?;
        let status = response.status();
        if status != StatusCode::OK {
            return Err(match status {
                StatusCode::CONFLICT if operation == "CreateGroup" => {
                    Error::Conflict("Group already exists".into())
                }
                StatusCode::CONFLICT if !read => {
                    Error::Conflict(format!("{operation} group etag mismatch"))
                }
                StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => {
                    Error::Auth(format!("Permission denied for {operation}"))
                }
                StatusCode::BAD_REQUEST => {
                    Error::InvalidPath(format!("Invalid {operation} request"))
                }
                StatusCode::NOT_FOUND => Error::NotFound(format!("{operation} resource not found")),
                StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
                    Error::UnsupportedFeature(format!("Server does not support v5 {operation}"))
                }
                _ => failure(),
            });
        }
        let limit = if read {
            MAX_DIAGNOSTIC_RESPONSE_BYTES
        } else {
            64 * 1024
        };
        read_bounded_response_body(response, limit, operation)
            .await
            .map_err(|_| failure())
    }
}
