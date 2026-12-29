//! Deployment-bound RustFS service credentials. The API never returns the signed token.

use crate::Result;
use serde::{Deserialize, Serialize};

pub const MAX_LICENSE_BYTES: usize = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseReport {
    pub deployment_id: String,
    pub status: LicenseStatus,
    pub key_id: Option<String>,
    pub license_id: Option<String>,
    pub plan_code: Option<String>,
    pub starts_at: Option<String>,
    pub expires_at: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LicenseStatus {
    Unconfigured,
    Missing,
    NotYetValid,
    Active,
    Expired,
}

#[async_trait::async_trait]
pub trait LicenseApi: Send + Sync {
    /// Read the deployment ID and the current support period.
    async fn show_license(&self) -> Result<LicenseReport>;
    /// Install opaque signed bytes. Repeating an identical active credential is safe.
    async fn import_license(&self, bytes: &[u8]) -> Result<LicenseReport>;
}
