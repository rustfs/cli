//! Admin API client implementation
//!
//! This module provides the AdminClient that implements the AdminApi trait
//! using HTTP requests with AWS SigV4 signing.

mod account_v5;
pub use account_v5::AdminV5PasswordChange;
mod config_v5;
pub use config_v5::{
    AdminV5ConfigField, AdminV5ConfigRevision, AdminV5ConfigRevisions, AdminV5ConfigSchema,
    AdminV5ConfigSection, AdminV5ConfigWrite,
};
mod delete_residue;
mod diagnostics;
mod groups_v5;
pub use delete_residue::DeleteResidueClient;
pub use groups_v5::{AdminV5Group, AdminV5GroupDetails};
pub mod license;
mod native;
mod node_control;
use native::{bad, field, id, resource, revision};
pub use node_control::NodeControlReceipt;
use serde_json::json;
mod recovery;

use async_trait::async_trait;
use aws_credential_types::Credentials;
use aws_sigv4::http_request::{
    PercentEncodingMode, SignableBody, SignableRequest, SignatureLocation, SigningSettings,
    UriPathNormalizationMode, sign,
};
use aws_sigv4::sign::v4;
use bytes::Bytes;
use futures::StreamExt;

#[cfg(test)]
use rc_core::admin::AccessKeyProvider;
use rc_core::admin::{
    AccessKeyInfo, AccessKeyKind, AccessKeyRecord, AdminApi, BackgroundHealCoverage,
    BucketMetadataApi, BucketMetadataArchive, BucketQuota, BulkAccessKeyApi, BulkAccessKeyQuery,
    CapabilityApi, CapabilityAvailability, CapabilityEntry, CapabilityReport, ClusterInfo,
    ClusterSnapshotDocument, ClusterSnapshotMetadata, ConfigApi, ConfigDocument, ConfigHelp,
    ConfigHistoryEntry, ConfigMutationResult, CreateServiceAccountRequest, DecommissionStatus,
    DetailedHealthSnapshot, DiagnosticCapability, DiagnosticReadApi, EncryptedInspectArchive,
    ExtensionsCatalog, Group, GroupStatus, HealRuntimeState, HealScanMode, HealStartRequest,
    HealStatus, HealTaskRequest, IAM_ACCESS_KEYS_BULK_CAPABILITY,
    IAM_ACCESS_KEYS_BULK_LDAP_CAPABILITY, IAM_ACCESS_KEYS_BULK_OPENID_CAPABILITY,
    IAM_POLICY_DETACH_CAPABILITY, IAM_POLICY_ENTITIES_CAPABILITY,
    IAM_USER_POLICY_DETACH_CAPABILITY, INSPECT_ARCHIVE_CONTENT_TYPE, IamArchiveApi,
    IamArchiveImportResult, IamArchiveInventory, IamMutationApi, IamReadApi, InspectArchiveApi,
    InspectArchiveCapabilityContract, InspectArchiveTransportRequest, KmsBackupCreateRequest,
    KmsConfigureRequest, KmsCreateKeyRequest, KmsDeleteKeyRequest, KmsRekeyStartRequest,
    KmsRestoreAbortRequest, KmsRestoreRequest, KmsServiceState, KmsTagKeyRequest,
    MAX_ACCOUNT_RESPONSE_BYTES, MAX_BUCKET_METADATA_ARCHIVE_BYTES, MAX_DIAGNOSTIC_RESPONSE_BYTES,
    MAX_IAM_ARCHIVE_BYTES, MAX_IAM_POLICY_DETACH_REQUEST_BYTES, MAX_INSPECT_ARCHIVE_BYTES,
    MAX_METRICS_LINE_BYTES, MAX_METRICS_RESPONSE_BYTES, MAX_METRICS_SAMPLES,
    MAX_REPLICATION_DIFF_RESPONSE_BYTES, MAX_REPLICATION_INSPECTION_RESPONSE_BYTES,
    MAX_SITE_REPLICATION_ERROR_RESPONSE_BYTES, MAX_SITE_REPLICATION_REPAIR_RESPONSE_BYTES,
    MAX_SITE_REPLICATION_REQUEST_BYTES, MAX_SITE_REPLICATION_SUCCESS_RESPONSE_BYTES,
    ManualTransitionJobResponse, ManualTransitionRunRequest, ManualTransitionRunResponse,
    MetricsBatch, MetricsQuery, ModuleSwitches, ObservabilityApi, OidcValidationRequest,
    PeerSiteSpec, Policy, PolicyDetachEntity, PolicyDetachRequest, PolicyDetachResult,
    PolicyEntitiesQuery, PolicyEntitiesResult, PolicyEntity, PolicyInfo, PoolStatus, PoolTarget,
    RealtimeMetrics, RebalanceStartResult, RebalanceStatus, ReplicateEditStatus, ReplicationDiff,
    ReplicationDiffApi, ReplicationInspectionApi, ReplicationMetricScope, ReplicationMetrics,
    ReplicationMrf, ScannerStatus, SecretValue, ServiceAccount, ServiceActionResult,
    SiteAdminEndpointBinding, SiteAdminEndpointRequest, SiteAdminEndpointRevision, SiteRemoveSpec,
    SiteReplicationInfo, SiteReplicationPeer, SiteReplicationResyncOperation,
    SiteReplicationResyncStatus, SiteStatusOptions, StorageInfo, TierMutationStatus,
    UpdateServiceAccountRequest, User, UserStatus,
};
use rc_core::lifecycle::{
    HOURLY_LIFECYCLE_VERSION, HourlyLifecycleConfiguration, HourlyLifecycleRule,
};
use rc_core::{Alias, Error, Result};
use reqwest::header::{CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

use std::time::{Duration, SystemTime};
use zeroize::Zeroizing;

struct SensitiveRequestBody(Zeroizing<Vec<u8>>);

struct BoundedJsonResponse {
    max_bytes: usize,
    name: &'static str,
    error_mapper: fn(&AdminClient, StatusCode, &str) -> Error,
}

impl AsRef<[u8]> for SensitiveRequestBody {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

#[cfg(test)]
use diagnostics::{
    CLIENT_DEVNULL_CHUNK_BYTES, client_devnull_payload_hash, next_client_devnull_chunk,
};

/// Methods and optional behaviors advertised by the v5 management endpoint.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminV5Capabilities {
    name: String,
    api_version: String,
    pub methods: Vec<String>,
    #[serde(default)]
    pub supported_views: Vec<AdminV5SupportedViews>,
    #[serde(default)]
    pub features: Vec<String>,
}

impl AdminV5Capabilities {
    fn user_policy_edits(&self) -> bool {
        self.features
            .iter()
            .any(|f| f == "USER_ACCESS_POLICIES_ONLY")
            && ["GetUser", "SetUserAccess"]
                .iter()
                .all(|method| self.methods.iter().any(|m| m == method))
    }
}

fn valid_capability_names(names: &[String]) -> bool {
    let mut unique = std::collections::HashSet::new();
    names
        .iter()
        .all(|name| !name.is_empty() && name.trim() == name && unique.insert(name))
}

/// Views supported for a specific Admin v5 method.
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct AdminV5SupportedViews {
    pub method: String,
    pub views: Vec<String>,
}

const MAX_CONFIG_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

fn checked_admin_uri(url: &str) -> Result<http::Uri> {
    let uri: http::Uri = url
        .parse()
        .map_err(|_| Error::Auth("Invalid Admin signing URI".to_string()))?;
    let transport_url = reqwest::Url::parse(url)
        .map_err(|_| Error::Auth("Invalid Admin request URL".to_string()))?;
    if uri.path() != transport_url.path() {
        return Err(Error::InvalidPath(
            "Admin request URL would normalize its target path".to_string(),
        ));
    }

    Ok(uri)
}

fn admin_signing_uri(
    uri: http::Uri,
    management_proxy_prefix: &str,
    strict_segments: bool,
) -> Result<http::Uri> {
    // Decode once. Strict servers distinguish an encoded slash inside a
    // segment from a separator. The transport still uses the original URL.
    let signing_path = uri
        .path()
        .strip_prefix(management_proxy_prefix)
        .filter(|path| path.starts_with('/'))
        .ok_or_else(|| {
            Error::InvalidPath("Admin request is outside the configured proxy prefix".to_string())
        })?;
    let mut path_and_query = if strict_segments {
        signing_path
            .split('/')
            .map(|part| {
                let decoded = urlencoding::decode_binary(part.as_bytes());
                urlencoding::encode_binary(&decoded).into_owned()
            })
            .collect::<Vec<_>>()
            .join("/")
    } else {
        let decoded = urlencoding::decode_binary(signing_path.as_bytes());
        urlencoding::encode_binary(&decoded).replace("%2F", "/")
    };
    if let Some(query) = uri.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }
    let mut parts = uri.into_parts();
    parts.path_and_query = Some(
        path_and_query
            .parse()
            .map_err(|_| Error::Auth("Invalid Admin signing path".to_string()))?,
    );
    http::Uri::from_parts(parts).map_err(|_| Error::Auth("Invalid Admin signing URI".to_string()))
}

#[cfg(test)]
fn transport_security_fingerprint(
    insecure: bool,
    ca_bundle: Option<&[u8]>,
    client_cert: Option<&[u8]>,
    client_key: Option<&[u8]>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"rc-admin-capability-cache-transport-v1\0");
    hasher.update(b"native-roots-enabled\0webpki-roots-enabled\0");
    hasher.update([u8::from(insecure)]);

    for (label, input) in [
        (b"ca-bundle".as_slice(), ca_bundle),
        (b"client-certificate".as_slice(), client_cert),
        (b"client-private-key".as_slice(), client_key),
    ] {
        hasher.update(label);
        hasher.update([0]);
        match input {
            Some(bytes) => {
                hasher.update([1]);
                hasher.update(Sha256::digest(bytes));
            }
            None => hasher.update([0]),
        }
    }

    hex::encode(hasher.finalize())
}

/// Admin API client for RustFS servers
pub struct AdminClient {
    http_client: Client,
    endpoint: String,
    authority: String,
    management_proxy_prefix: String,
    access_key: String,
    secret_key: String,
    session_token: Option<String>,
    region: String,
    anonymous: bool,
}

impl AdminClient {
    /// Connect to the configured RustFS management endpoint.
    pub fn new(alias: &Alias) -> Result<Self> {
        Self::with_management_endpoint(alias, None)
    }

    /// Connect to the RustFS management endpoint, optionally overriding the alias.
    pub fn with_management_endpoint(alias: &Alias, endpoint: Option<&str>) -> Result<Self> {
        Self::with_management_builder(alias, endpoint, Client::builder())
    }

    fn with_management_builder(
        alias: &Alias,
        endpoint: Option<&str>,
        builder: reqwest::ClientBuilder,
    ) -> Result<Self> {
        let endpoint = alias.resolve_admin_endpoint(endpoint)?.ok_or_else(|| {
            Error::Config(format!(
                "Alias '{}' needs a management endpoint. Set --admin-endpoint or RC_ADMIN_ENDPOINT_{}.",
                alias.name, alias.name
            ))
        })?;
        let proxy_prefix = endpoint.path().trim_end_matches('/').to_string();
        Self::build(alias, endpoint, proxy_prefix, builder)
    }

    /// Use the data address for health probes and Iceberg requests.
    pub fn for_data_endpoint(alias: &Alias) -> Result<Self> {
        rc_core::validate_alias_endpoint(&alias.endpoint)?;
        Self::build(
            alias,
            reqwest::Url::parse(&alias.endpoint)?,
            String::new(),
            Client::builder(),
        )
    }

    fn build(
        alias: &Alias,
        endpoint: reqwest::Url,
        management_proxy_prefix: String,
        builder: reqwest::ClientBuilder,
    ) -> Result<Self> {
        let authority = endpoint[url::Position::BeforeHost..url::Position::AfterPort].to_string();
        let mut builder = crate::client::with_bundled_tls_roots(builder)?
            .tls_danger_accept_invalid_certs(alias.insecure)
            .redirect(reqwest::redirect::Policy::none());

        if let Some(timeout) = &alias.timeout {
            if timeout.connect_ms == 0 || timeout.read_ms == 0 {
                return Err(Error::Config(
                    "Alias timeout values must be greater than zero".to_string(),
                ));
            }
            builder = builder
                .connect_timeout(Duration::from_millis(timeout.connect_ms))
                .read_timeout(Duration::from_millis(timeout.read_ms));
        }

        if let Some(bundle_path) = alias.ca_bundle.as_deref() {
            let pem = std::fs::read(bundle_path).map_err(|e| {
                Error::Network(format!("Failed to read CA bundle '{bundle_path}': {e}"))
            })?;
            let certs = reqwest::Certificate::from_pem_bundle(&pem)
                .map_err(|e| Error::Network(format!("Invalid CA bundle '{bundle_path}': {e}")))?;
            if certs.is_empty() {
                return Err(Error::Network(format!(
                    "Invalid CA bundle '{bundle_path}': no certificates found"
                )));
            }
            builder = builder.tls_certs_merge(certs);
        }

        if let (Some(cert_path), Some(key_path)) =
            (alias.client_cert.as_deref(), alias.client_key.as_deref())
        {
            let cert_pem = std::fs::read(cert_path).map_err(|e| {
                Error::Network(format!(
                    "Failed to read client certificate '{cert_path}': {e}"
                ))
            })?;
            let key_pem = std::fs::read(key_path).map_err(|e| {
                Error::Network(format!("Failed to read client key '{key_path}': {e}"))
            })?;
            let mut identity_pem = cert_pem;
            identity_pem.extend_from_slice(b"\n");
            identity_pem.extend_from_slice(&key_pem);
            let identity = reqwest::Identity::from_pem(&identity_pem).map_err(|e| {
                Error::Network(format!("Invalid client certificate/key identity: {e}"))
            })?;
            builder = builder.identity(identity);
        }

        let http_client = builder
            .retry(reqwest::retry::never())
            .build()
            .map_err(|e| Error::Network(format!("Failed to create HTTP client: {e}")))?;

        Ok(Self {
            http_client,
            endpoint: endpoint.as_str().trim_end_matches('/').to_string(),
            authority,
            management_proxy_prefix,
            access_key: alias.access_key.clone(),
            secret_key: alias.secret_key.clone(),
            session_token: alias.session_token()?,
            region: alias.region.clone(),
            anonymous: alias.anonymous,
        })
    }

    /// Add peer sites, optionally enabling replication of lifecycle expiration rules.
    pub async fn site_replication_add_with_ilm_expiry(
        &self,
        _sites: &[PeerSiteSpec],
        _replicate_ilm_expiry: bool,
    ) -> Result<serde_json::Value> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    /// Read the serving site's deployment identity from its management endpoint.
    pub async fn site_replication_deployment_id(&self) -> Result<String> {
        let cluster = self.v5_get("cluster").await?;
        let deployment = field(&cluster, "deploymentId")?;
        rc_core::admin::validate_site_replication_repair_operation_id(deployment)?;
        if deployment == "00000000-0000-0000-0000-000000000000" {
            return Err(bad());
        }
        Ok(deployment.to_ascii_lowercase())
    }

    /// Read the locally registered origins for one deployment.
    pub async fn site_replication_admin_endpoint(
        &self,
        deployment_id: &str,
    ) -> Result<Option<SiteAdminEndpointBinding>> {
        let path = format!(
            "/siteReplication/adminEndpoint?deploymentId={}",
            urlencoding::encode(deployment_id)
        );
        let response = self
            .request_site_replication::<SiteAdminEndpointBinding>(
                Method::GET,
                &path,
                None,
                "Site replication endpoint binding",
                None,
                None,
            )
            .await;
        match response {
            Ok(binding)
                if binding.deployment_id.eq_ignore_ascii_case(deployment_id)
                    && binding.revision > 0 =>
            {
                Ok(Some(binding))
            }
            Ok(_) => Err(Error::Conflict(
                "Site replication binding returned an unexpected deployment or revision"
                    .to_string(),
            )),
            Err(Error::NotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Register both origins on this alias's management endpoint.
    pub async fn register_site_admin_endpoint(
        &self,
        request: &SiteAdminEndpointRequest<'_>,
    ) -> Result<SiteAdminEndpointRevision> {
        let revision = request.expected_revision.checked_add(1).ok_or_else(|| {
            Error::Conflict("Site replication registration revision is exhausted".to_string())
        })?;
        let body = Zeroizing::new(serde_json::to_vec(request).map_err(Error::Json)?);
        let receipt: SiteAdminEndpointRevision = self
            .request_site_replication(
                Method::PUT,
                "/siteReplication/adminEndpoint",
                Some(&body),
                "Site replication endpoint registration",
                Some("Site replication endpoint registration"),
                Some("Site replication endpoint registration"),
            )
            .await?;
        if !receipt
            .deployment_id
            .eq_ignore_ascii_case(request.expected_deployment_id)
            || receipt.revision != revision
        {
            return Err(Error::Conflict(
                "Site replication registration returned an unexpected deployment or revision"
                    .to_string(),
            ));
        }
        Ok(receipt)
    }

    fn admin_url(&self, path: &str) -> String {
        format!("{}/rustfs/admin/v5{path}", self.endpoint)
    }

    /// Fetch the current v5 method set using the configured management address.
    ///
    /// Each call reads the server's current deployment-wide advertisement.
    /// The response carries no cluster identity for a cross-request cache.
    ///
    /// # Errors
    ///
    /// Returns transport, HTTP, or response validation errors without probing
    /// other endpoints or API versions.
    pub async fn get_v5_api_capabilities(&self) -> Result<AdminV5Capabilities> {
        self.v5_capabilities_response()
            .await
            .map(|(_, document)| document)
    }

    async fn v5_capabilities_response(&self) -> Result<(StatusCode, AdminV5Capabilities)> {
        let url = format!("{}/rustfs/admin/v5/apiCapabilities", self.endpoint);
        // This fixed route has no ambiguous segments. Sign it directly so
        // discovering the path convention cannot trigger another discovery.
        let headers = self.request_headers(&[])?;
        let signed = self.sign_admin_request(
            &Method::GET,
            checked_admin_uri(&url)?,
            &headers,
            SignableBody::Bytes(&[]),
            false,
        )?;
        let (status, capabilities): (_, AdminV5Capabilities) = self
            .request_signed_bounded_json(Method::GET, url, signed)
            .await?;
        if capabilities.name != "apiCapabilities" || capabilities.api_version != "v5" {
            return Err(Error::General(
                "RustFS returned an invalid Admin v5 capability document".to_string(),
            ));
        }
        Ok((status, capabilities))
    }

    /// Read a bucket's hourly rules and revision, including an empty configuration.
    pub async fn get_hourly_lifecycle(&self, bucket: &str) -> Result<HourlyLifecycleConfiguration> {
        self.v5_hourly(bucket, None).await
    }

    /// Replace hourly rules if the read revision still matches the server.
    pub async fn put_hourly_lifecycle(
        &self,
        bucket: &str,
        revision: &str,
        rules: &[HourlyLifecycleRule],
    ) -> Result<()> {
        self.v5_hourly(bucket, Some((revision, rules)))
            .await
            .map(|_| ())
    }

    pub(crate) const fn http_client(&self) -> &Client {
        &self.http_client
    }

    /// The configured address used by this client.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Calculate SHA256 hash of the body
    fn sha256_hash(body: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(body);
        hex::encode(hasher.finalize())
    }

    fn request_headers(&self, body: &[u8]) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        let content_hash = HeaderValue::from_str(&Self::sha256_hash(body))
            .map_err(|e| Error::Auth(format!("Invalid content hash header: {e}")))?;
        let host = HeaderValue::from_str(self.get_host())
            .map_err(|e| Error::Auth(format!("Invalid host header: {e}")))?;

        headers.insert(
            HeaderName::from_static("x-amz-content-sha256"),
            content_hash,
        );
        headers.insert(HOST, host);
        if !body.is_empty() {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }

        Ok(headers)
    }

    /// Sign a request using AWS SigV4
    async fn sign_request(
        &self,
        method: &Method,
        url: &str,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<HeaderMap> {
        self.sign_request_with_body(method, url, headers, SignableBody::Bytes(body))
            .await
    }

    async fn sign_request_with_body(
        &self,
        method: &Method,
        url: &str,
        headers: &HeaderMap,
        signable_body: SignableBody<'_>,
    ) -> Result<HeaderMap> {
        let uri = checked_admin_uri(url)?;
        let path = uri
            .path()
            .strip_prefix(&self.management_proxy_prefix)
            .unwrap_or_default();
        let escaped = (path.starts_with("/rustfs/admin/v5/")
            || path.starts_with("/rustfs/admin/media/v5/"))
            && (path.contains("%2F") || path.contains("%2f"));
        let strict_segments = if escaped {
            let same_endpoint = url
                .strip_prefix(&self.endpoint)
                .is_some_and(|relative| relative.starts_with('/'));
            if self.anonymous || !same_endpoint {
                return Err(Error::Auth(
                    "Admin v5 path discovery requires the authenticated management endpoint".into(),
                ));
            }
            let (status, capabilities) =
                self.v5_capabilities_response()
                    .await
                    .map_err(|error| match error {
                        Error::Json(_) => {
                            Error::General("Invalid Admin v5 path capabilities".into())
                        }
                        other => other,
                    })?;
            // An absent feature selects the default signature only when the
            // server returned a complete, unambiguous capability document.
            if status != StatusCode::OK
                || !valid_capability_names(&capabilities.methods)
                || !valid_capability_names(&capabilities.features)
            {
                return Err(Error::General("Invalid Admin v5 path capabilities".into()));
            }
            capabilities
                .features
                .iter()
                .any(|feature| feature == "STRICT_PATH_SEGMENTS")
        } else {
            false
        };
        self.sign_admin_request(method, uri, headers, signable_body, strict_segments)
    }

    fn sign_admin_request(
        &self,
        method: &Method,
        uri: http::Uri,
        headers: &HeaderMap,
        signable_body: SignableBody<'_>,
        strict_segments: bool,
    ) -> Result<HeaderMap> {
        if self.anonymous {
            return Ok(headers.clone());
        }

        let credentials = Credentials::new(
            &self.access_key,
            &self.secret_key,
            self.session_token.clone(),
            None,
            "admin-client",
        );

        let identity = credentials.into();
        let mut signing_settings = SigningSettings::default();
        signing_settings.signature_location = SignatureLocation::Headers;
        signing_settings.percent_encoding_mode = PercentEncodingMode::Single;
        signing_settings.uri_path_normalization_mode = UriPathNormalizationMode::Disabled;

        let signing_params = v4::SigningParams::builder()
            .identity(&identity)
            .region(&self.region)
            .name("s3")
            .time(SystemTime::now())
            .settings(signing_settings)
            .build()
            .map_err(|e| Error::Auth(format!("Failed to build signing params: {e}")))?;

        // Convert headers to a vec of tuples
        let header_pairs: Vec<(&str, &str)> = headers
            .iter()
            .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str(), v)))
            .collect();

        let signable_request = SignableRequest::new(
            method.as_str(),
            admin_signing_uri(uri, &self.management_proxy_prefix, strict_segments)?.to_string(),
            header_pairs.into_iter(),
            signable_body,
        )
        .map_err(|e| Error::Auth(format!("Failed to create signable request: {e}")))?;

        let (signing_instructions, _signature) = sign(signable_request, &signing_params.into())
            .map_err(|e| Error::Auth(format!("Failed to sign request: {e}")))?
            .into_parts();

        // Apply signing instructions to create new headers
        let mut signed_headers = headers.clone();
        for (name, value) in signing_instructions.headers() {
            let header_name = HeaderName::try_from(&name.to_string())
                .map_err(|e| Error::Auth(format!("Invalid header name: {e}")))?;
            let mut header_value = HeaderValue::try_from(&value.to_string())
                .map_err(|e| Error::Auth(format!("Invalid header value: {e}")))?;
            if name.eq_ignore_ascii_case("authorization")
                || name.eq_ignore_ascii_case("x-amz-security-token")
            {
                header_value.set_sensitive(true);
            }
            signed_headers.insert(header_name, header_value);
        }

        Ok(signed_headers)
    }

    async fn request_bounded_json_url<T: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        url: String,
    ) -> Result<T> {
        let headers = self.request_headers(&[])?;
        let signed_headers = self.sign_request(&method, &url, &headers, &[]).await?;
        self.request_signed_bounded_json(method, url, signed_headers)
            .await
            .map(|(_, document)| document)
    }

    async fn request_signed_bounded_json<T: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        url: String,
        signed_headers: HeaderMap,
    ) -> Result<(StatusCode, T)> {
        let mut request_builder = self.http_client.request(method, &url);
        for (name, value) in signed_headers.iter() {
            request_builder = request_builder.header(name, value);
        }

        let response = request_builder
            .send()
            .await
            .map_err(|error| Error::Network(format!("Request failed: {error}")))?;
        let status = response.status();
        let body = read_bounded_diagnostic_body(response).await?;
        if !status.is_success() {
            // Classify the response without forwarding a proxy or service error body.
            let message = format!("Admin v5 read failed ({status})");
            return Err(
                match self.map_error(status, &String::from_utf8_lossy(&body)) {
                    Error::Auth(_) => Error::Auth(
                        "Admin v5 access denied. Check or renew your credentials.".into(),
                    ),
                    Error::NotFound(_) => Error::NotFound(message),
                    Error::Conflict(_) => Error::Conflict(message),
                    Error::UnsupportedFeature(_) => Error::UnsupportedFeature(message),
                    Error::Network(_) => Error::Network(message),
                    _ => Error::General(message),
                },
            );
        }
        Ok((status, serde_json::from_slice(&body)?))
    }

    pub(crate) async fn request_url<T: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        mut url: String,
        query: Option<&[(&str, &str)]>,
        body: Option<&[u8]>,
    ) -> Result<T> {
        if let Some(q) = query {
            let query_string: String = q
                .iter()
                .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
                .collect::<Vec<_>>()
                .join("&");
            if !query_string.is_empty() {
                url.push('?');
                url.push_str(&query_string);
            }
        }

        let body_bytes = body.unwrap_or(&[]);
        let headers = self.request_headers(body_bytes)?;

        let signed_headers = self
            .sign_request(&method, &url, &headers, body_bytes)
            .await?;

        let mut request_builder = self.http_client.request(method.clone(), &url);

        for (name, value) in signed_headers.iter() {
            request_builder = request_builder.header(name, value);
        }

        if !body_bytes.is_empty() {
            request_builder = request_builder.body(body_bytes.to_vec());
        }

        let response = request_builder
            .send()
            .await
            .map_err(|e| Error::Network(format!("Request failed: {e}")))?;

        let status = response.status();

        if !status.is_success() {
            let error_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            return Err(self.map_error(status, &error_body));
        }

        let text = response
            .text()
            .await
            .map_err(|e| Error::Network(format!("Failed to read response: {e}")))?;

        if text.is_empty() {
            // Return empty/default for empty responses
            serde_json::from_str("null").map_err(Error::Json)
        } else {
            serde_json::from_str(&text).map_err(Error::Json)
        }
    }

    async fn request_site_replication<T: for<'de> Deserialize<'de>>(
        &self,
        method: Method,
        path: &str,
        body: Option<&[u8]>,
        operation_label: &'static str,
        mutation_outcome_label: Option<&'static str>,
        uncertain_response_label: Option<&'static str>,
    ) -> Result<T> {
        let body_bytes = body.unwrap_or(&[]);
        if body_bytes.len() > MAX_SITE_REPLICATION_REQUEST_BYTES {
            return Err(Error::RequestRejected(format!(
                "Site replication request size {} exceeds the {} byte limit",
                body_bytes.len(),
                MAX_SITE_REPLICATION_REQUEST_BYTES
            )));
        }

        let url = self.admin_url(path);
        let headers = self.request_headers(body_bytes)?;
        let signed_headers = self
            .sign_request(&method, &url, &headers, body_bytes)
            .await?;
        let mut request_builder = self.http_client.request(method, &url);
        for (name, value) in &signed_headers {
            request_builder = request_builder.header(name, value);
        }
        if !body_bytes.is_empty() {
            request_builder = request_builder.body(body_bytes.to_vec());
        }

        let response = request_builder.send().await.map_err(|error| {
            if let Some(mutation_outcome_label) = mutation_outcome_label {
                Error::Network(format!(
                    "{mutation_outcome_label} outcome is unknown; the request was not retried: {error}"
                ))
            } else {
                Error::Network(format!("Request failed: {error}"))
            }
        })?;
        let status = response.status();
        let limit = if status.is_success() {
            if operation_label.starts_with("Site replication repair") {
                MAX_SITE_REPLICATION_REPAIR_RESPONSE_BYTES
            } else {
                MAX_SITE_REPLICATION_SUCCESS_RESPONSE_BYTES
            }
        } else {
            MAX_SITE_REPLICATION_ERROR_RESPONSE_BYTES
        };
        if response
            .content_length()
            .is_some_and(|content_length| content_length > limit as u64)
        {
            return Err(site_replication_response_rejected(
                uncertain_response_label,
                format!("response exceeds the {limit} byte limit"),
            ));
        }

        let mut bytes = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                if let Some(mutation_outcome_label) = mutation_outcome_label {
                    Error::Network(format!(
                        "{mutation_outcome_label} outcome is unknown; the response could not be read and the request was not retried: {error}"
                    ))
                } else {
                    Error::Network(format!("Failed to read site replication response: {error}"))
                }
            })?;
            if bytes.len().saturating_add(chunk.len()) > limit {
                return Err(site_replication_response_rejected(
                    uncertain_response_label,
                    format!("response exceeds the {limit} byte limit"),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }

        if !status.is_success() {
            let error_body = String::from_utf8_lossy(&bytes);
            let error = self.map_site_replication_error(status, &error_body, operation_label);
            if !status.is_redirection()
                && matches!(error, Error::Network(_))
                && let Some(label) = uncertain_response_label
            {
                return Err(site_replication_response_unknown_network(
                    label,
                    status.as_u16(),
                ));
            }
            return Err(error);
        }
        serde_json::from_slice(&bytes).map_err(|error| {
            if uncertain_response_label.is_some() {
                site_replication_response_rejected(
                    uncertain_response_label,
                    "server returned malformed JSON".to_string(),
                )
            } else {
                Error::Json(error)
            }
        })
    }

    async fn request_bounded_bytes_url(
        &self,
        method: Method,
        url: String,
        query: Option<&[(&str, &str)]>,
        body: Option<&[u8]>,
        response: BoundedJsonResponse,
    ) -> Result<Vec<u8>> {
        self.request_bounded_bytes_url_with_headers(
            method,
            url,
            query,
            body,
            response,
            HeaderMap::new(),
        )
        .await
        .map(|(body, _)| body)
    }

    async fn request_bounded_bytes_url_with_headers(
        &self,
        method: Method,
        mut url: String,
        query: Option<&[(&str, &str)]>,
        body: Option<&[u8]>,
        response: BoundedJsonResponse,
        extra_headers: HeaderMap,
    ) -> Result<(Vec<u8>, HeaderMap)> {
        if let Some(query) = query {
            let query_string = query
                .iter()
                .map(|(key, value)| {
                    format!(
                        "{}={}",
                        urlencoding::encode(key),
                        urlencoding::encode(value)
                    )
                })
                .collect::<Vec<_>>()
                .join("&");
            if !query_string.is_empty() {
                url.push('?');
                url.push_str(&query_string);
            }
        }

        let body_bytes = body.unwrap_or(&[]);
        let mut headers = self.request_headers(body_bytes)?;
        headers.extend(extra_headers);
        let signed_headers = self
            .sign_request(&method, &url, &headers, body_bytes)
            .await?;
        let mut request_builder = self.http_client.request(method, &url);
        for (name, value) in signed_headers.iter() {
            request_builder = request_builder.header(name, value);
        }
        if !body_bytes.is_empty() {
            request_builder = request_builder.body(body_bytes.to_vec());
        }

        let mut http_response = request_builder
            .send()
            .await
            .map_err(|error| Error::Network(format!("Request failed: {error}")))?;
        let status = http_response.status();
        let response_headers = std::mem::take(http_response.headers_mut());
        let response_body =
            read_bounded_response_body(http_response, response.max_bytes, response.name).await?;
        if !status.is_success() {
            if status != StatusCode::NOT_FOUND
                && let Some(error) = crate::auth::temporary_credential_body_error(
                    &String::from_utf8_lossy(&response_body),
                )
            {
                return Err(error);
            }
            return Err((response.error_mapper)(
                self,
                status,
                &String::from_utf8_lossy(&response_body),
            ));
        }

        Ok((response_body, response_headers))
    }

    /// Extract host from endpoint
    fn get_host(&self) -> &str {
        &self.authority
    }

    /// Map HTTP status codes to appropriate errors
    pub(crate) fn map_error(&self, status: StatusCode, body: &str) -> Error {
        if status != StatusCode::NOT_FOUND
            && let Some(error) = crate::auth::temporary_credential_body_error(body)
        {
            return error;
        }
        let mut error = self.classify_response_error(status, body);
        match &mut error {
            Error::Auth(message)
            | Error::NotFound(message)
            | Error::UnsupportedFeature(message)
            | Error::Conflict(message)
            | Error::General(message)
            | Error::Network(message) => self.redact_admin_credentials(message),
            _ => {}
        }
        error
    }

    fn classify_response_error(&self, status: StatusCode, body: &str) -> Error {
        if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) {
            return Error::Auth(body.to_string());
        }

        // The HTTP status takes precedence over stale error bodies returned by a proxy.
        if status == StatusCode::NOT_FOUND {
            return Error::NotFound(body.to_string());
        }

        let structured_error = parse_admin_error(body);
        if status == StatusCode::NOT_IMPLEMENTED
            || structured_error
                .as_ref()
                .is_some_and(|error| error.code.as_deref() == Some("NotImplemented"))
        {
            return Error::UnsupportedFeature(
                structured_error
                    .and_then(|error| error.message)
                    .unwrap_or_else(|| body.to_string()),
            );
        }

        if structured_error
            .as_ref()
            .is_some_and(AdminErrorResponse::is_missing_credentials)
        {
            return Error::Auth(body.to_string());
        }

        match status {
            StatusCode::CONFLICT => Error::Conflict(body.to_string()),
            StatusCode::BAD_REQUEST => Error::General(format!("Bad request: {body}")),
            _ => Error::Network(format!("HTTP {}: {}", status.as_u16(), body)),
        }
    }

    fn map_site_replication_error(
        &self,
        status: StatusCode,
        body: &str,
        operation_label: &str,
    ) -> Error {
        if status != StatusCode::NOT_FOUND
            && let Some(error) = crate::auth::temporary_credential_body_error(body)
        {
            return error;
        }
        if operation_label.starts_with("Site replication repair") {
            return map_site_replication_repair_error(status, body, operation_label);
        }
        if operation_label == "Site replication endpoint binding"
            && status == StatusCode::NOT_FOUND
            && parse_admin_error(body)
                .is_some_and(|error| error.code.as_deref() == Some("NoSuchKey"))
        {
            return Error::NotFound("Site replication registration was not found".to_string());
        }
        if matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
        ) {
            return Error::UnsupportedFeature(format!(
                "{operation_label} is not supported by this server"
            ));
        }
        if status == StatusCode::BAD_REQUEST
            && (site_replication_operation_conflicts(body)
                || (operation_label.starts_with("Site replication resync")
                    && site_replication_resync_conflicts(body)))
        {
            return Error::Conflict(
                "Site replication request conflicts with current server state".to_string(),
            );
        }
        if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) {
            return Error::Auth("Authentication failed for site replication request".to_string());
        }
        if status == StatusCode::CONFLICT {
            return Error::Conflict("Site replication request conflicts with server state".into());
        }
        if operation_label == "Site replication endpoint registration"
            && status == StatusCode::PRECONDITION_FAILED
        {
            return Error::Conflict(
                "Site replication registration identity or revision did not match".to_string(),
            );
        }
        if status == StatusCode::BAD_REQUEST {
            return Error::General("Site replication request was rejected by the server".into());
        }
        Error::Network(format!(
            "Site replication request failed with HTTP {}",
            status.as_u16()
        ))
    }

    fn redact_admin_credentials_in_value(&self, value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(value) => self.redact_admin_credentials(value),
            serde_json::Value::Array(values) => {
                for value in values {
                    self.redact_admin_credentials_in_value(value);
                }
            }
            serde_json::Value::Object(values) => {
                for value in values.values_mut() {
                    self.redact_admin_credentials_in_value(value);
                }
            }
            serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            }
        }
    }

    fn unique_redacted_extension_key(
        &self,
        mut key: String,
        next_suffix: &mut BTreeMap<String, u64>,
        occupied: impl Fn(&str) -> bool,
    ) -> String {
        self.redact_admin_credentials(&mut key);
        let base = key.clone();
        let suffix = next_suffix.entry(base.clone()).or_insert(2);
        while occupied(&key) {
            key = format!("{base}#{suffix}");
            *suffix += 1;
        }
        key
    }

    fn sanitize_replication_extension_value(&self, value: &mut serde_json::Value) {
        match value {
            serde_json::Value::String(value) => self.redact_admin_credentials(value),
            serde_json::Value::Array(values) => {
                for value in values {
                    self.sanitize_replication_extension_value(value);
                }
            }
            serde_json::Value::Object(values) => {
                let mut sanitized = serde_json::Map::with_capacity(values.len());
                let mut next_suffix = BTreeMap::new();
                for (key, mut value) in std::mem::take(values) {
                    let key =
                        self.unique_redacted_extension_key(key, &mut next_suffix, |candidate| {
                            sanitized.contains_key(candidate)
                        });
                    self.sanitize_replication_extension_value(&mut value);
                    sanitized.insert(key, value);
                }
                *values = sanitized;
            }
            serde_json::Value::Null | serde_json::Value::Bool(_) | serde_json::Value::Number(_) => {
            }
        }
    }

    fn sanitize_replication_extensions(
        &self,
        extensions: &mut BTreeMap<String, serde_json::Value>,
    ) {
        let mut sanitized = BTreeMap::new();
        let mut next_suffix = BTreeMap::new();
        for (key, mut value) in std::mem::take(extensions) {
            let key = self.unique_redacted_extension_key(key, &mut next_suffix, |candidate| {
                sanitized.contains_key(candidate)
            });
            self.sanitize_replication_extension_value(&mut value);
            sanitized.insert(key, value);
        }
        *extensions = sanitized;
    }

    fn redact_admin_credentials(&self, value: &mut String) {
        let mut credentials = vec![self.access_key.as_str(), self.secret_key.as_str()];
        credentials.extend(self.session_token.as_deref());
        credentials.sort_by_key(|credential| std::cmp::Reverse(credential.len()));
        for credential in credentials {
            if !credential.is_empty() {
                *value = value.replace(credential, "[REDACTED]");
            }
        }
    }

    fn map_replication_inspection_error(&self, status: StatusCode, body: &str) -> Error {
        if status != StatusCode::NOT_FOUND
            && let Some(error) = crate::auth::temporary_credential_body_error(body)
        {
            return error;
        }
        if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) {
            return Error::Auth("Authentication failed for replication inspection".into());
        }
        if matches!(
            status,
            StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
        ) {
            return Error::UnsupportedFeature(
                "Replication inspection is not supported by this server".into(),
            );
        }
        if status != StatusCode::NOT_FOUND {
            let mut redacted = body.to_string();
            self.redact_admin_credentials(&mut redacted);
            return self.map_error(status, &redacted);
        }
        let structured = parse_admin_error(body);
        let mut safe_message = structured
            .as_ref()
            .and_then(|error| error.message.clone())
            .filter(|message| !message.trim().is_empty());
        if let Some(message) = &mut safe_message {
            self.redact_admin_credentials(message);
        }
        if structured.as_ref().is_some_and(|error| {
            matches!(
                error.code.as_deref(),
                Some(
                    "NoSuchBucket"
                        | "ReplicationConfigurationNotFoundError"
                        | "ReplicationConfigurationNotFound"
                )
            )
        }) {
            return Error::NotFound(safe_message.unwrap_or_else(|| {
                "Bucket or replication configuration was not found".to_string()
            }));
        }
        Error::UnsupportedFeature(
            safe_message.unwrap_or_else(|| "Replication inspection route was not found".into()),
        )
    }

    fn sanitize_replication_scope(&self, scope: &mut Option<ReplicationMetricScope>) {
        if let Some(ReplicationMetricScope::Unknown(value)) = scope {
            self.redact_admin_credentials(value);
        }
    }

    fn sanitize_replication_metrics(&self, metrics: &mut ReplicationMetrics) {
        self.sanitize_replication_scope(&mut metrics.queue_scope);
        self.sanitize_replication_extensions(&mut metrics.extra);
        for (arn, mut target) in std::mem::take(&mut metrics.stats) {
            let mut redacted_arn = arn;
            self.redact_admin_credentials(&mut redacted_arn);
            self.sanitize_replication_scope(&mut target.latency_scope);
            self.sanitize_replication_scope(&mut target.bandwidth_scope);
            self.sanitize_replication_extensions(&mut target.extra);
            metrics.stats.insert(redacted_arn, target);
        }
    }

    fn sanitize_replication_mrf(&self, mrf: &mut ReplicationMrf) {
        self.redact_admin_credentials(&mut mrf.bucket);
        for target in &mut mrf.targets {
            self.redact_admin_credentials(&mut target.arn);
            if let ReplicationMetricScope::Unknown(value) = &mut target.observation_scope {
                self.redact_admin_credentials(value);
            }
            self.sanitize_replication_extensions(&mut target.extra);
        }
        self.sanitize_replication_extensions(&mut mrf.extra);
    }
}

fn map_site_replication_repair_error(
    status: StatusCode,
    body: &str,
    operation_label: &str,
) -> Error {
    if matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
    ) {
        return Error::UnsupportedFeature(format!(
            "{operation_label} is not supported by this server"
        ));
    }
    if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) {
        return Error::Auth("Authentication failed for site-replication repair".to_string());
    }

    let message = parse_admin_error(body)
        .and_then(|error| error.message)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match status {
        StatusCode::BAD_REQUEST if message == "repair operation was not found" => Error::NotFound(
            "The durable site-replication repair operation was not found".to_string(),
        ),
        StatusCode::BAD_REQUEST
            if message == "execute requires a valid preflighttoken"
                || message == "dry-run does not accept preflighttoken or operationid" =>
        {
            Error::General(
                "The site-replication repair preflight token or plan is invalid".to_string(),
            )
        }
        StatusCode::BAD_REQUEST if message == "operationid must be a uuid" => {
            Error::General("The site-replication repair operation ID is invalid".to_string())
        }
        StatusCode::CONFLICT
            if message == "repair operation id is already bound to a different preflight" =>
        {
            Error::Conflict("The repair operation ID is bound to a different preflight".to_string())
        }
        StatusCode::CONFLICT if message == "another site replication repair is active" => {
            Error::Conflict("Another site-replication repair operation is active".to_string())
        }
        StatusCode::CONFLICT => {
            Error::Conflict("Site-replication repair has an operation ID conflict".to_string())
        }
        StatusCode::PRECONDITION_FAILED
            if message == "site replication repair plan changed after partial execution" =>
        {
            Error::Conflict(
                "The site-replication repair plan changed after partial execution".to_string(),
            )
        }
        StatusCode::PRECONDITION_FAILED => Error::Conflict(
            "The site-replication repair preflight or topology is stale".to_string(),
        ),
        status if status.is_server_error() => Error::General(
            "RustFS reported an internal site-replication repair failure".to_string(),
        ),
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
            Error::General("RustFS rejected the site-replication repair request".to_string())
        }
        _ => Error::Network(format!(
            "Site-replication repair request failed with HTTP {}",
            status.as_u16()
        )),
    }
}

fn site_replication_response_rejected(
    mutation_outcome_label: Option<&str>,
    reason: String,
) -> Error {
    if let Some(label) = mutation_outcome_label {
        Error::General(format!(
            "{label} outcome is unknown because the {reason}; do not retry blindly; inspect the persisted operation status and storage state"
        ))
    } else {
        Error::General(format!("Site replication {reason}"))
    }
}

fn site_replication_response_unknown_network(label: &str, status: u16) -> Error {
    Error::Network(format!(
        "{label} outcome is unknown after the server returned HTTP {status}; do not retry blindly; inspect the persisted operation status and storage state"
    ))
}

#[derive(Debug, Deserialize)]
struct AdminErrorResponse {
    #[serde(default, alias = "Code")]
    code: Option<String>,
    #[serde(default, alias = "Message")]
    message: Option<String>,
}

impl AdminErrorResponse {
    fn is_missing_credentials(&self) -> bool {
        self.code.as_deref() == Some("InvalidRequest")
            && matches!(
                self.message.as_deref().map(str::trim),
                Some("get cred failed" | "authentication required" | "missing credentials")
            )
    }
}

fn site_replication_operation_conflicts(body: &str) -> bool {
    let Some(error) = parse_admin_error(body) else {
        return false;
    };
    site_replication_server_invalid_state(
        error.code.as_deref(),
        error.message.as_deref().unwrap_or_default(),
    )
}

fn site_replication_resync_conflicts(body: &str) -> bool {
    let Some(error) = parse_admin_error(body) else {
        return false;
    };
    if error.code.as_deref() != Some("InvalidRequest") {
        return false;
    }

    matches!(
        error
            .message
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "no resync in progress"
            | "invalid peer specified - cannot resync to self"
            | "site replication peer not found"
    )
}

fn site_replication_server_invalid_state(code: Option<&str>, message: &str) -> bool {
    if code.is_some_and(|code| {
        matches!(
            code,
            "SiteReplicationIAMChangePending"
                | "SiteReplicationOperationPending"
                | "SiteReplicationPeerEditPending"
        )
    }) {
        return true;
    }

    let message = message.trim().to_ascii_lowercase();
    if matches!(
        message.as_str(),
        "site replication operation pending"
            | "site replication peer edit pending"
            | "site replication iam change pending"
    ) {
        return true;
    }

    let state_changed = matches!(
        message.as_str(),
        "site replication state changed" | "site replication refresh state changed"
    );
    state_changed && matches!(code, None | Some("InvalidRequest"))
}

fn parse_admin_error(body: &str) -> Option<AdminErrorResponse> {
    serde_json::from_str(body)
        .ok()
        .or_else(|| quick_xml::de::from_str(body).ok())
}

async fn read_bounded_diagnostic_body(response: reqwest::Response) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_DIAGNOSTIC_RESPONSE_BYTES as u64)
    {
        return Err(Error::General(
            "Diagnostic response exceeded the 8 MiB limit".to_string(),
        ));
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|error| Error::Network(format!("Failed to read response: {error}")))?;
        if body.len().saturating_add(chunk.len()) > MAX_DIAGNOSTIC_RESPONSE_BYTES {
            return Err(Error::General(
                "Diagnostic response exceeded the 8 MiB limit".to_string(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn read_bounded_response_body(
    response: reqwest::Response,
    max_response_bytes: usize,
    response_name: &str,
) -> Result<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|length| length > max_response_bytes as u64)
    {
        return Err(Error::General(format!(
            "{response_name} exceeded the {max_response_bytes}-byte response limit"
        )));
    }

    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|error| Error::Network(format!("Failed to read response: {error}")))?;
        if body.len().saturating_add(chunk.len()) > max_response_bytes {
            return Err(Error::General(format!(
                "{response_name} exceeded the {max_response_bytes}-byte response limit"
            )));
        }
        body.extend_from_slice(&chunk);
    }

    Ok(body)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackgroundHealStatusResponse {
    #[serde(default)]
    state: Option<HealRuntimeState>,
    #[serde(default)]
    cluster_status_complete: Option<bool>,
    #[serde(default)]
    coverage: Option<BackgroundHealCoverage>,
    #[serde(default)]
    bitrot_start_time: Option<String>,
    #[serde(default)]
    bitrot_start_cycle: u64,
    #[serde(default)]
    current_scan_mode: Option<u8>,
    #[serde(default)]
    heal_queue_length: u64,
    #[serde(default)]
    heal_active_tasks: u64,
    #[serde(default)]
    heal_operations: Option<BackgroundHealOperations>,
    #[serde(default)]
    progress: Option<HealProgressResponse>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BackgroundHealOperations {
    #[serde(default)]
    queue_length: u64,
    #[serde(default)]
    active_tasks: u64,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct HealProgressResponse {
    #[serde(default)]
    objects_scanned: u64,
    #[serde(default)]
    objects_healed: u64,
    #[serde(default)]
    objects_failed: u64,
    #[serde(default)]
    bytes_scanned: u64,
    #[serde(default)]
    bytes_healed: u64,
    #[serde(default)]
    bytes_processed: u64,
}

impl HealProgressResponse {
    fn apply_to_status(&self, status: &mut HealStatus) {
        status.items_scanned = self.objects_scanned;
        status.items_healed = self.objects_healed;
        status.items_failed = self.objects_failed;
        status.bytes_scanned = self.bytes_scanned.max(self.bytes_processed);
        status.bytes_healed = self.bytes_healed;
    }
}

impl From<BackgroundHealStatusResponse> for HealStatus {
    fn from(response: BackgroundHealStatusResponse) -> Self {
        let scan_mode = background_heal_scan_mode(response.current_scan_mode);
        let legacy_healing = scan_mode.is_none() && response.bitrot_start_time.is_some();
        let queue_length = response
            .heal_operations
            .as_ref()
            .map_or(response.heal_queue_length, |operations| {
                response.heal_queue_length.max(operations.queue_length)
            });
        let active_tasks = response
            .heal_operations
            .as_ref()
            .map_or(response.heal_active_tasks, |operations| {
                response.heal_active_tasks.max(operations.active_tasks)
            });

        let legacy_status_healing = matches!(scan_mode, Some(HealScanMode::Deep))
            || queue_length > 0
            || active_tasks > 0
            || legacy_healing;
        let healing = match response.state {
            Some(HealRuntimeState::Active) => true,
            Some(
                HealRuntimeState::Disabled
                | HealRuntimeState::Uninitialized
                | HealRuntimeState::Idle,
            ) => false,
            // Unknown runtime state does not make legacy scan timestamps authoritative.
            Some(HealRuntimeState::Degraded | HealRuntimeState::Unknown) => {
                queue_length > 0 || active_tasks > 0
            }
            None => legacy_status_healing,
        };

        let mut status = Self {
            healing,
            cluster_status_complete: response.cluster_status_complete,
            coverage: response.coverage,
            started: response.bitrot_start_time,
            scan_mode,
            scan_cycle: response.bitrot_start_cycle,
            heal_queue_length: queue_length,
            heal_active_tasks: active_tasks,
            ..Default::default()
        };
        status.state = response.state;
        if let Some(progress) = response.progress {
            progress.apply_to_status(&mut status);
        }
        status
    }
}

fn background_heal_scan_mode(scan_mode: Option<u8>) -> Option<HealScanMode> {
    match scan_mode {
        Some(1) => Some(HealScanMode::Normal),
        Some(2) => Some(HealScanMode::Deep),
        _ => None,
    }
}

#[derive(Debug, Deserialize)]
struct ServerInfoResponse {
    info: ClusterInfo,
}

#[derive(Debug, Deserialize)]
struct StorageInfoResponse {
    info: StorageInfo,
}

fn diagnostic_route_error(error: Error, feature: &str) -> Error {
    match error {
        Error::NotFound(_) => {
            Error::UnsupportedFeature(format!("{feature} is unavailable on this RustFS server"))
        }
        error => error,
    }
}

fn kms_service_state(value: &serde_json::Value) -> (KmsServiceState, Option<String>) {
    match value {
        serde_json::Value::String(state) => {
            let state = state.trim();
            let state = if ["notconfigured", "not-configured", "not_configured"]
                .iter()
                .any(|candidate| state.eq_ignore_ascii_case(candidate))
            {
                KmsServiceState::NotConfigured
            } else if state.eq_ignore_ascii_case("configured") {
                KmsServiceState::Configured
            } else if state.eq_ignore_ascii_case("running") {
                KmsServiceState::Running
            } else if state.eq_ignore_ascii_case("error") {
                KmsServiceState::Error
            } else {
                KmsServiceState::Unknown
            };
            (state, None)
        }
        serde_json::Value::Object(status) => status
            .get("Error")
            .or_else(|| status.get("error"))
            .and_then(serde_json::Value::as_str)
            .map_or((KmsServiceState::Unknown, None), |_| {
                (
                    KmsServiceState::Error,
                    Some("KMS service reported an error".to_string()),
                )
            }),
        _ => (KmsServiceState::Unknown, None),
    }
}

impl AdminClient {
    pub async fn kms_configure(&self, request: &KmsConfigureRequest) -> Result<KmsServiceState> {
        self.kms_send_configuration(false, request).await
    }
    pub async fn kms_reconfigure(&self, request: &KmsConfigureRequest) -> Result<KmsServiceState> {
        self.kms_send_configuration(true, request).await
    }
    async fn kms_send_configuration(
        &self,
        reconfigure: bool,
        request: &KmsConfigureRequest,
    ) -> Result<KmsServiceState> {
        request.validate(reconfigure)?;
        let kms = self
            .v5(
                Method::GET,
                "kms/config",
                &[("view", "REVISION_ONLY")],
                None,
            )
            .await?;
        let method = if reconfigure {
            "kms:reconfigure"
        } else {
            "kms:configure"
        };
        let mut configuration = serde_json::to_value(request)?;
        configuration
            .as_object_mut()
            .ok_or_else(bad)?
            .retain(|_, value| !value.is_null());
        let body = json!({
            "configuration":configuration,
            "etag":revision(&kms)?,
            "requestId":uuid::Uuid::new_v4().to_string()
        });
        let v = self.v5_post(method, body).await?;
        Ok(kms_service_state(&native::kms_result(v)?["state"]).0)
    }
}

#[async_trait]
impl CapabilityApi for AdminClient {
    async fn discover_capabilities(&self, _refresh: bool) -> Result<CapabilityReport> {
        let caps = self.get_v5_api_capabilities().await?;
        let mut entries = Vec::new();
        for (name, method) in [
            (IAM_POLICY_DETACH_CAPABILITY, "DetachPolicies"),
            (IAM_POLICY_ENTITIES_CAPABILITY, "SearchPolicyBindings"),
            (IAM_ACCESS_KEYS_BULK_CAPABILITY, "SearchAccessKeys"),
            (IAM_ACCESS_KEYS_BULK_LDAP_CAPABILITY, "SearchAccessKeys"),
            (IAM_ACCESS_KEYS_BULK_OPENID_CAPABILITY, "SearchAccessKeys"),
            (
                DiagnosticCapability::InspectArchive.name(),
                "CreateInspectionArchive",
            ),
            ("admin.data-usage", "GetDataUsage"),
            (DiagnosticCapability::DriveObservations.name(), "GetStorage"),
            (
                DiagnosticCapability::HealthSnapshot.name(),
                "GetHealthReport",
            ),
            (
                DiagnosticCapability::ClusterSnapshot.name(),
                "GetClusterSnapshot",
            ),
            (
                DiagnosticCapability::ExtensionsCatalog.name(),
                "ListExtensions",
            ),
        ] {
            if caps.methods.iter().any(|m| m == method) {
                entries.push(CapabilityEntry {
                    name: name.into(),
                    availability: CapabilityAvailability::Available,
                    reason: None,
                })
            }
        }
        if caps.user_policy_edits() {
            entries.push(CapabilityEntry {
                name: IAM_USER_POLICY_DETACH_CAPABILITY.into(),
                availability: CapabilityAvailability::Available,
                reason: None,
            });
        }
        Ok(CapabilityReport {
            server_version: None,
            runtime_path: "/rustfs/admin/v5/apiCapabilities".into(),
            extensions_path: "/rustfs/admin/v5/extensions".into(),
            cluster_snapshot_path: "/rustfs/admin/v5/clusterSnapshot".into(),
            capabilities: entries,
            extensions: vec![],
            cluster: ClusterSnapshotMetadata {
                summary: None,
                runtime_capabilities_path: None,
                extensions_catalog_path: None,
            },
        })
    }
}

#[async_trait]
impl IamReadApi for AdminClient {
    async fn policy_entities(&self, query: &PolicyEntitiesQuery) -> Result<PolicyEntitiesResult> {
        self.v5_entities(query).await
    }
}

#[async_trait]
impl BulkAccessKeyApi for AdminClient {
    async fn list_access_keys_bulk(
        &self,
        query: &BulkAccessKeyQuery,
    ) -> Result<Vec<AccessKeyRecord>> {
        self.v5_keys(query).await
    }
}

#[async_trait]
impl IamMutationApi for AdminClient {
    async fn detach_policies(&self, request: &PolicyDetachRequest) -> Result<PolicyDetachResult> {
        let detached = self
            .v5_binding_change(
                request.entity == PolicyDetachEntity::Group,
                &request.entity_name,
                &request.policies,
                false,
            )
            .await?;
        let unchanged = request
            .policies
            .iter()
            .filter(|p| !detached.contains(p))
            .cloned()
            .collect();
        Ok(PolicyDetachResult {
            entity: request.entity,
            entity_name: request.entity_name.clone(),
            attached: Vec::new(),
            detached,
            unchanged,
            updated_at: jiff::Timestamp::now(),
        })
    }
}

#[async_trait]
impl BucketMetadataApi for AdminClient {
    async fn export_bucket_metadata(&self, bucket: Option<&str>) -> Result<BucketMetadataArchive> {
        let buckets = if let Some(b) = bucket {
            vec![b.to_owned()]
        } else {
            self.pages("bucketSummaries", "bucketSummaries", &[], None)
                .await?
                .iter()
                .map(|b| Ok(field(b, "bucket")?.to_owned()))
                .collect::<Result<Vec<_>>>()?
        };
        let artifact = self
            .v5_completed("bucketMetadataExports", json!({"buckets":buckets}))
            .await?;
        BucketMetadataArchive::new(
            self.v5_download(
                &artifact,
                "application/zip",
                MAX_BUCKET_METADATA_ARCHIVE_BYTES,
            )
            .await?,
        )
    }

    async fn import_bucket_metadata(&self, archive: BucketMetadataArchive) -> Result<()> {
        self.v5_archive_import(archive.into_bytes().to_vec(), false)
            .await
            .map(|_| ())
    }
}

#[async_trait]
impl IamArchiveApi for AdminClient {
    async fn export_iam_archive(&self) -> Result<Vec<u8>> {
        let artifact = self.v5_completed("iamExports", json!({})).await?;
        self.v5_download(&artifact, "application/zip", MAX_IAM_ARCHIVE_BYTES)
            .await
    }

    async fn import_iam_archive(&self, archive: Vec<u8>) -> Result<IamArchiveImportResult> {
        if archive.len() > MAX_IAM_ARCHIVE_BYTES {
            return Err(Error::RequestRejected("IAM archive too large".into()));
        }
        let totals = self.v5_archive_import(archive, true).await?;
        Ok(IamArchiveImportResult {
            totals: Some(totals),
            ..Default::default()
        })
    }

    async fn iam_archive_conflicts(
        &self,
        inventory: &IamArchiveInventory,
    ) -> Result<IamArchiveInventory> {
        let users = self
            .list_users()
            .await
            .map_err(sanitize_iam_preflight_error)?
            .into_iter()
            .map(|entry| entry.access_key)
            .collect::<std::collections::BTreeSet<_>>();
        let groups = self
            .list_groups()
            .await
            .map_err(sanitize_iam_preflight_error)?
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        let policies = self
            .list_policies()
            .await
            .map_err(sanitize_iam_preflight_error)?
            .into_iter()
            .map(|entry| entry.name)
            .collect::<std::collections::BTreeSet<_>>();
        let service_accounts = self
            .list_service_accounts(None)
            .await
            .map_err(sanitize_iam_preflight_error)?
            .into_iter()
            .map(|entry| entry.access_key)
            .collect::<std::collections::BTreeSet<_>>();
        Ok(IamArchiveInventory {
            users: inventory
                .users
                .iter()
                .filter(|name| users.contains(*name))
                .cloned()
                .collect(),
            groups: inventory
                .groups
                .iter()
                .filter(|name| groups.contains(*name))
                .cloned()
                .collect(),
            policies: inventory
                .policies
                .iter()
                .filter(|name| policies.contains(*name))
                .cloned()
                .collect(),
            service_accounts: inventory
                .service_accounts
                .iter()
                .filter(|name| service_accounts.contains(*name))
                .cloned()
                .collect(),
        })
    }
}

fn sanitize_iam_preflight_error(error: Error) -> Error {
    match error {
        Error::Auth(_) => {
            Error::Auth("Permission denied during IAM conflict preflight".to_string())
        }
        Error::NotFound(_) | Error::UnsupportedFeature(_) => Error::UnsupportedFeature(
            "IAM conflict preflight is not supported by this RustFS server".to_string(),
        ),
        Error::Network(_) => Error::Network("IAM conflict preflight request failed".to_string()),
        Error::Conflict(_) => {
            Error::Conflict("IAM conflict preflight could not read destination state".to_string())
        }
        _ => Error::General("IAM conflict preflight returned an invalid response".to_string()),
    }
}

#[async_trait]
impl DiagnosticReadApi for AdminClient {
    async fn health_snapshot(&self) -> Result<DetailedHealthSnapshot> {
        self.request_bounded_json_url(
            Method::GET,
            format!("{}/rustfs/admin/v5/healthReport?view=DETAIL", self.endpoint),
        )
        .await
        .map_err(|error| diagnostic_route_error(error, "Detailed health snapshot"))
    }

    async fn cluster_snapshot(&self) -> Result<ClusterSnapshotDocument> {
        self.request_bounded_json_url(
            Method::GET,
            format!(
                "{}/rustfs/admin/v5/clusterSnapshot?view=DETAIL",
                self.endpoint
            ),
        )
        .await
        .map_err(|error| diagnostic_route_error(error, "Cluster snapshot"))
    }

    async fn extensions_catalog(&self) -> Result<ExtensionsCatalog> {
        self.request_bounded_json_url(
            Method::GET,
            format!("{}/rustfs/admin/v5/extensions?view=DETAIL", self.endpoint),
        )
        .await
        .map_err(|error| diagnostic_route_error(error, "Extension catalog"))
    }
}

#[async_trait]
impl InspectArchiveApi for AdminClient {
    async fn inspect_archive_capability(&self) -> Result<InspectArchiveCapabilityContract> {
        use rc_core::admin::*;
        let caps = self.get_v5_api_capabilities().await?;
        if ![
            "CreateUpload",
            "WriteUpload",
            "CreateInspectionArchive",
            "DownloadArtifact",
        ]
        .iter()
        .all(|name| caps.methods.iter().any(|m| m == name))
        {
            return Err(Error::UnsupportedFeature(
                "Inspection archive not advertised".into(),
            ));
        }
        Ok(InspectArchiveCapabilityContract {
            state: RuntimeCapabilityStatus {
                state: RuntimeCapabilityState::Supported,
                reason: None,
                extra: Default::default(),
            },
            route: "/rustfs/admin/v5/inspectionArchives".into(),
            archive_version: INSPECT_ARCHIVE_VERSION,
            content_type: INSPECT_ARCHIVE_CONTENT_TYPE.into(),
            encryption: INSPECT_ARCHIVE_ENCRYPTION.into(),
            completion_contract: INSPECT_ARCHIVE_COMPLETION.into(),
            max_bytes: MAX_INSPECT_ARCHIVE_BYTES,
            max_duration_secs: MAX_INSPECT_ARCHIVE_DURATION.as_secs(),
            max_metadata_bytes_per_drive: MAX_INSPECT_ARCHIVE_METADATA_BYTES_PER_DRIVE,
            extra: Default::default(),
        })
    }

    async fn download_inspect_archive(
        &self,
        request: InspectArchiveTransportRequest,
        temporary_directory: &std::path::Path,
    ) -> Result<EncryptedInspectArchive> {
        tokio::time::timeout(
            request.timeout,
            self.v5_inspect(request, temporary_directory),
        )
        .await
        .map_err(|_| Error::Network("Inspection archive timed out".into()))?
    }
}

#[async_trait]
impl ConfigApi for AdminClient {
    async fn get_config(&self, selector: &str) -> Result<ConfigDocument> {
        self.directives(Some(selector)).await
    }
    async fn get_full_config(&self) -> Result<ConfigDocument> {
        self.directives(None).await
    }
    async fn set_config(&self, directive: &str, etag: &str) -> Result<ConfigMutationResult> {
        self.write_directives("SET", directive, etag).await
    }
    async fn delete_config(&self, directive: &str, etag: &str) -> Result<ConfigMutationResult> {
        self.write_directives("DELETE", directive, etag).await
    }
    async fn config_help(
        &self,
        subsystem: Option<&str>,
        key: Option<&str>,
        env_only: bool,
    ) -> Result<ConfigHelp> {
        let subsystem = subsystem
            .filter(|_| !env_only)
            .ok_or_else(|| Error::UnsupportedFeature("Choose one configuration schema".into()))?;
        let schema = self.get_v5_config_schema(subsystem).await?;
        Ok(ConfigHelp {
            subsystem: subsystem.into(),
            description: String::new(),
            multiple_targets: false,
            keys: schema
                .fields
                .into_iter()
                .filter(|f| key.is_none_or(|k| f.key == k))
                .map(|f| rc_core::admin::ConfigHelpEntry {
                    key: f.key,
                    value_type: f.kind,
                    description: String::new(),
                    optional: false,
                    multiple_targets: false,
                })
                .collect(),
        })
    }
    async fn config_history(&self, count: usize) -> Result<Vec<ConfigHistoryEntry>> {
        let mut result = Vec::new();
        let mut token = None;
        let mut seen = std::collections::HashSet::new();
        while result.len() < count {
            let page = self
                .list_v5_config_revisions(None, (count - result.len()).min(500), token.as_deref())
                .await?;
            for row in page.config_revisions {
                result.push(ConfigHistoryEntry {
                    restore_id: id(&row.name, "configRevisions")?.into(),
                    create_time: row.create_time,
                    data: None,
                })
            }
            let Some(next) = page.next_page_token else {
                break;
            };
            if !seen.insert(next.clone()) {
                return Err(bad());
            }
            token = Some(next);
        }
        Ok(result)
    }

    async fn restore_config(&self, restore_id: &str) -> Result<()> {
        self.v5_config_restore(restore_id, false).await.map(|_| ())
    }

    async fn import_config(&self, document: &ConfigDocument) -> Result<()> {
        self.write_directives("REPLACE", &document.content, &document.etag)
            .await
            .map(|_| ())
    }
    async fn get_module_switches(&self) -> Result<ModuleSwitches> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn set_module_switches(&self, _switches: &ModuleSwitches) -> Result<ModuleSwitches> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }
}

fn config_applied(headers: &HeaderMap) -> bool {
    headers
        .get("x-rustfs-config-applied")
        .or_else(|| headers.get("x-minio-config-applied"))
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case("true"))
}

#[async_trait]
impl ObservabilityApi for AdminClient {
    async fn scanner_status(&self) -> Result<ScannerStatus> {
        self.request_url(
            Method::GET,
            format!("{}/rustfs/admin/v5/scanner?view=DETAIL", self.endpoint),
            None,
            None,
        )
        .await
        .map_err(|error| observability_route_error(error, "Scanner status"))
    }

    async fn storage_info(&self) -> Result<StorageInfo> {
        let response: StorageInfoResponse = self
            .request_url(
                Method::GET,
                format!("{}/rustfs/admin/v5/storage?view=DETAIL", self.endpoint),
                None,
                None,
            )
            .await
            .map_err(|error| observability_route_error(error, "Storage information"))?;
        Ok(response.info)
    }

    async fn realtime_metrics(&self, query: &MetricsQuery) -> Result<MetricsBatch> {
        if query.samples == 0 || query.samples > MAX_METRICS_SAMPLES {
            return Err(Error::InvalidPath(format!(
                "Metrics samples must be between 1 and {MAX_METRICS_SAMPLES}"
            )));
        }

        let disks = query.disks.join(",");
        let hosts = query.hosts.join(",");
        let interval = query.interval.clone().unwrap_or_default();
        let samples = query.samples.to_string();
        let types = query.types_mask().to_string();
        let mut params = Vec::new();
        if !disks.is_empty() {
            params.push(("disks", disks.as_str()));
        }
        if !hosts.is_empty() {
            params.push(("hosts", hosts.as_str()));
        }
        if !interval.is_empty() {
            params.push(("interval", interval.as_str()));
        }
        params.push(("n", samples.as_str()));
        params.push(("types", types.as_str()));
        if query.by_disk {
            params.push(("by-disk", "true"));
        }
        if query.by_host {
            params.push(("by-host", "true"));
        }
        if let Some(job_id) = query.job_id.as_deref() {
            params.push(("by-jobID", job_id));
        }
        if let Some(deployment_id) = query.deployment_id.as_deref() {
            params.push(("by-depID", deployment_id));
        }

        let mut url = format!("{}/rustfs/admin/media/v5/realtime", self.endpoint);
        let query_string = params
            .iter()
            .map(|(key, value)| {
                format!(
                    "{}={}",
                    urlencoding::encode(key),
                    urlencoding::encode(value)
                )
            })
            .collect::<Vec<_>>()
            .join("&");
        url.push('?');
        url.push_str(&query_string);

        let headers = self.request_headers(&[])?;
        let signed_headers = self.sign_request(&Method::GET, &url, &headers, &[]).await?;
        let mut request_builder = self.http_client.get(&url);
        for (name, value) in &signed_headers {
            request_builder = request_builder.header(name, value);
        }
        let response = request_builder
            .send()
            .await
            .map_err(|error| Error::Network(format!("Request failed: {error}")))?;
        let status = response.status();
        if !status.is_success() {
            let body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            return Err(observability_route_error(
                self.map_error(status, &body),
                "Realtime metrics",
            ));
        }

        let mut stream = response.bytes_stream();
        let mut pending = Vec::new();
        let mut snapshots = Vec::new();
        let mut encoded_bytes = 0usize;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk
                .map_err(|error| Error::Network(format!("Failed to read response: {error}")))?;
            encoded_bytes = encoded_bytes.saturating_add(chunk.len());
            if encoded_bytes > MAX_METRICS_RESPONSE_BYTES {
                return Err(Error::General(format!(
                    "Metrics response exceeded the {MAX_METRICS_RESPONSE_BYTES}-byte limit"
                )));
            }
            pending.extend_from_slice(&chunk);
            parse_metrics_records(&mut pending, &mut snapshots, false)?;
            if snapshots.len() > usize::from(query.samples) {
                return Err(Error::General(format!(
                    "Metrics response exceeded the requested {} record limit",
                    query.samples
                )));
            }
        }
        parse_metrics_records(&mut pending, &mut snapshots, true)?;
        if snapshots.len() > usize::from(query.samples) {
            return Err(Error::General(format!(
                "Metrics response exceeded the requested {} record limit",
                query.samples
            )));
        }

        // An empty single-sample response has a dedicated legacy display.
        if query.samples > 1 && snapshots.len() < usize::from(query.samples) {
            return Err(Error::Network(format!(
                "Incomplete metrics stream: requested {} snapshots, received {}",
                query.samples,
                snapshots.len()
            )));
        }

        Ok(MetricsBatch {
            snapshots,
            encoded_bytes,
        })
    }
}

fn observability_route_error(error: Error, feature: &str) -> Error {
    match error {
        Error::NotFound(_) => {
            Error::UnsupportedFeature(format!("{feature} is unavailable on this RustFS server"))
        }
        error => error,
    }
}

fn safe_config_error(status: StatusCode) -> Error {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Error::Auth("Server denied configuration access".to_string())
        }
        StatusCode::NOT_FOUND => Error::NotFound(
            "Configuration API route or requested resource was not found".to_string(),
        ),
        StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => {
            Error::Conflict("Server configuration changed before mutation".to_string())
        }
        StatusCode::NOT_IMPLEMENTED => Error::UnsupportedFeature(
            "Server does not implement this configuration operation".to_string(),
        ),
        StatusCode::BAD_REQUEST => Error::Config(
            "Server rejected the configuration request; review `rc admin config help`".to_string(),
        ),
        _ => Error::Network(format!(
            "Configuration request failed with HTTP {}",
            status.as_u16()
        )),
    }
}

fn parse_metrics_records(
    pending: &mut Vec<u8>,
    snapshots: &mut Vec<RealtimeMetrics>,
    flush: bool,
) -> Result<()> {
    loop {
        let record_end = pending.iter().position(|byte| *byte == b'\n');
        let record = match record_end {
            Some(index) => pending.drain(..=index).collect::<Vec<_>>(),
            None if flush && !pending.is_empty() => std::mem::take(pending),
            None => break,
        };
        let record = record.strip_suffix(b"\n").unwrap_or(record.as_slice());
        let record = record.strip_suffix(b"\r").unwrap_or(record);
        if record.is_empty() {
            continue;
        }
        if record.len() > MAX_METRICS_LINE_BYTES {
            return Err(Error::General(format!(
                "Metrics record exceeded the {MAX_METRICS_LINE_BYTES}-byte record limit"
            )));
        }
        snapshots.push(serde_json::from_slice(record).map_err(Error::Json)?);
    }
    if pending.len() > MAX_METRICS_LINE_BYTES {
        return Err(Error::General(format!(
            "Metrics record exceeded the {MAX_METRICS_LINE_BYTES}-byte record limit"
        )));
    }
    Ok(())
}

#[async_trait]
impl AdminApi for AdminClient {
    // ==================== Cluster Operations ====================

    async fn cluster_info(&self) -> Result<ClusterInfo> {
        let response: ServerInfoResponse = self
            .request_url(
                Method::GET,
                format!("{}/rustfs/admin/v5/cluster?view=DETAIL", self.endpoint),
                None,
                None,
            )
            .await?;
        Ok(response.info)
    }

    async fn heal_status(&self) -> Result<HealStatus> {
        let response: BackgroundHealStatusResponse = self
            .request_url(
                Method::GET,
                format!("{}/rustfs/admin/v5/healSummary?view=DETAIL", self.endpoint),
                None,
                None,
            )
            .await?;
        Ok(response.into())
    }

    async fn heal_start(&self, _request: HealStartRequest) -> Result<HealStatus> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn heal_task_status(&self, _request: HealTaskRequest) -> Result<HealStatus> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn heal_stop(&self) -> Result<()> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn heal_task_stop(&self, _request: HealTaskRequest) -> Result<HealStatus> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn list_pools(&self) -> Result<Vec<PoolStatus>> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn pool_status(&self, _target: PoolTarget) -> Result<PoolStatus> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn decommission_start(&self, _target: PoolTarget) -> Result<()> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn decommission_cancel(&self, _target: PoolTarget) -> Result<()> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn decommission_clear(&self, _target: PoolTarget) -> Result<()> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn decommission_status(&self, _target: Option<PoolTarget>) -> Result<DecommissionStatus> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn rebalance_start(&self) -> Result<RebalanceStartResult> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn rebalance_status(&self) -> Result<RebalanceStatus> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn rebalance_stop(&self) -> Result<()> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    // ==================== User Operations ====================

    async fn list_users(&self) -> Result<Vec<User>> {
        self.pages("users", "users", &[], None)
            .await?
            .iter()
            .map(native::iam::user)
            .collect()
    }

    async fn get_user(&self, access_key: &str) -> Result<User> {
        let v = self
            .v5(
                Method::GET,
                &resource("users", access_key)?,
                &[("view", "DETAIL")],
                None,
            )
            .await?;
        let user = native::iam::user(&v)?;
        if user.access_key != access_key {
            return Err(bad());
        }
        Ok(user)
    }

    async fn create_user(&self, access_key: &str, secret_key: &str) -> Result<User> {
        let v = self
            .v5(
                Method::POST,
                "users",
                &[("userId", access_key)],
                Some(json!({"secretKey":secret_key})),
            )
            .await?;
        let mut user = native::iam::user(&v)?;
        if user.access_key != access_key {
            return Err(bad());
        }
        user.secret_key = Some(secret_key.into());
        Ok(user)
    }

    async fn delete_user(&self, access_key: &str) -> Result<()> {
        self.v5_delete("users", access_key).await
    }

    async fn set_user_status(&self, access_key: &str, status: UserStatus) -> Result<()> {
        let user = self.v5_resource("users", access_key).await?;
        let action = match status {
            UserStatus::Enabled => "enable",
            UserStatus::Disabled => "disable",
        };
        self.v5_post(
            &format!("{}:{action}", resource("users", access_key)?),
            json!({"etag":revision(&user)?}),
        )
        .await
        .map(|_| ())
    }

    // ==================== Policy Operations ====================

    async fn list_policies(&self) -> Result<Vec<PolicyInfo>> {
        self.pages("policies", "policies", &[], None)
            .await?
            .iter()
            .map(|v| {
                Ok(PolicyInfo {
                    name: id(field(v, "name")?, "policies")?.into(),
                })
            })
            .collect()
    }

    async fn get_policy(&self, name: &str) -> Result<Policy> {
        let v = self.v5_resource("policies", name).await?;
        if !v["document"].is_object() {
            return Err(bad());
        }
        Ok(Policy::new(name, v["document"].to_string()))
    }

    async fn create_policy(&self, name: &str, policy_document: &str) -> Result<()> {
        let document: serde_json::Value = serde_json::from_str(policy_document)?;
        self.v5(
            Method::POST,
            "policies",
            &[("policyId", name)],
            Some(json!({"document":document})),
        )
        .await
        .map(|_| ())
    }

    async fn delete_policy(&self, name: &str) -> Result<()> {
        self.v5_delete("policies", name).await
    }

    async fn attach_policy(
        &self,
        policy_names: &[String],
        entity_type: PolicyEntity,
        entity_name: &str,
    ) -> Result<()> {
        self.v5_binding_change(
            entity_type == PolicyEntity::Group,
            entity_name,
            policy_names,
            true,
        )
        .await
        .map(|_| ())
    }

    async fn detach_policy(
        &self,
        policy_names: &[String],
        entity_type: PolicyEntity,
        entity_name: &str,
    ) -> Result<()> {
        let entity = match entity_type {
            PolicyEntity::User => PolicyDetachEntity::User,
            PolicyEntity::Group => PolicyDetachEntity::Group,
        };
        let request =
            PolicyDetachRequest::new(policy_names.to_vec(), entity, entity_name.to_string())?;
        IamMutationApi::detach_policies(self, &request)
            .await
            .map(|_| ())
    }

    // ==================== Group Operations ====================

    async fn list_groups(&self) -> Result<Vec<String>> {
        self.pages("groups", "groups", &[], None)
            .await?
            .iter()
            .map(|v| Ok(id(field(v, "name")?, "groups")?.into()))
            .collect()
    }

    async fn get_group(&self, name: &str) -> Result<Group> {
        let group = self.get_v5_group(name).await?;
        Ok(Group {
            name: name.into(),
            policy: (!group.policies.is_empty()).then(|| {
                group
                    .policies
                    .iter()
                    .map(|p| p.trim_start_matches("policies/"))
                    .collect::<Vec<_>>()
                    .join(",")
            }),
            members: group
                .members
                .iter()
                .map(|m| m.trim_start_matches("users/").into())
                .collect(),
            status: if group.status == "ENABLED" {
                GroupStatus::Enabled
            } else {
                GroupStatus::Disabled
            },
        })
    }

    async fn create_group(&self, _name: &str, _members: Option<&[String]>) -> Result<Group> {
        let members = _members.unwrap_or_default();
        let refs: Vec<_> = members.iter().map(|m| format!("users/{m}")).collect();
        self.create_v5_group(_name, &refs).await?;
        Ok(Group {
            name: _name.into(),
            members: members.into(),
            policy: None,
            status: GroupStatus::Enabled,
        })
    }

    async fn delete_group(&self, name: &str) -> Result<()> {
        self.v5_delete("groups", name).await
    }

    async fn set_group_status(&self, name: &str, status: GroupStatus) -> Result<()> {
        let g = self.get_v5_group(name).await?;
        let tag = g.etag.as_deref().ok_or_else(bad)?;
        match status {
            GroupStatus::Enabled => self.enable_v5_group(name, tag).await,
            GroupStatus::Disabled => self.disable_v5_group(name, tag).await,
        }
        .map(|_| ())
    }

    async fn add_group_members(&self, group: &str, members: &[String]) -> Result<()> {
        let g = self.get_v5_group(group).await?;
        let tag = g.etag.as_deref().ok_or_else(bad)?;
        let refs: Vec<_> = members.iter().map(|m| format!("users/{m}")).collect();
        self.add_v5_group_members(group, &refs, tag)
            .await
            .map(|_| ())
    }

    async fn remove_group_members(&self, group: &str, members: &[String]) -> Result<()> {
        let g = self.get_v5_group(group).await?;
        let tag = g.etag.as_deref().ok_or_else(bad)?;
        let refs: Vec<_> = members.iter().map(|m| format!("users/{m}")).collect();
        self.remove_v5_group_members(group, &refs, tag)
            .await
            .map(|_| ())
    }

    // ==================== Service Account Operations ====================

    async fn list_service_accounts(&self, user: Option<&str>) -> Result<Vec<ServiceAccount>> {
        let parent = user.map(|u| format!("users/{u}"));
        let q = parent.as_deref().map(|p| [("parent", p)]);
        self.pages(
            "serviceAccounts",
            "serviceAccounts",
            q.as_ref().map_or(&[], |p| p.as_slice()),
            None,
        )
        .await?
        .iter()
        .map(native::iam::service_account)
        .collect()
    }

    async fn get_service_account(&self, access_key: &str) -> Result<ServiceAccount> {
        native::iam::service_account(&self.v5_resource("serviceAccounts", access_key).await?)
    }

    async fn create_service_account(
        &self,
        request: CreateServiceAccountRequest,
    ) -> Result<ServiceAccount> {
        let mut body = json!({"parent":format!("users/{}",request.target_user.as_ref().unwrap_or(&self.access_key)),"accessKey":request.access_key,"secretKey":request.secret_key,"displayName":request.name,"description":request.description,"expireTime":request.expiry});
        if let Some(p) = request.policy {
            body["policy"] = serde_json::from_str(&p)?;
        }
        body.as_object_mut()
            .ok_or_else(bad)?
            .retain(|_, v| !v.is_null());
        let mut sa = native::iam::service_account(&self.v5_post("serviceAccounts", body).await?)?;
        if sa.access_key != request.access_key {
            return Err(bad());
        }
        sa.secret_key = Some(request.secret_key);
        Ok(sa)
    }

    async fn update_service_account(
        &self,
        access_key: &str,
        request: UpdateServiceAccountRequest,
    ) -> Result<()> {
        self.v5_sa_update(access_key, request).await
    }

    async fn delete_service_account(&self, access_key: &str) -> Result<()> {
        self.v5_delete("serviceAccounts", access_key).await
    }

    async fn get_access_key_info(&self, _access_key: &str) -> Result<AccessKeyInfo> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    // ==================== Bucket Quota Operations ====================

    async fn set_bucket_quota(&self, bucket: &str, quota: u64) -> Result<BucketQuota> {
        self.v5_quota(bucket, Some(quota)).await
    }

    async fn get_bucket_quota(&self, bucket: &str) -> Result<BucketQuota> {
        self.v5_quota(bucket, None).await
    }

    async fn clear_bucket_quota(&self, bucket: &str) -> Result<BucketQuota> {
        self.v5_quota(bucket, Some(0)).await
    }

    // ==================== Tier Operations ====================

    async fn list_tiers(&self) -> Result<Vec<rc_core::admin::TierConfig>> {
        self.v5_tiers().await
    }

    async fn tier_stats(&self, tier: Option<&str>) -> Result<serde_json::Value> {
        let q = tier.map(|t| [("tier", t)]);
        self.v5(
            Method::GET,
            "tierStats",
            q.as_ref().map_or(&[], |q| q.as_slice()),
            None,
        )
        .await
    }

    async fn add_tier(&self, config: rc_core::admin::TierConfig) -> Result<()> {
        self.v5_add_tier(&config).await
    }

    async fn edit_tier(&self, name: &str, creds: rc_core::admin::TierCreds) -> Result<()> {
        self.v5_change_tier(name, Some(&creds)).await.map(|_| ())
    }

    async fn remove_tier(&self, _name: &str, _force: bool) -> Result<()> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn tier_mutation_status(
        &self,
        _name: &str,
        _mutation_id: Option<&str>,
    ) -> Result<TierMutationStatus> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn cancel_tier_mutation(
        &self,
        _name: &str,
        _mutation_id: &str,
    ) -> Result<TierMutationStatus> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn run_manual_transition(
        &self,
        request: ManualTransitionRunRequest,
    ) -> Result<ManualTransitionRunResponse> {
        self.v5_transition_start(&request, true).await
    }
    async fn run_manual_transition_async(
        &self,
        request: ManualTransitionRunRequest,
    ) -> Result<ManualTransitionRunResponse> {
        self.v5_transition_start(&request, false).await
    }
    async fn manual_transition_job_status(
        &self,
        job_id: &str,
    ) -> Result<ManualTransitionJobResponse> {
        let path = resource("transitionJobs", job_id)?;
        let mut detail: ManualTransitionJobResponse = self
            .request_url(
                Method::GET,
                format!("{}/rustfs/admin/v5/{path}", self.endpoint),
                Some(&[("view", "DETAIL")]),
                None,
            )
            .await?;
        if detail.job_id != job_id {
            return Err(bad());
        }
        detail.status_endpoint = format!("/rustfs/admin/v5/{path}?view=DETAIL");
        detail.cancel_endpoint = format!("/rustfs/admin/v5/{path}:cancel");
        Ok(detail)
    }
    async fn cancel_manual_transition_job(
        &self,
        job_id: &str,
    ) -> Result<ManualTransitionJobResponse> {
        let path = resource("transitionJobs", job_id)?;
        let job = self.v5_resource("transitionJobs", job_id).await?;
        let receipt = self
            .v5_post(
                &format!("{path}:cancel"),
                json!({"etag":revision(&job)?,"requestId":uuid::Uuid::new_v4().to_string()}),
            )
            .await?;
        if receipt["name"] != path {
            return Err(bad());
        }
        self.manual_transition_job_status(job_id).await
    }
    // ==================== Replication Target Operations ====================

    async fn set_remote_target(
        &self,
        bucket: &str,
        target: rc_core::replication::BucketTarget,
        update: Option<&[rc_core::replication::RemoteTargetUpdateGroup]>,
    ) -> Result<String> {
        self.v5_write_target(bucket, target, update).await
    }

    async fn list_remote_targets(
        &self,
        bucket: &str,
    ) -> Result<Vec<rc_core::replication::BucketTarget>> {
        self.v5_list_targets(bucket).await
    }

    async fn remove_remote_target(&self, bucket: &str, arn: &str) -> Result<()> {
        self.v5_remove_target(bucket, arn).await
    }

    async fn service_action(&self, _action: &str) -> Result<ServiceActionResult> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn site_replication_info(&self) -> Result<SiteReplicationInfo> {
        self.v5_peer_info().await
    }

    async fn site_replication_edit(
        &self,
        peer: &SiteReplicationPeer,
    ) -> Result<ReplicateEditStatus> {
        self.v5_edit_site(peer).await
    }

    async fn site_replication_resync(
        &self,
        _operation: SiteReplicationResyncOperation,
        _peer: &SiteReplicationPeer,
    ) -> Result<SiteReplicationResyncStatus> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }

    async fn site_replication_add(&self, sites: &[PeerSiteSpec]) -> Result<serde_json::Value> {
        self.site_replication_add_with_ilm_expiry(sites, false)
            .await
    }

    async fn site_replication_status(
        &self,
        options: &SiteStatusOptions,
    ) -> Result<serde_json::Value> {
        self.v5_site_status(options).await
    }

    async fn site_replication_remove(&self, spec: &SiteRemoveSpec) -> Result<serde_json::Value> {
        self.v5_remove_sites(&spec.site_names, spec.remove_all)
            .await
    }

    async fn site_replication_remove_v2(
        &self,
        _spec: &rc_core::admin::SiteRemoveV2Spec,
    ) -> Result<rc_core::admin::SiteRemoveV2Status> {
        Err(Error::UnsupportedFeature("This method uses a retired request or response format. Use the native V5 resource operation instead.".into()))
    }
}

#[async_trait]
impl ReplicationDiffApi for AdminClient {
    async fn replication_diff(
        &self,
        bucket: &str,
        prefix: Option<&str>,
    ) -> Result<ReplicationDiff> {
        self.v5_diff(bucket, prefix).await
    }
}

#[async_trait]
impl ReplicationInspectionApi for AdminClient {
    async fn replication_metrics(&self, bucket: &str) -> Result<ReplicationMetrics> {
        let query = [("bucket", bucket), ("view", "DETAIL")];
        let bytes = self
            .request_bounded_bytes_url(
                Method::GET,
                format!("{}/rustfs/admin/v5/replicationMetrics", self.endpoint),
                Some(&query),
                None,
                BoundedJsonResponse {
                    max_bytes: MAX_REPLICATION_INSPECTION_RESPONSE_BYTES,
                    name: "Replication metrics response",
                    error_mapper: Self::map_replication_inspection_error,
                },
            )
            .await?;
        let mut metrics: ReplicationMetrics = serde_json::from_slice(&bytes)?;
        for target in metrics.stats.values() {
            if target
                .fail_stats
                .as_ref()
                .is_some_and(|authoritative| authoritative != &target.failed)
            {
                return Err(Error::General(
                    "Replication metrics response contains inconsistent failed totals".into(),
                ));
            }
            if [
                target.latency.avg,
                target.latency.curr,
                target.latency.max,
                target.xfer_rate_lrg.avg,
                target.xfer_rate_lrg.curr,
                target.xfer_rate_lrg.peak,
                target.xfer_rate_sml.avg,
                target.xfer_rate_sml.curr,
                target.xfer_rate_sml.peak,
                target.current_bandwidth_bytes_per_sec,
            ]
            .into_iter()
            .any(|value| !value.is_finite() || value < 0.0)
            {
                return Err(Error::General(
                    "Replication metrics response contains invalid negative observations".into(),
                ));
            }
        }
        self.sanitize_replication_metrics(&mut metrics);
        Ok(metrics)
    }

    async fn replication_mrf(&self, bucket: &str) -> Result<ReplicationMrf> {
        let query = [("bucket", bucket), ("view", "DETAIL")];
        let bytes = self
            .request_bounded_bytes_url(
                Method::GET,
                format!("{}/rustfs/admin/v5/replicationFailures", self.endpoint),
                Some(&query),
                None,
                BoundedJsonResponse {
                    max_bytes: MAX_REPLICATION_INSPECTION_RESPONSE_BYTES,
                    name: "Replication MRF response",
                    error_mapper: Self::map_replication_inspection_error,
                },
            )
            .await?;
        let mut mrf: ReplicationMrf = serde_json::from_slice(&bytes)?;
        if mrf.bucket != bucket {
            return Err(Error::General(
                "Replication MRF response bucket does not match the request".into(),
            ));
        }
        let target_count = mrf.targets.iter().try_fold(0_u64, |total, target| {
            total.checked_add(target.failed_count)
        });
        let target_size = mrf
            .targets
            .iter()
            .try_fold(0_u64, |total, target| total.checked_add(target.failed_size));
        if target_count != Some(mrf.total_failed_count)
            || target_size != Some(mrf.total_failed_size)
        {
            return Err(Error::General(
                "Replication MRF response contains inconsistent target totals".into(),
            ));
        }
        self.sanitize_replication_mrf(&mut mrf);
        Ok(mrf)
    }
}

#[cfg(test)]
mod tests {
    mod account_v5_tests;
    mod archive_v5_tests;
    mod capability_v5_tests;
    mod config_v5_tests;
    mod groups_v5_tests;
    mod iam_v5_tests;
    mod kms_tests;
    mod kms_v5_tests;
    mod recovery_tests;
    mod site_v5_tests;
    mod tier_v5_tests;
    use super::*;
    use rc_core::admin::{ClientDevnullRequest, DiagnosticApi};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;
    use tempfile::tempdir;

    #[derive(Debug)]
    struct CapturedAdminRequest {
        method: String,
        target: String,
        headers: String,
        body: Vec<u8>,
    }

    fn read_admin_request(stream: &mut TcpStream) -> CapturedAdminRequest {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 1024];
        let header_end = loop {
            let read = stream.read(&mut chunk).expect("read HTTP request");
            assert!(read > 0, "client closed connection before headers");
            buffer.extend_from_slice(&chunk[..read]);

            if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };

        let headers = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("valid content length"))
            })
            .unwrap_or(0);

        while buffer.len() - header_end < content_length {
            let read = stream.read(&mut chunk).expect("read HTTP request body");
            assert!(read > 0, "client closed connection before body");
            buffer.extend_from_slice(&chunk[..read]);
        }

        let request_line = headers.lines().next().expect("request line");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().expect("request method").to_string();
        let target = parts.next().expect("request target").to_string();
        let body = buffer[header_end..header_end + content_length].to_vec();

        CapturedAdminRequest {
            method,
            target,
            headers,
            body,
        }
    }

    fn read_admin_request_head(stream: &mut TcpStream) -> (String, usize, usize) {
        let mut buffer = Vec::new();
        let mut chunk = [0_u8; 1024];
        let header_end = loop {
            let read = stream.read(&mut chunk).expect("read HTTP request headers");
            assert!(read > 0, "client closed connection before headers");
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("valid content length"))
            })
            .unwrap_or(0);
        (headers, content_length, buffer.len() - header_end)
    }

    fn start_admin_test_server(
        response_status: &str,
        response_body: &'static str,
    ) -> (
        String,
        mpsc::Receiver<CapturedAdminRequest>,
        thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (sender, receiver) = mpsc::channel();
        let response_status = response_status.to_string();

        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let request = read_admin_request(&mut stream);
            sender.send(request).expect("send captured request");

            let response = format!(
                "HTTP/1.1 {response_status}\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            stream
                .write_all(response.as_bytes())
                .expect("write HTTP response");
        });

        (endpoint, receiver, handle)
    }

    fn start_admin_sequence_server(
        responses: Vec<(&'static str, &str)>,
    ) -> (
        String,
        mpsc::Receiver<CapturedAdminRequest>,
        thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (sender, receiver) = mpsc::channel();

        let responses = responses
            .into_iter()
            .map(|(s, b)| (s, b.to_owned()))
            .collect::<Vec<_>>();
        let handle = thread::spawn(move || {
            for (response_status, response_body) in responses {
                let (mut stream, _) = listener.accept().expect("accept request");
                let request = read_admin_request(&mut stream);
                sender.send(request).expect("send captured request");
                let response = format!(
                    "HTTP/1.1 {response_status}\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{response_body}",
                    response_body.len()
                );
                stream
                    .write_all(response.as_bytes())
                    .expect("write HTTP response");
            }
        });

        (endpoint, receiver, handle)
    }

    fn start_admin_raw_response_server(response: Vec<u8>) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let _request = read_admin_request(&mut stream);
            let _ = stream.write_all(&response);
        });

        (endpoint, handle)
    }

    fn start_admin_owned_test_server(
        response_status: &str,
        content_type: &str,
        response_body: String,
    ) -> (
        String,
        mpsc::Receiver<CapturedAdminRequest>,
        thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (sender, receiver) = mpsc::channel();
        let response_status = response_status.to_string();
        let content_type = content_type.to_string();

        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let request = read_admin_request(&mut stream);
            sender.send(request).expect("send captured request");

            let response = format!(
                "HTTP/1.1 {response_status}\r\ncontent-length: {}\r\ncontent-type: {content_type}\r\nconnection: close\r\n\r\n{response_body}",
                response_body.len()
            );
            stream
                .write_all(response.as_bytes())
                .expect("write HTTP response");
        });

        (endpoint, receiver, handle)
    }

    fn start_admin_disconnect_server() -> (
        String,
        mpsc::Receiver<CapturedAdminRequest>,
        thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (sender, receiver) = mpsc::channel();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            sender
                .send(read_admin_request(&mut stream))
                .expect("send captured request");
        });

        (endpoint, receiver, handle)
    }

    fn start_admin_declared_length_server(
        response_status: &'static str,
        content_length: usize,
    ) -> (
        String,
        mpsc::Receiver<CapturedAdminRequest>,
        thread::JoinHandle<()>,
    ) {
        start_admin_declared_length_after(response_status, content_length, None)
    }

    fn start_admin_declared_length_after(
        response_status: &'static str,
        content_length: usize,
        discovery: Option<&'static str>,
    ) -> (
        String,
        mpsc::Receiver<CapturedAdminRequest>,
        thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (sender, receiver) = mpsc::channel();
        let handle = thread::spawn(move || {
            if let Some(doc) = discovery {
                let (mut stream, _) = listener.accept().expect("accept discovery");
                let discovery_request = read_admin_request(&mut stream);
                assert_eq!(discovery_request.target, "/rustfs/admin/v5/apiCapabilities");
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{doc}",
                    doc.len()
                )
                .unwrap();
            }
            let (mut stream, _) = listener.accept().expect("accept request");
            sender
                .send(read_admin_request(&mut stream))
                .expect("send captured request");
            let response = format!(
                "HTTP/1.1 {response_status}\r\ncontent-length: {content_length}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n"
            );
            stream
                .write_all(response.as_bytes())
                .expect("write HTTP headers");
        });

        (endpoint, receiver, handle)
    }

    fn start_admin_chunked_overflow_server(
        max_bytes: usize,
    ) -> (
        String,
        mpsc::Receiver<CapturedAdminRequest>,
        mpsc::Receiver<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (sender, receiver) = mpsc::channel();
        let (completion_sender, completion_receiver) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            sender
                .send(read_admin_request(&mut stream))
                .expect("send captured request");
            stream
                .set_write_timeout(Some(Duration::from_secs(2)))
                .expect("set response write timeout");

            let header = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n";
            let chunk = vec![b'x'; 64 * 1024];
            let mut remaining = max_bytes;
            let mut write_failed = stream.write_all(header).is_err();
            while remaining > 0 && !write_failed {
                let chunk_len = remaining.min(chunk.len());
                let chunk_header = format!("{chunk_len:x}\r\n");
                write_failed = stream.write_all(chunk_header.as_bytes()).is_err()
                    || stream.write_all(&chunk[..chunk_len]).is_err()
                    || stream.write_all(b"\r\n").is_err();
                remaining -= chunk_len;
            }
            if !write_failed {
                // One additional byte is sufficient to exercise the streaming limit. Sending
                // megabytes beyond the limit can block when the client intentionally stops
                // reading, especially with Windows socket buffering behavior.
                let _ = stream.write_all(b"1\r\nx\r\n");
            }
            let _ = completion_sender.send(());
        });

        (endpoint, receiver, completion_receiver)
    }

    fn start_admin_content_length_test_server(
        response_status: &str,
        content_length: usize,
    ) -> (
        String,
        mpsc::Receiver<CapturedAdminRequest>,
        thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (sender, receiver) = mpsc::channel();
        let response_status = response_status.to_string();

        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let request = read_admin_request(&mut stream);
            sender.send(request).expect("send captured request");
            let response = format!(
                "HTTP/1.1 {response_status}\r\ncontent-length: {content_length}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n"
            );
            stream
                .write_all(response.as_bytes())
                .expect("write HTTP response");
        });

        (endpoint, receiver, handle)
    }

    fn start_client_devnull_raw_response_server(
        raw_response: Vec<u8>,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept active request");
            let _request = read_admin_request(&mut stream);
            let _write_result = stream.write_all(&raw_response);
        });
        (endpoint, handle)
    }

    fn shared_endpoint_admin_client(alias: &Alias) -> Result<AdminClient> {
        AdminClient::with_management_endpoint(alias, Some(&alias.endpoint))
    }

    fn admin_client_for_endpoint(endpoint: &str) -> AdminClient {
        let alias = Alias::new("test", endpoint, "access", "secret");
        shared_endpoint_admin_client(&alias).expect("admin client should build")
    }

    fn anonymous_admin_client_for_endpoint(endpoint: &str) -> AdminClient {
        let mut alias = Alias::new("test", endpoint, "", "");
        alias.anonymous = true;
        shared_endpoint_admin_client(&alias).expect("anonymous admin client should build")
    }

    #[tokio::test]
    async fn create_v5_group_signs_only_the_management_post() {
        for (members, expected_body) in [
            (vec![], serde_json::json!({})),
            (
                vec!["users/alice".to_string(), "users/bob".to_string()],
                serde_json::json!({"members": ["users/alice", "users/bob"]}),
            ),
        ] {
            let (endpoint, requests, server) = start_admin_test_server(
                "200 OK",
                r#"{"name":"groups/ops+1&qa","status":"ENABLED"}"#,
            );
            let alias = Alias::new("test", "http://127.0.0.1:1", "access", "secret");
            let client =
                AdminClient::with_management_endpoint(&alias, Some(&format!("{endpoint}/admin")))
                    .unwrap();
            let group = client.create_v5_group("ops+1&qa", &members).await.unwrap();
            assert_eq!(group.name, "groups/ops+1&qa");
            assert_eq!(group.status, "ENABLED");
            let request = requests.recv().unwrap();
            assert_eq!(request.method, "POST");
            assert_eq!(
                request.target,
                "/admin/rustfs/admin/v5/groups?groupId=ops%2B1%26qa"
            );
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&request.body).unwrap(),
                expected_body
            );
            let headers = request.headers.to_ascii_lowercase();
            assert!(headers.contains("authorization: aws4-hmac-sha256"));
            assert!(headers.contains("content-type: application/json"));
            assert!(headers.contains(&format!(
                "x-amz-content-sha256: {}",
                AdminClient::sha256_hash(&request.body)
            )));
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn create_v5_group_conflict_does_not_merge_members() {
        let (endpoint, requests, server) =
            start_admin_test_server("409 Conflict", r#"{"code":"ALREADY_EXISTS"}"#);
        let client = admin_client_for_endpoint(&endpoint);
        let result = client.create_v5_group("ops", &["users/alice".into()]).await;
        assert!(matches!(result, Err(Error::Conflict(_))));
        let request = requests.recv().unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/rustfs/admin/v5/groups?groupId=ops");
        server.join().unwrap();
    }

    #[tokio::test]
    async fn create_v5_group_checks_resource_names_and_byte_limits_before_sending() {
        let group = "é".repeat(125);
        let member = format!("users/{}", "界".repeat(85));
        let (endpoint, requests, server) = start_admin_owned_test_server(
            "200 OK",
            "application/json",
            serde_json::json!({"name": format!("groups/{group}"), "status": "ENABLED"}).to_string(),
        );
        let client = admin_client_for_endpoint(&endpoint);
        for (id, members) in [
            ("groups/ops".into(), vec![]),
            ("bad name".into(), vec![]),
            (format!("{group}a"), vec![]),
            ("ops".into(), vec!["alice".into()]),
            ("ops".into(), vec!["users/..".into()]),
            ("ops".into(), vec!["users/alice/bob".into()]),
            ("ops".into(), vec![format!("{member}a")]),
            ("ops".into(), vec![member.clone(); 4096]),
        ] {
            assert!(matches!(
                client.create_v5_group(&id, &members).await,
                Err(Error::InvalidPath(_))
            ));
        }
        client.create_v5_group(&group, &[member]).await.unwrap();
        assert_eq!(
            requests.recv().unwrap().target,
            format!(
                "/rustfs/admin/v5/groups?groupId={}",
                urlencoding::encode(&group)
            )
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn create_v5_group_never_falls_back_or_accepts_an_uncertain_result() {
        for (status, body) in [
            ("405 Method Not Allowed", "rejected"),
            ("503 Service Unavailable", "internal"),
            ("200 OK", r#"{"name":"groups/other","status":"ENABLED"}"#),
            ("200 OK", r#"{"name":"groups/ops","status":"DISABLED"}"#),
            ("200 OK", "{}"),
        ] {
            let (endpoint, requests, server) = start_admin_test_server(status, body);
            let client = admin_client_for_endpoint(&endpoint);
            let error = client.create_v5_group("ops", &[]).await.unwrap_err();
            if status.starts_with("405") {
                assert!(matches!(error, Error::UnsupportedFeature(_)));
            } else {
                assert!(
                    matches!(error, Error::General(message) if message.contains("outcome is unknown"))
                );
            }
            assert_eq!(requests.recv().unwrap().method, "POST");
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn create_v5_group_does_not_replay_after_a_lost_response() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client =
            admin_client_for_endpoint(&format!("http://{}", listener.local_addr().unwrap()));
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_admin_request(&mut stream);
            assert_eq!(request.target, "/rustfs/admin/v5/groups?groupId=ops");
            listener
        });
        let result =
            tokio::time::timeout(Duration::from_secs(3), client.create_v5_group("ops", &[])).await;
        assert!(
            matches!(result, Ok(Err(Error::General(message))) if message.contains("outcome is unknown"))
        );
        let listener = server.join().unwrap();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[tokio::test]
    async fn invalid_group_resource_is_rejected_without_a_request() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        listener.set_nonblocking(true).expect("set nonblocking");
        let client =
            admin_client_for_endpoint(&format!("http://{}", listener.local_addr().unwrap()));
        let members = ["alice".to_string()];

        for initial_members in [None, Some(members.as_slice())] {
            let result = tokio::time::timeout(
                Duration::from_secs(1),
                client.create_group("invalid/name", initial_members),
            )
            .await;
            assert!(matches!(result, Ok(Err(Error::InvalidPath(_)))));
        }
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[tokio::test]
    async fn bucket_quota_operations_accept_unknown_usage() {
        let quota = r#"{"name":"buckets/quota-test/quota","limitBytes":"1024","mode":"HARD","reloadState":"COMPLETE","etag":"\"version\""}"#;
        let empty = r#"{"name":"buckets/quota-test/quota","mode":"UNLIMITED","reloadState":"COMPLETE","etag":"\"version\""}"#;
        let (ep, rx, h) = start_admin_sequence_server(vec![
            ("200 OK", empty),
            ("200 OK", quota),
            ("200 OK", quota),
            ("200 OK", quota),
            ("200 OK", empty),
        ]);
        let c = admin_client_for_endpoint(&ep);
        for (q, expected) in [
            (c.set_bucket_quota("quota-test", 1024).await, Some(1024)),
            (c.get_bucket_quota("quota-test").await, Some(1024)),
            (c.clear_bucket_quota("quota-test").await, None),
        ] {
            let q = q.unwrap();
            assert_eq!(q.bucket, "quota-test");
            assert_eq!(q.quota, expected);
            assert_eq!(
                q.quota_type,
                if expected.is_some() {
                    "HARD"
                } else {
                    "UNLIMITED"
                }
            );
            assert!(q.size.is_none());
        }
        h.join().unwrap();
        let r = rx.into_iter().collect::<Vec<_>>();
        assert_eq!(r.len(), 5);
        for (i, method) in ["GET", "PATCH", "GET", "GET", "POST"].iter().enumerate() {
            assert_eq!(r[i].method, *method);
            assert!(
                r[i].target
                    .starts_with("/rustfs/admin/v5/buckets/quota-test/quota")
            );
        }
        assert!(r[1].target.ends_with("?updateMask=limitBytes"));
        assert!(r[4].target.ends_with(":clear"));
        for i in [1, 4] {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&r[i].body).unwrap()["etag"],
                "\"version\""
            );
        }
    }

    fn assert_minio_admin_signature(
        headers: &HeaderMap,
        method: &str,
        canonical_path: &str,
        canonical_query: &str,
        body: &[u8],
        authority: &str,
    ) {
        // Build the canonical request independently of the request signer and
        // its URL transformations; only the HMAC primitive is shared.
        let timestamp = headers["x-amz-date"].to_str().expect("signing timestamp");
        let date = &timestamp[..8];
        let midnight: jiff::Timestamp =
            format!("{}-{}-{}T00:00:00Z", &date[..4], &date[4..6], &date[6..8])
                .parse()
                .expect("valid signing date");
        let payload_hash = hex::encode(Sha256::digest(body));
        assert_eq!(headers["host"], authority);
        assert_eq!(headers["x-amz-content-sha256"], payload_hash);
        let (content_type, content_type_name) = if body.is_empty() {
            ("", "")
        } else {
            assert_eq!(headers["content-type"], "application/json");
            ("content-type:application/json\n", "content-type;")
        };
        let signed_names = format!("{content_type_name}host;x-amz-content-sha256;x-amz-date");
        let canonical_request = format!(
            "{method}\n{canonical_path}\n{canonical_query}\n{content_type}host:{authority}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{timestamp}\n\n{signed_names}\n{payload_hash}"
        );
        let scope = format!("{date}/us-east-1/s3/aws4_request");
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{}",
            hex::encode(Sha256::digest(canonical_request.as_bytes()))
        );
        let midnight = SystemTime::try_from(midnight).expect("convert fixed timestamp");
        let key = v4::generate_signing_key("secret", midnight, "us-east-1", "s3");
        let signature = v4::calculate_signature(key, to_sign.as_bytes());
        assert_eq!(
            headers["authorization"],
            format!(
                "AWS4-HMAC-SHA256 Credential=access/{scope}, SignedHeaders={signed_names}, Signature={signature}"
            ),
            "canonical target: {canonical_path}?{canonical_query}"
        );
    }

    const V5_CAPS: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":[]}"#;
    const V5_STRICT: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":[],"features":["STRICT_PATH_SEGMENTS"]}"#;

    fn captured_headers(request: &CapturedAdminRequest) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for line in request
            .headers
            .lines()
            .skip(1)
            .take_while(|line| !line.is_empty())
        {
            let (name, value) = line.split_once(':').unwrap();
            headers.insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value.trim()).unwrap(),
            );
        }
        headers
    }

    #[tokio::test]
    async fn test_admin_signing_negotiates_escaped_v5_segments_for_each_write() {
        let (endpoint, requests, server) = start_admin_sequence_server(vec![
            ("200 OK", V5_STRICT),
            ("200 OK", "{}"),
            ("200 OK", V5_CAPS),
            ("200 OK", "{}"),
        ]);
        let alias = Alias::new("test", "http://127.0.0.1:1", "access", "secret");
        let client = AdminClient::with_management_endpoint(
            &alias,
            Some(&format!("{endpoint}/gateway%20prefix")),
        )
        .unwrap();
        let authority = endpoint.strip_prefix("http://").unwrap();
        let wire = "kmsKeys/dir%2fkey%252F%20%2B%E7%94%B2:enable";
        let query = "marker=one%2Ftwo%252F";
        for canonical in [
            "/rustfs/admin/v5/kmsKeys/dir%2Fkey%252F%20%2B%E7%94%B2%3Aenable",
            "/rustfs/admin/v5/kmsKeys/dir/key%252F%20%2B%E7%94%B2%3Aenable",
        ] {
            let payload = serde_json::json!({"etag":"one"});
            let result = client
                .v5(
                    Method::POST,
                    wire,
                    &[("marker", "one/two%2F")],
                    Some(payload.clone()),
                )
                .await;
            let probe = requests.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(probe.method, "GET");
            assert_eq!(
                probe.target,
                "/gateway%20prefix/rustfs/admin/v5/apiCapabilities"
            );
            assert!(probe.body.is_empty());
            assert_minio_admin_signature(
                &captured_headers(&probe),
                "GET",
                "/rustfs/admin/v5/apiCapabilities",
                "",
                b"",
                authority,
            );
            result.unwrap();
            let write = requests.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(write.method, "POST");
            assert_eq!(
                write.target,
                format!("/gateway%20prefix/rustfs/admin/v5/{wire}?{query}")
            );
            assert_eq!(write.body, serde_json::to_vec(&payload).unwrap());
            assert_minio_admin_signature(
                &captured_headers(&write),
                "POST",
                canonical,
                query,
                &write.body,
                authority,
            );
        }
        server.join().unwrap();
        assert_eq!(requests.into_iter().count(), 0);
    }

    #[tokio::test]
    async fn test_admin_signing_rejects_failed_discovery_before_a_write() {
        for (status, body) in [
            ("403 Forbidden", "MUST_NOT_APPEAR"),
            ("503 Service Unavailable", "MUST_NOT_APPEAR"),
            (
                "200 OK",
                r#"{"name":"apiCapabilities","apiVersion":"v4","methods":[]}"#,
            ),
            (
                "200 OK",
                r#"{"name":"apiCapabilities","apiVersion":"v5","methods":[],"features":null}"#,
            ),
            (
                "200 OK",
                r#"{"name":"apiCapabilities","apiVersion":"v5","methods":[],"features":"MUST_NOT_APPEAR"}"#,
            ),
            (
                "200 OK",
                r#"{"name":"other","apiVersion":"v5","methods":[]}"#,
            ),
        ] {
            let (endpoint, requests, server) = start_admin_test_server(status, body);
            let error = admin_client_for_endpoint(&endpoint)
                .v5_post("kmsKeys/key%2Fa:disable", serde_json::json!({}))
                .await
                .unwrap_err();
            assert!(!error.to_string().contains("MUST_NOT_APPEAR"));
            server.join().unwrap();
            let actual = requests.into_iter().collect::<Vec<_>>();
            assert_eq!(actual.len(), 1);
            assert_eq!(actual[0].method, "GET");
            assert_eq!(actual[0].target, "/rustfs/admin/v5/apiCapabilities");
        }
    }

    #[tokio::test]
    async fn test_admin_signing_uses_one_identity_and_never_retries_a_denied_write() {
        let (endpoint, requests, server) = start_admin_sequence_server(vec![
            ("200 OK", V5_STRICT),
            ("401 Unauthorized", "MUST_NOT_APPEAR"),
        ]);
        let mut client = admin_client_for_endpoint(&endpoint);
        client.session_token = Some("session-test".into());
        let result = client
            .v5_post("kmsKeys/key%2Fa:rotate", serde_json::json!({}))
            .await;
        assert!(matches!(result, Err(Error::Auth(_))));
        server.join().unwrap();
        let sent = requests.into_iter().collect::<Vec<_>>();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].target, "/rustfs/admin/v5/apiCapabilities");
        assert_eq!(sent[1].target, "/rustfs/admin/v5/kmsKeys/key%2Fa:rotate");
        for request in sent {
            let headers = captured_headers(&request);
            assert_eq!(headers["x-amz-security-token"], "session-test");
            assert!(
                headers["authorization"]
                    .to_str()
                    .unwrap()
                    .contains("Credential=access/")
            );
        }
    }

    #[tokio::test]
    async fn test_admin_signing_refuses_anonymous_path_discovery() {
        let client = anonymous_admin_client_for_endpoint("http://127.0.0.1:1");
        let result = client
            .v5_post("kmsKeys/key%2Fa:disable", serde_json::json!({}))
            .await;
        assert!(matches!(result, Err(Error::Auth(_))));
    }

    #[tokio::test]
    async fn test_admin_signing_refuses_discovery_for_a_different_endpoint() {
        let client = admin_client_for_endpoint("http://127.0.0.1:1");
        let result = client
            .sign_request(
                &Method::POST,
                "http://127.0.0.1:11/rustfs/admin/v5/kmsKeys/key%2Fa:disable",
                &client.request_headers(&[]).unwrap(),
                &[],
            )
            .await;
        assert!(matches!(result, Err(Error::Auth(_))));
    }

    #[tokio::test]
    async fn test_admin_signing_ignores_proxy_literal_percent_and_query_slashes() {
        let (endpoint, requests, server) = start_admin_test_server("200 OK", "{}");
        let result = admin_client_for_endpoint(&format!("{endpoint}/proxy%2Fprefix"))
            .v5(
                Method::GET,
                "kmsKeys/literal%252F",
                &[("marker", "a/b")],
                None,
            )
            .await;
        assert!(result.is_ok());
        server.join().unwrap();
        let sent = requests.into_iter().collect::<Vec<_>>();
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].target,
            "/proxy%2Fprefix/rustfs/admin/v5/kmsKeys/literal%252F?marker=a%2Fb"
        );
    }

    #[tokio::test]
    async fn test_admin_signing_preserves_minio_path_identity() {
        let endpoint = "http://127.0.0.1:9300";
        let client = admin_client_for_endpoint(endpoint);
        let query = "forceStop=true&clientToken=task%2Btoken%252F%20x";
        let canonical_query = "clientToken=task%2Btoken%252F%20x&forceStop=true";
        let body = br#"{"dryRun":true}"#;
        for (wire, canonical) in [
            ("/rustfs/admin/v5/healJobs/", "/rustfs/admin/v5/healJobs/"),
            ("/rustfs/admin/v5/cluster", "/rustfs/admin/v5/cluster"),
            (
                "/rustfs/admin/v5/apiCapabilities",
                "/rustfs/admin/v5/apiCapabilities",
            ),
            ("/heal/bucket/dir/key", "/heal/bucket/dir/key"),
            ("/heal/bucket/dir%2Fkey", "/heal/bucket/dir/key"),
            ("/heal/bucket/dir%2fsub/key", "/heal/bucket/dir/sub/key"),
            (
                "/heal/bucket/literal%252Fkey",
                "/heal/bucket/literal%252Fkey",
            ),
            ("/heal/bucket/%2Fkey", "/heal/bucket//key"),
            ("/heal/bucket/dir%2F", "/heal/bucket/dir/"),
            ("/heal/bucket/dir%2F%2e%2e%2Fkey", "/heal/bucket/dir/../key"),
            ("/heal/bucket/dir%2F%2Fkey", "/heal/bucket/dir//key"),
            (
                "/heal/bucket/space%20%2Bkey%2F%E4%B8%AD%E6%96%87",
                "/heal/bucket/space%20%2Bkey/%E4%B8%AD%E6%96%87",
            ),
            ("/heal/bucket/literal+plus", "/heal/bucket/literal%2Bplus"),
            ("/heal/bucket/%41%7e%3F%23%25", "/heal/bucket/A~%3F%23%25"),
            ("/heal/bucket/invalid%ff", "/heal/bucket/invalid%FF"),
        ] {
            let url = format!("{endpoint}{wire}?{query}");
            let original = url.clone();
            let headers = client.request_headers(body).expect("request headers");
            let signed = client
                .sign_request(&Method::POST, &url, &headers, body)
                .await
                .expect("sign Admin request");
            assert_eq!(url, original, "signing must not rewrite the wire URL");
            assert_minio_admin_signature(
                &signed,
                "POST",
                canonical,
                canonical_query,
                body,
                "127.0.0.1:9300",
            );
        }
    }

    #[test]
    fn test_admin_signing_preserves_precomputed_payload_and_ipv6_authority() {
        let client = admin_client_for_endpoint("http://[::1]:9300");
        let body = b"";
        let headers = client.request_headers(body).expect("request headers");
        let signed = client
            .sign_admin_request(
                &Method::GET,
                checked_admin_uri("http://[::1]:9300/rustfs/admin/v5/healJobs/bucket/dir%2Fkey")
                    .unwrap(),
                &headers,
                SignableBody::Precomputed(hex::encode(Sha256::digest(body))),
                false,
            )
            .expect("sign precomputed body");
        assert_minio_admin_signature(
            &signed,
            "GET",
            "/rustfs/admin/v5/healJobs/bucket/dir/key",
            "",
            body,
            "[::1]:9300",
        );
    }

    #[tokio::test]
    async fn test_admin_signing_rejects_transport_path_retargeting() {
        let client = admin_client_for_endpoint("http://127.0.0.1:9300");
        let headers = client.request_headers(b"").expect("request headers");
        for suffix in [".", "..", "%2e", "%2e%2e", "dir/../key", "dir%2Fone/../key"] {
            let error = client
                .sign_request(
                    &Method::POST,
                    &format!("http://127.0.0.1:9300/rustfs/admin/v5/healJobs/bucket/{suffix}"),
                    &headers,
                    b"",
                )
                .await
                .expect_err("transport normalization must not select a different target");
            assert!(matches!(error, Error::InvalidPath(_)));
        }
    }

    #[tokio::test]
    async fn test_heal_signed_start_status_stop_keep_exact_wire_target() {
        for object in ["dir/key", "dir%2Fkey", "中文/space +percent%/key"] {
            let job=serde_json::json!({"name":"healJobs/signed-task","bucket":"bucket","prefix":object,"progress":{"state":"RUNNING"},"etag":"\"one\""}).to_string();
            let job = job.as_str();
            let (endpoint, rx, h) = start_admin_sequence_server(vec![
                ("200 OK", job),
                ("200 OK", job),
                ("200 OK", job),
                ("200 OK", r#"{"accepted":true}"#),
            ]);
            let c = admin_client_for_endpoint(&endpoint);
            let v = c
                .v5_heal_start(&HealStartRequest {
                    bucket: Some("bucket".into()),
                    prefix: Some(object.into()),
                    dry_run: true,
                    ..Default::default()
                })
                .await
                .unwrap();
            assert_eq!(v["client_token"], "signed-task");
            for cancel in [false, true] {
                c.v5_heal(Some("signed-task"), Some("bucket"), Some(object), cancel)
                    .await
                    .unwrap();
            }
            h.join().unwrap();
            let requests = rx.into_iter().collect::<Vec<_>>();
            assert_eq!(requests.len(), 4);
            for (captured, (method, suffix)) in requests.iter().zip([
                ("POST", ""),
                ("GET", "/signed-task"),
                ("GET", "/signed-task"),
                ("POST", "/signed-task:cancel"),
            ]) {
                let path = format!("/rustfs/admin/v5/healJobs{suffix}");
                assert_eq!(captured.method, method);
                assert_eq!(captured.target, path);
                if suffix.is_empty() {
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&captured.body).unwrap()["prefix"],
                        object
                    );
                }
                let mut headers = HeaderMap::new();
                for line in captured
                    .headers
                    .lines()
                    .skip(1)
                    .filter(|line| !line.is_empty())
                {
                    let (name, value) = line.split_once(':').expect("HTTP header");
                    headers.insert(
                        HeaderName::from_bytes(name.as_bytes()).expect("header name"),
                        HeaderValue::from_str(value.trim()).expect("header value"),
                    );
                }
                assert_minio_admin_signature(
                    &headers,
                    method,
                    &path.replace(':', "%3A"),
                    "",
                    &captured.body,
                    endpoint.strip_prefix("http://").unwrap(),
                );
            }
        }
    }

    #[test]
    fn test_admin_url_construction() {
        let alias = Alias::new("test", "http://localhost:9000", "access", "secret");
        let client = shared_endpoint_admin_client(&alias).unwrap();

        assert_eq!(
            client.admin_url("/users"),
            "http://localhost:9000/rustfs/admin/v5/users"
        );
    }

    const EXTENSIONS_RESPONSE: &str = r#"{"extensions":[{"schema_version":"rustfs.extension-schema.v1","extension_id":"ops.diagnostics","display_name":"Operations Diagnostics","provider":"rustfs","version":"1","kind":"ops_diagnostics","runtime":{"api_version":"v1","boundary":"builtin"},"capabilities":[],"disabled_by_default":false}],"runtime_capabilities":{},"cluster_snapshot":{},"external_plugin_flow":{}}"#;

    const CLIENT_DEVNULL_RESPONSE: &str = r#"{"kind":"client-devnull","measured":true,"aggregate_write_throughput_bytes_per_sec":2048.0,"rx_bytes":65536,"duration_secs":0.5}"#;

    #[tokio::test]
    async fn client_devnull_streams_exact_signed_payloads_and_aggregates_measurements() {
        let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
            ("200 OK", CLIENT_DEVNULL_RESPONSE),
            ("200 OK", CLIENT_DEVNULL_RESPONSE),
        ]);
        let client = admin_client_for_endpoint(&endpoint);
        let request = ClientDevnullRequest::new(65_536, 2, Duration::from_secs(5))
            .expect("probe request should be valid");

        let result = client
            .client_devnull(request)
            .await
            .expect("client devnull should succeed");

        assert_eq!(result.requested_bytes, 131_072);
        assert_eq!(result.received_bytes, 131_072);
        assert_eq!(result.concurrency, 2);
        assert!(result.elapsed_seconds > 0.0);
        assert!(result.elapsed_seconds < 5.0);
        assert_eq!(
            result.aggregate_throughput_bytes_per_second,
            result.received_bytes as f64 / result.elapsed_seconds
        );

        let captured = (0..2)
            .map(|_| receiver.recv().expect("captured request"))
            .collect::<Vec<_>>();
        assert_eq!(
            captured
                .iter()
                .map(|request| request.target.as_str())
                .collect::<Vec<_>>(),
            vec![
                "/rustfs/admin/media/v5/speedTest",
                "/rustfs/admin/media/v5/speedTest",
            ]
        );
        for request in &captured {
            assert_eq!(request.method, "POST");
            assert_eq!(request.body.len(), 65_536);
            assert!(request.body.iter().all(|byte| *byte == 0));
            assert!(request.headers.contains("content-length: 65536"));
            assert!(request.headers.contains(&format!(
                "x-amz-content-sha256: {}",
                AdminClient::sha256_hash(&request.body)
            )));
        }
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn client_devnull_rejects_placeholder_and_mismatched_responses() {
        for response in [
            r#"{"kind":"client-devnull","measured":false,"aggregate_write_throughput_bytes_per_sec":2048.0,"rx_bytes":65536,"duration_secs":0.5}"#,
            r#"{"kind":"client-devnull","measured":true,"aggregate_write_throughput_bytes_per_sec":2048.0,"rx_bytes":1,"duration_secs":0.5}"#,
            r#"{"kind":"object","measured":true,"aggregate_write_throughput_bytes_per_sec":2048.0,"rx_bytes":65536,"duration_secs":0.5}"#,
            r#"{"kind":"client-devnull","measured":true,"aggregate_write_throughput_bytes_per_sec":0.0,"rx_bytes":65536,"duration_secs":0.5}"#,
            r#"{"kind":"client-devnull","measured":true,"aggregate_write_throughput_bytes_per_sec":2048.0,"rx_bytes":65536,"duration_secs":0.0}"#,
            r#"{"kind":"client-devnull","measured":true,"aggregate_write_throughput_bytes_per_sec":2048.0,"rx_bytes":65536}"#,
            r#"{"kind":"client-devnull","measured":true,"rx_bytes":65536,"duration_secs":0.5}"#,
        ] {
            let (endpoint, _receiver, handle) =
                start_admin_sequence_server(vec![("200 OK", response)]);
            let client = admin_client_for_endpoint(&endpoint);
            let request = ClientDevnullRequest::new(65_536, 1, Duration::from_secs(5))
                .expect("probe request should be valid");

            let error = client
                .client_devnull(request)
                .await
                .expect_err("placeholder responses must not succeed");

            assert!(matches!(error, Error::UnsupportedFeature(_)));
            handle.join().expect("server thread should finish");
        }
    }

    #[tokio::test]
    async fn client_devnull_fails_closed_on_unknown_media_route() {
        let (endpoint, receiver, handle) =
            start_admin_sequence_server(vec![("404 Not Found", "{}")]);
        let client = admin_client_for_endpoint(&endpoint);
        let request = ClientDevnullRequest::new(65536, 1, Duration::from_secs(5)).unwrap();
        assert!(matches!(
            client.client_devnull(request).await,
            Err(Error::NotFound(_))
        ));
        handle.join().unwrap();
        assert_eq!(
            receiver.into_iter().map(|r| r.target).collect::<Vec<_>>(),
            ["/rustfs/admin/media/v5/speedTest"]
        );
    }

    #[tokio::test]
    async fn client_devnull_preserves_permission_denial() {
        let (endpoint, _receiver, handle) =
            start_admin_sequence_server(vec![("403 Forbidden", r#"{"code":"AccessDenied"}"#)]);
        let client = admin_client_for_endpoint(&endpoint);
        let request = ClientDevnullRequest::new(65_536, 1, Duration::from_secs(5))
            .expect("probe request should be valid");

        let error = client
            .client_devnull(request)
            .await
            .expect_err("permission denial must not be reclassified");

        assert!(matches!(error, Error::Auth(_)));
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn client_devnull_timeout_stops_incremental_body_generation() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (sender, receiver) = mpsc::channel();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept active request");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("set read timeout");
            let (_headers, content_length, mut received) = read_admin_request_head(&mut stream);
            thread::sleep(Duration::from_millis(1_200));
            let mut chunk = [0_u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => received += read,
                }
            }
            sender
                .send((content_length, received))
                .expect("send upload byte counts");
        });
        let client = admin_client_for_endpoint(&endpoint);
        let request = ClientDevnullRequest::new(64 * 1024 * 1024, 1, Duration::from_secs(1))
            .expect("probe request should be valid");

        let error = client
            .client_devnull(request)
            .await
            .expect_err("stalled upload must time out");

        assert!(matches!(error, Error::Network(message) if message.contains("timed out")));
        let (content_length, received) = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("upload byte counts");
        assert_eq!(content_length, 64 * 1024 * 1024);
        assert!(
            received < content_length,
            "received {received} of {content_length}"
        );
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn client_devnull_does_not_retry_server_failures() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (sender, receiver) = mpsc::channel();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept active request");
            let request = read_admin_request(&mut stream);
            assert_eq!(request.target, "/rustfs/admin/media/v5/speedTest");
            stream
                .write_all(
                    b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 4\r\nconnection: close\r\n\r\nbusy",
                )
                .expect("write active response");

            listener
                .set_nonblocking(true)
                .expect("set listener nonblocking");
            let deadline = std::time::Instant::now() + Duration::from_millis(300);
            let mut active_requests = 1;
            while std::time::Instant::now() < deadline {
                match listener.accept() {
                    Ok((_stream, _)) => active_requests += 1,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept retry request: {error}"),
                }
            }
            sender
                .send(active_requests)
                .expect("send active request count");
        });
        let client = admin_client_for_endpoint(&endpoint);
        let request = ClientDevnullRequest::new(65_536, 1, Duration::from_secs(5))
            .expect("probe request should be valid");

        let error = client
            .client_devnull(request)
            .await
            .expect_err("server failure must be returned");

        assert!(matches!(error, Error::Network(_)));
        assert_eq!(
            receiver
                .recv_timeout(Duration::from_secs(2))
                .expect("active request count"),
            1
        );
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn client_devnull_rejects_declared_and_chunked_response_overflow() {
        let declared = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            64 * 1024 + 1
        )
        .into_bytes();
        let first_chunk = vec![b'a'; 32 * 1024];
        let second_chunk = vec![b'b'; 32 * 1024 + 1];
        let mut chunked =
            b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n".to_vec();
        chunked.extend_from_slice(format!("{:x}\r\n", first_chunk.len()).as_bytes());
        chunked.extend_from_slice(&first_chunk);
        chunked.extend_from_slice(b"\r\n");
        chunked.extend_from_slice(format!("{:x}\r\n", second_chunk.len()).as_bytes());
        chunked.extend_from_slice(&second_chunk);
        chunked.extend_from_slice(b"\r\n0\r\n\r\n");

        for raw_response in [declared, chunked] {
            let (endpoint, handle) = start_client_devnull_raw_response_server(raw_response);
            let client = admin_client_for_endpoint(&endpoint);
            let request = ClientDevnullRequest::new(65_536, 1, Duration::from_secs(5))
                .expect("probe request should be valid");

            let error = client
                .client_devnull(request)
                .await
                .expect_err("oversized responses must be rejected");

            assert!(
                matches!(error, Error::UnsupportedFeature(message) if message.contains("exceeded"))
            );
            handle.join().expect("server thread should finish");
        }
    }

    #[tokio::test]
    async fn aborting_client_devnull_closes_an_incomplete_upload() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        let (accepted_sender, accepted_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel();
        let (result_sender, result_receiver) = mpsc::channel();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept active request");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("set read timeout");
            let (_headers, content_length, mut received) = read_admin_request_head(&mut stream);
            accepted_sender.send(()).expect("signal active request");
            release_receiver.recv().expect("wait for cancellation");
            let mut chunk = [0_u8; 8192];
            loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => received += read,
                }
            }
            result_sender
                .send((content_length, received))
                .expect("send cancellation result");
        });
        let client = admin_client_for_endpoint(&endpoint);
        let request = ClientDevnullRequest::new(64 * 1024 * 1024, 1, Duration::from_secs(60))
            .expect("probe request should be valid");
        let task = tokio::spawn(async move { client.client_devnull(request).await });
        tokio::task::spawn_blocking(move || {
            accepted_receiver
                .recv_timeout(Duration::from_secs(15))
                .expect("active request accepted")
        })
        .await
        .expect("accept wait task");

        task.abort();
        let join_error = task.await.expect_err("aborted task must not complete");
        assert!(join_error.is_cancelled());
        release_sender.send(()).expect("release test server");

        let (content_length, received) = result_receiver
            .recv_timeout(Duration::from_secs(15))
            .expect("cancellation result");
        assert_eq!(content_length, 64 * 1024 * 1024);
        assert!(
            received < content_length,
            "received {received} of {content_length}"
        );
        handle.join().expect("server thread should finish");
    }

    #[test]
    fn client_devnull_chunks_and_hash_are_bounded_and_exact() {
        let mut remaining = 2 * CLIENT_DEVNULL_CHUNK_BYTES as u64 + 17;
        let mut generated = 0_u64;
        while let Some((chunk, next_remaining)) = next_client_devnull_chunk(remaining) {
            assert!(chunk.len() <= CLIENT_DEVNULL_CHUNK_BYTES);
            assert!(chunk.iter().all(|byte| *byte == 0));
            generated += chunk.len() as u64;
            remaining = next_remaining;
        }

        assert_eq!(generated, 2 * CLIENT_DEVNULL_CHUNK_BYTES as u64 + 17);
        assert_eq!(
            client_devnull_payload_hash(3),
            AdminClient::sha256_hash(&[0, 0, 0])
        );
    }

    #[test]
    fn not_implemented_admin_error_maps_to_unsupported_feature() {
        let client = admin_client_for_endpoint("http://localhost:9000");
        let error = client.map_error(
            StatusCode::NOT_IMPLEMENTED,
            r#"{"code":"NotImplemented","message":"route is not implemented"}"#,
        );

        assert!(matches!(error, Error::UnsupportedFeature(_)));
    }

    #[test]
    fn structured_not_implemented_code_maps_to_unsupported_feature() {
        let client = admin_client_for_endpoint("http://localhost:9000");
        let error = client.map_error(
            StatusCode::BAD_REQUEST,
            "<Error><Code>NotImplemented</Code><Message>stub route</Message></Error>",
        );

        assert!(matches!(error, Error::UnsupportedFeature(message) if message == "stub route"));
    }

    #[test]
    fn permission_status_takes_precedence_over_not_implemented_code() {
        let client = admin_client_for_endpoint("http://localhost:9000");
        let error = client.map_error(
            StatusCode::FORBIDDEN,
            r#"{"code":"NotImplemented","message":"Access denied"}"#,
        );

        assert!(matches!(error, Error::Auth(_)));
    }

    #[test]
    fn not_found_status_takes_precedence_over_not_implemented_code() {
        let client = admin_client_for_endpoint("http://localhost:9000");
        let error = client.map_error(
            StatusCode::NOT_FOUND,
            r#"{"code":"NotImplemented","message":"route is not implemented"}"#,
        );

        assert!(matches!(error, Error::NotFound(_)));
    }

    #[test]
    fn unstructured_not_implemented_text_does_not_change_error_class() {
        let client = admin_client_for_endpoint("http://localhost:9000");
        let error = client.map_error(
            StatusCode::BAD_REQUEST,
            "A proxy says NotImplemented but provides no structured error code",
        );

        assert!(matches!(error, Error::General(_)));
    }

    #[test]
    fn rustfs_missing_credentials_invalid_request_maps_to_auth() {
        let client = admin_client_for_endpoint("http://localhost:9000");
        for body in [
            "<Error><Code>InvalidRequest</Code><Message>get cred failed</Message></Error>",
            r#"{"Code":"InvalidRequest","Message":"authentication required"}"#,
        ] {
            let error = client.map_error(StatusCode::BAD_REQUEST, body);
            assert!(matches!(error, Error::Auth(_)));
        }
    }

    #[tokio::test]
    async fn temporary_admin_credentials_are_signed_sensitive_and_session_scoped() {
        let mut client = admin_client_for_endpoint("http://localhost:9000");
        let static_headers = client
            .sign_request(
                &Method::GET,
                &client.admin_url("/users"),
                &client.request_headers(&[]).unwrap(),
                &[],
            )
            .await
            .unwrap();
        assert!(!static_headers.contains_key("x-amz-security-token"));
        client.session_token = Some("session-secret-token".into());

        let url = client.admin_url("/users");
        let headers = client
            .sign_request(
                &Method::GET,
                &url,
                &client.request_headers(&[]).unwrap(),
                &[],
            )
            .await
            .unwrap();
        assert_ne!(static_headers["authorization"], headers["authorization"]);
        assert_eq!(headers["x-amz-security-token"], "session-secret-token");
        assert!(headers["x-amz-security-token"].is_sensitive());
        assert!(headers["authorization"].is_sensitive());
        let debug = format!("{headers:?}");
        assert!(!debug.contains("session-secret-token"));
        let error = client.map_error(
            StatusCode::BAD_REQUEST,
            r#"{"Code":"Other","Message":"session-secret-token secret"}"#,
        );
        assert!(!error.to_string().contains("session-secret-token"));
        client.anonymous = true;
        assert!(
            !client
                .sign_request(
                    &Method::GET,
                    &url,
                    &client.request_headers(&[]).unwrap(),
                    &[]
                )
                .await
                .unwrap()
                .contains_key("x-amz-security-token")
        );
    }

    #[test]
    fn credential_redaction_does_not_change_admin_error_classification() {
        let alias = Alias::new("test", "http://localhost:9000", "Code", "NotImplemented");
        let mut client = shared_endpoint_admin_client(&alias).unwrap();
        client.session_token = Some("Message".into());
        let error = client.map_error(
            StatusCode::BAD_REQUEST,
            r#"{"Code":"NotImplemented","Message":"Code NotImplemented Message"}"#,
        );
        assert!(matches!(error, Error::UnsupportedFeature(_)), "{error}");
        assert_eq!(error.exit_code(), 7);
        let message = error.to_string();
        for credential in ["Code", "NotImplemented", "Message"] {
            assert!(!message.contains(credential), "{message}");
        }
    }

    #[test]
    fn transport_security_fingerprint_covers_tls_and_mtls_inputs_without_leaking_them() {
        let baseline = transport_security_fingerprint(false, None, None, None);
        let insecure = transport_security_fingerprint(true, None, None, None);
        let custom_ca = transport_security_fingerprint(false, Some(b"private-ca-root"), None, None);
        let client_identity = transport_security_fingerprint(
            false,
            Some(b"private-ca-root"),
            Some(b"client-certificate"),
            Some(b"PRIVATE-KEY-MARKER"),
        );
        let different_key = transport_security_fingerprint(
            false,
            Some(b"private-ca-root"),
            Some(b"client-certificate"),
            Some(b"DIFFERENT-PRIVATE-KEY"),
        );

        assert_ne!(baseline, insecure);
        assert_ne!(baseline, custom_ca);
        assert_ne!(custom_ca, client_identity);
        assert_ne!(client_identity, different_key);
        for fingerprint in [
            baseline,
            insecure,
            custom_ca,
            client_identity,
            different_key,
        ] {
            assert_eq!(fingerprint.len(), 64);
            assert!(
                fingerprint
                    .chars()
                    .all(|character| character.is_ascii_hexdigit())
            );
            assert!(!fingerprint.contains("PRIVATE-KEY-MARKER"));
            assert!(!fingerprint.contains("private-ca-root"));
        }
    }

    #[test]
    fn test_admin_url_with_trailing_slash() {
        let alias = Alias::new("test", "http://localhost:9000/", "access", "secret");
        let client = shared_endpoint_admin_client(&alias).unwrap();

        assert_eq!(
            client.admin_url("/users"),
            "http://localhost:9000/rustfs/admin/v5/users"
        );
    }

    #[test]
    fn test_get_host() {
        let alias = Alias::new("test", "https://s3.example.com", "access", "secret");
        let client = shared_endpoint_admin_client(&alias).unwrap();

        assert_eq!(client.get_host(), "s3.example.com");
    }

    #[test]
    fn management_endpoint_uses_the_explicit_address_and_signing_host() {
        let mut alias = Alias::new("alias", "http://data.example:9000", "access", "secret");
        alias.admin_endpoint = Some("https://[::1]:443/service%20prefix".to_string());
        let client = AdminClient::new(&alias).expect("management client");
        assert_eq!(
            client.admin_url("/cluster?view=DETAIL"),
            "https://[::1]/service%20prefix/rustfs/admin/v5/cluster?view=DETAIL"
        );
        assert_eq!(client.request_headers(&[]).unwrap()[HOST], "[::1]");
        let signing = admin_signing_uri(
            checked_admin_uri(&client.admin_url("/cluster?view=DETAIL")).unwrap(),
            &client.management_proxy_prefix,
            false,
        )
        .unwrap();
        assert_eq!(signing.path(), "/rustfs/admin/v5/cluster");
        assert_eq!(signing.query(), Some("view=DETAIL"));

        let data = AdminClient::for_data_endpoint(&alias).expect("data client");
        assert_eq!(data.endpoint(), "http://data.example:9000");
        assert_eq!(data.get_host(), "data.example:9000");
    }

    #[test]
    fn management_endpoint_is_required_for_admin_commands() {
        let alias = Alias::new(
            "missing-management-endpoint",
            "http://data.example:9000",
            "access",
            "secret",
        );
        assert!(matches!(AdminClient::new(&alias), Err(Error::Config(_))));
    }

    #[test]
    fn test_sha256_hash() {
        let hash = AdminClient::sha256_hash(b"test");
        assert_eq!(
            hash,
            "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
        );
    }

    #[test]
    fn test_sha256_hash_empty() {
        let hash = AdminClient::sha256_hash(b"");
        assert_eq!(
            hash,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn test_rustfs_heal_path_matches_admin_routes() {
        let root = AdminClient::heal_body(&HealStartRequest::default()).unwrap();
        assert!(root.get("bucket").is_none() && root.get("prefix").is_none());
        let mut request = HealStartRequest {
            bucket: Some("photos".into()),
            ..Default::default()
        };
        let bucket = AdminClient::heal_body(&request).unwrap();
        assert_eq!(bucket["bucket"], "photos");
        assert!(bucket.get("prefix").is_none());
        request.prefix = Some("2026/raw".into());
        let target = AdminClient::heal_body(&request).unwrap();
        assert_eq!(target["bucket"], "photos");
        assert_eq!(target["prefix"], "2026/raw");
        request.bucket = None;
        assert!(matches!(
            AdminClient::heal_body(&request),
            Err(Error::InvalidPath(_))
        ));
    }

    #[tokio::test]
    async fn test_rustfs_heal_task_path_supports_root_target() {
        let (ep, rx, h) = start_admin_test_server(
            "200 OK",
            r#"{"name":"healJobs/root-token","progress":{"state":"RUNNING"}}"#,
        );
        admin_client_for_endpoint(&ep)
            .v5_heal(Some("root-token"), None, None, false)
            .await
            .unwrap();
        assert_eq!(
            rx.recv().unwrap().target,
            "/rustfs/admin/v5/healJobs/root-token"
        );
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_rustfs_heal_task_path_rejects_root_prefix() {
        let client = admin_client_for_endpoint("http://127.0.0.1:1");
        assert!(matches!(
            client
                .v5_heal(Some("root-token"), None, Some("2026/"), false)
                .await,
            Err(Error::InvalidPath(_))
        ));
    }

    #[test]
    fn test_rustfs_heal_body_matches_server_heal_options() {
        let request = HealStartRequest {
            scan_mode: HealScanMode::Deep,
            remove: true,
            recreate: true,
            dry_run: true,
            ..Default::default()
        };
        let body = AdminClient::heal_body(&request).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"options":{"scanMode":"deep","recursive":true,"dryRun":true,"remove":true,"recreate":true}})
        );
    }

    #[test]
    fn test_background_heal_status_response_maps_to_heal_status() {
        let status = HealStatus::from(BackgroundHealStatusResponse {
            state: Some(HealRuntimeState::Active),
            cluster_status_complete: None,
            coverage: None,
            bitrot_start_time: Some("2026-04-19T10:00:00Z".to_string()),
            bitrot_start_cycle: 42,
            current_scan_mode: Some(2),
            heal_queue_length: 3,
            heal_active_tasks: 1,
            heal_operations: None,
            progress: None,
        });

        assert!(status.healing);
        assert_eq!(status.state, Some(HealRuntimeState::Active));
        assert_eq!(status.started.as_deref(), Some("2026-04-19T10:00:00Z"));
        assert_eq!(status.scan_mode, Some(HealScanMode::Deep));
        assert_eq!(status.scan_cycle, 42);
        assert_eq!(status.heal_queue_length, 3);
        assert_eq!(status.heal_active_tasks, 1);

        let idle = HealStatus::from(BackgroundHealStatusResponse {
            state: Some(HealRuntimeState::Idle),
            cluster_status_complete: None,
            coverage: None,
            bitrot_start_time: None,
            bitrot_start_cycle: 0,
            current_scan_mode: Some(1),
            heal_queue_length: 0,
            heal_active_tasks: 0,
            heal_operations: None,
            progress: None,
        });
        assert!(!idle.healing);
        assert_eq!(idle.state, Some(HealRuntimeState::Idle));
        assert_eq!(idle.scan_mode, Some(HealScanMode::Normal));
        assert!(idle.started.is_none());

        let active_without_legacy_counters = HealStatus::from(BackgroundHealStatusResponse {
            state: Some(HealRuntimeState::Active),
            cluster_status_complete: None,
            coverage: None,
            bitrot_start_time: None,
            bitrot_start_cycle: 0,
            current_scan_mode: Some(1),
            heal_queue_length: 0,
            heal_active_tasks: 0,
            heal_operations: None,
            progress: None,
        });
        assert!(active_without_legacy_counters.healing);

        let disabled_with_stale_counters = HealStatus::from(BackgroundHealStatusResponse {
            state: Some(HealRuntimeState::Disabled),
            cluster_status_complete: None,
            coverage: None,
            bitrot_start_time: Some("2026-04-19T10:00:00Z".to_string()),
            bitrot_start_cycle: 42,
            current_scan_mode: Some(2),
            heal_queue_length: 3,
            heal_active_tasks: 1,
            heal_operations: None,
            progress: None,
        });
        assert!(!disabled_with_stale_counters.healing);

        let completed = HealStatus::from(BackgroundHealStatusResponse {
            state: None,
            cluster_status_complete: None,
            coverage: None,
            bitrot_start_time: Some("2026-04-19T10:00:00Z".to_string()),
            bitrot_start_cycle: 42,
            current_scan_mode: Some(1),
            heal_queue_length: 0,
            heal_active_tasks: 0,
            heal_operations: None,
            progress: None,
        });
        assert!(!completed.healing);
        assert_eq!(completed.scan_mode, Some(HealScanMode::Normal));
        assert_eq!(completed.started.as_deref(), Some("2026-04-19T10:00:00Z"));

        let legacy = HealStatus::from(BackgroundHealStatusResponse {
            state: None,
            cluster_status_complete: None,
            coverage: None,
            bitrot_start_time: Some("2026-04-19T10:00:00Z".to_string()),
            bitrot_start_cycle: 0,
            current_scan_mode: None,
            heal_queue_length: 0,
            heal_active_tasks: 0,
            heal_operations: None,
            progress: None,
        });
        assert!(legacy.healing);

        let active = HealStatus::from(BackgroundHealStatusResponse {
            state: None,
            cluster_status_complete: None,
            coverage: None,
            bitrot_start_time: None,
            bitrot_start_cycle: 0,
            current_scan_mode: None,
            heal_queue_length: 0,
            heal_active_tasks: 1,
            heal_operations: None,
            progress: None,
        });
        assert!(active.healing);
    }

    #[test]
    fn test_unknown_background_heal_states_ignore_stale_legacy_activity() {
        for state in [HealRuntimeState::Degraded, HealRuntimeState::Unknown] {
            let status = HealStatus::from(BackgroundHealStatusResponse {
                state: Some(state),
                cluster_status_complete: None,
                coverage: None,
                bitrot_start_time: Some("2026-04-19T10:00:00Z".to_string()),
                bitrot_start_cycle: 42,
                current_scan_mode: Some(2),
                heal_queue_length: 0,
                heal_active_tasks: 0,
                heal_operations: None,
                progress: None,
            });

            assert!(!status.healing, "{state:?} must not trust stale scan data");
            assert_eq!(status.state, Some(state));
            assert_eq!(status.started.as_deref(), Some("2026-04-19T10:00:00Z"));
            assert_eq!(status.scan_mode, Some(HealScanMode::Deep));
        }
    }

    #[test]
    fn test_background_heal_status_response_maps_nested_heal_operations() {
        let response: BackgroundHealStatusResponse = serde_json::from_str(
            r#"{"healOperations":{"queueLength":4,"activeTasks":1,"queuedBySource":{"admin":4}}}"#,
        )
        .expect("background heal status response should deserialize");

        let status = HealStatus::from(response);

        assert!(status.healing);
        assert_eq!(status.heal_queue_length, 4);
        assert_eq!(status.heal_active_tasks, 1);
    }

    #[test]
    fn test_background_heal_status_response_maps_progress() {
        let response: BackgroundHealStatusResponse = serde_json::from_str(
            r#"{"progress":{"objectsScanned":7,"objectsHealed":3,"objectsFailed":1,"bytesProcessed":4096,"bytesHealed":1024}}"#,
        )
        .expect("background heal status response should deserialize");

        let status = HealStatus::from(response);

        assert_eq!(status.items_scanned, 7);
        assert_eq!(status.items_healed, 3);
        assert_eq!(status.items_failed, 1);
        assert_eq!(status.bytes_scanned, 4096);
        assert_eq!(status.bytes_healed, 1024);
    }

    #[test]
    fn test_bad_request_maps_to_general_admin_error() {
        let alias = Alias::new("test", "http://localhost:9000", "access", "secret");
        let client = shared_endpoint_admin_client(&alias).expect("admin client should build");

        let error = client.map_error(StatusCode::BAD_REQUEST, "err request body parse");
        assert!(matches!(error, Error::General(_)));
        assert_eq!(error.to_string(), "Bad request: err request body parse");
    }

    #[tokio::test]
    async fn test_heal_status_uses_background_heal_status_endpoint() {
        let (endpoint, receiver, handle) = start_admin_test_server(
            "200 OK",
            r#"{"bitrotStartTime":"2026-04-19T10:00:00Z","bitrotStartCycle":42,"currentScanMode":2,"healQueueLength":3,"healActiveTasks":1}"#,
        );
        let client = admin_client_for_endpoint(&endpoint);

        let status = client.heal_status().await.expect("heal status request");

        assert!(status.healing);
        assert_eq!(status.started.as_deref(), Some("2026-04-19T10:00:00Z"));
        assert_eq!(status.scan_mode, Some(HealScanMode::Deep));
        assert_eq!(status.scan_cycle, 42);
        assert_eq!(status.heal_queue_length, 3);
        assert_eq!(status.heal_active_tasks, 1);

        let request = receiver.recv().expect("captured request");
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/rustfs/admin/v5/healSummary?view=DETAIL");
        assert!(request.body.is_empty());
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn test_anonymous_admin_requests_skip_authorization_header() {
        let (endpoint, receiver, handle) =
            start_admin_test_server("200 OK", r#"{"bitrotStartTime":"2026-04-19T10:00:00Z"}"#);
        let client = anonymous_admin_client_for_endpoint(&endpoint);

        client
            .heal_status()
            .await
            .expect("anonymous heal status request");

        let request = receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("captured request");
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/rustfs/admin/v5/healSummary?view=DETAIL");
        assert!(
            !request
                .headers
                .lines()
                .any(|line| line.to_ascii_lowercase().starts_with("authorization:"))
        );
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn test_anonymous_admin_no_response_requests_skip_authorization_header() {
        let (ep, rx, h) = start_admin_test_server("200 OK", "{}");
        let c = anonymous_admin_client_for_endpoint(&ep);
        c.v5_post("operations/job:cancel", serde_json::json!({}))
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.target, "/rustfs/admin/v5/operations/job:cancel");
        assert_eq!(r.method, "POST");
        assert!(!r.headers.to_ascii_lowercase().contains("authorization:"));
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_heal_start_posts_to_bucket_prefix_route_with_options_body() {
        let (ep, rx, h) = start_admin_test_server(
            "200 OK",
            r#"{"name":"healJobs/abc","progress":{"state":"RUNNING"},"etag":"\"a\""}"#,
        );
        let request = HealStartRequest {
            bucket: Some("photos".into()),
            prefix: Some("logs/".into()),
            recursive: false,
            scan_mode: HealScanMode::Deep,
            remove: true,
            recreate: true,
            dry_run: true,
        };
        let v = admin_client_for_endpoint(&ep)
            .v5_heal_start(&request)
            .await
            .unwrap();
        assert_eq!(v["client_token"], "abc");
        let captured = rx.recv().unwrap();
        assert_eq!(captured.target, "/rustfs/admin/v5/healJobs");
        assert_eq!(captured.method, "POST");
        let body: serde_json::Value = serde_json::from_slice(&captured.body).unwrap();
        assert_eq!(
            body["options"],
            serde_json::json!({"recursive":false,"scanMode":"deep","remove":true,"recreate":true,"dryRun":true})
        );
        assert_eq!(body["bucket"], serde_json::json!(request.bucket));
        assert_eq!(body["prefix"], serde_json::json!(request.prefix));
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_heal_start_serializes_recursive_prefix_option() {
        let (ep, rx, h) = start_admin_test_server(
            "200 OK",
            r#"{"name":"healJobs/abc","progress":{"state":"RUNNING"},"etag":"\"a\""}"#,
        );
        let request = HealStartRequest {
            bucket: Some("photos".into()),
            prefix: Some("logs/".into()),
            recursive: true,
            scan_mode: HealScanMode::Deep,
            remove: true,
            recreate: true,
            dry_run: true,
        };
        let v = admin_client_for_endpoint(&ep)
            .v5_heal_start(&request)
            .await
            .unwrap();
        assert_eq!(v["client_token"], "abc");
        let captured = rx.recv().unwrap();
        assert_eq!(captured.target, "/rustfs/admin/v5/healJobs");
        assert_eq!(captured.method, "POST");
        let body: serde_json::Value = serde_json::from_slice(&captured.body).unwrap();
        assert_eq!(
            body["options"],
            serde_json::json!({"recursive":true,"scanMode":"deep","remove":true,"recreate":true,"dryRun":true})
        );
        assert_eq!(body["bucket"], serde_json::json!(request.bucket));
        assert_eq!(body["prefix"], serde_json::json!(request.prefix));
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_heal_start_without_bucket_posts_recursive_root_route() {
        let (ep, rx, h) = start_admin_test_server(
            "200 OK",
            r#"{"name":"healJobs/abc","progress":{"state":"RUNNING"},"etag":"\"a\""}"#,
        );
        let request = HealStartRequest {
            recursive: false,
            scan_mode: HealScanMode::Deep,
            remove: true,
            recreate: true,
            dry_run: true,
            ..Default::default()
        };
        let v = admin_client_for_endpoint(&ep)
            .v5_heal_start(&request)
            .await
            .unwrap();
        assert_eq!(v["client_token"], "abc");
        let captured = rx.recv().unwrap();
        assert_eq!(captured.target, "/rustfs/admin/v5/healJobs");
        assert_eq!(captured.method, "POST");
        let body: serde_json::Value = serde_json::from_slice(&captured.body).unwrap();
        assert_eq!(
            body["options"],
            serde_json::json!({"recursive":true,"scanMode":"deep","remove":true,"recreate":true,"dryRun":true})
        );
        assert_eq!(body["bucket"], serde_json::json!(request.bucket));
        assert_eq!(body["prefix"], serde_json::json!(request.prefix));
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_heal_task_status_queries_root_route_with_client_token() {
        let job = r#"{"name":"healJobs/abc","progress":{"state":"RUNNING","completed":"12"},"etag":"\"rev\"","bucket":"photos","prefix":"logs/"}"#;
        let responses = vec![("200 OK", job)];
        let (ep, rx, h) = start_admin_sequence_server(responses);
        let v = admin_client_for_endpoint(&ep)
            .v5_heal(Some("abc"), None, None, false)
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.target, "/rustfs/admin/v5/healJobs/abc");
        assert!(r.body.is_empty());
        assert_eq!(v["progress"]["completed"], "12");
        assert_eq!(v["progress"]["state"], "RUNNING");
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_heal_task_status_queries_bucket_route_with_client_token() {
        let job = r#"{"name":"healJobs/abc","progress":{"state":"RUNNING","completed":"12"},"etag":"\"rev\"","bucket":"photos","prefix":"logs/"}"#;
        let responses = vec![("200 OK", job)];
        let (ep, rx, h) = start_admin_sequence_server(responses);
        let v = admin_client_for_endpoint(&ep)
            .v5_heal(Some("abc"), Some("photos"), None, false)
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.target, "/rustfs/admin/v5/healJobs/abc");
        assert!(r.body.is_empty());
        assert_eq!(v["progress"]["completed"], "12");
        assert_eq!(v["progress"]["state"], "RUNNING");
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_heal_task_status_queries_prefix_route_with_client_token() {
        let job = r#"{"name":"healJobs/abc","progress":{"state":"RUNNING","completed":"12"},"etag":"\"rev\"","bucket":"photos","prefix":"logs/"}"#;
        let responses = vec![("200 OK", job)];
        let (ep, rx, h) = start_admin_sequence_server(responses);
        let v = admin_client_for_endpoint(&ep)
            .v5_heal(Some("abc"), Some("photos"), Some("logs/"), false)
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.target, "/rustfs/admin/v5/healJobs/abc");
        assert!(r.body.is_empty());
        assert_eq!(v["progress"]["completed"], "12");
        assert_eq!(v["progress"]["state"], "RUNNING");
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_heal_task_stop_posts_root_force_stop_with_client_token() {
        let job = r#"{"name":"healJobs/abc","progress":{"state":"RUNNING","completed":"12"},"etag":"\"rev\"","bucket":"photos","prefix":"logs/"}"#;
        let responses = vec![("200 OK", job), ("200 OK", r#"{"accepted":true}"#)];
        let (ep, rx, h) = start_admin_sequence_server(responses);
        let v = admin_client_for_endpoint(&ep)
            .v5_heal(Some("abc"), None, None, true)
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.target, "/rustfs/admin/v5/healJobs/abc");
        assert!(r.body.is_empty());
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.target, "/rustfs/admin/v5/healJobs/abc:cancel");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["etag"],
            "\"rev\""
        );
        assert_eq!(v["accepted"], true);
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_heal_task_stop_posts_force_stop_with_client_token() {
        let job = r#"{"name":"healJobs/abc","progress":{"state":"RUNNING","completed":"12"},"etag":"\"rev\"","bucket":"photos","prefix":"logs/"}"#;
        let responses = vec![("200 OK", job), ("200 OK", r#"{"accepted":true}"#)];
        let (ep, rx, h) = start_admin_sequence_server(responses);
        let v = admin_client_for_endpoint(&ep)
            .v5_heal(Some("abc"), Some("photos"), Some("logs/"), true)
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.target, "/rustfs/admin/v5/healJobs/abc");
        assert!(r.body.is_empty());
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.target, "/rustfs/admin/v5/healJobs/abc:cancel");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["etag"],
            "\"rev\""
        );
        assert_eq!(v["accepted"], true);
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_heal_stop_requires_explicit_job_identity() {
        let c = admin_client_for_endpoint("http://127.0.0.1:1");
        assert!(matches!(
            c.v5_heal(None, None, None, true).await,
            Err(Error::InvalidPath(_))
        ));
    }

    #[tokio::test]
    async fn test_cluster_info_unwraps_beta9_info_response() {
        let (endpoint, receiver, handle) = start_admin_test_server(
            "200 OK",
            r#"{"info":{"mode":"distributed","deploymentID":"deployment-123","servers":[{"endpoint":"http://node1:9000","state":"online","drives":[]}]},"admin_discovery":{"runtimeCapabilities":"/rustfs/admin/v5/runtimeCapabilities","clusterSnapshot":"/rustfs/admin/v5/clusterSnapshot?view=DETAIL","extensionsCatalog":"/rustfs/admin/v5/extensions?view=DETAIL"}}"#,
        );
        let client = admin_client_for_endpoint(&endpoint);

        let info = client.cluster_info().await.expect("cluster info request");

        assert_eq!(info.mode.as_deref(), Some("distributed"));
        assert_eq!(info.deployment_id.as_deref(), Some("deployment-123"));
        assert_eq!(info.servers.as_ref().map(Vec::len), Some(1));

        let request = receiver.recv().expect("captured request");
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/rustfs/admin/v5/cluster?view=DETAIL");
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn test_cluster_info_rejects_flat_beta8_response() {
        let (endpoint, _receiver, handle) = start_admin_test_server(
            "200 OK",
            r#"{"mode":"distributed","deploymentID":"legacy"}"#,
        );
        let client = admin_client_for_endpoint(&endpoint);

        let error = client
            .cluster_info()
            .await
            .expect_err("flat beta.8 cluster info should be rejected");

        assert!(error.to_string().contains("missing field `info`"));
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn test_pool_status_uses_pool_status_route_with_by_id_query() {
        let key = "b".repeat(64);
        let row = serde_json::json!({"name":format!("pools/{key}"),"state":"ACTIVE"});
        let (ep, rx, h) =
            start_admin_owned_test_server("200 OK", "application/json", row.to_string());
        let v = admin_client_for_endpoint(&ep).v5_pool(Some(&key)).await;
        assert_eq!(v.unwrap(), row);
        let r = rx.recv().unwrap();
        assert_eq!(r.target, format!("/rustfs/admin/v5/pools/{key}"));
        assert_eq!(r.method, "GET");
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_pool_status_rejects_flat_beta8_response() {
        let key = "b".repeat(64);
        let (ep, rx, h) = start_admin_owned_test_server("200 OK", "application/json", "{}".into());
        let v = admin_client_for_endpoint(&ep).v5_pool(Some(&key)).await;
        assert!(v.is_err());
        let r = rx.recv().unwrap();
        assert_eq!(r.target, format!("/rustfs/admin/v5/pools/{key}"));
        assert_eq!(r.method, "GET");
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_pool_status_rejects_retired_command_line_selector() {
        assert!(matches!(
            admin_client_for_endpoint("http://127.0.0.1:1")
                .v5_pool(Some("/data{1...4}"))
                .await,
            Err(Error::InvalidPath(_))
        ));
    }

    #[tokio::test]
    async fn test_list_pools_uses_pool_list_route() {
        let (ep, rx, h) = start_admin_sequence_server(vec![
            (
                "200 OK",
                r#"{"pools":[{"name":"pools/a"}],"nextPageToken":"page+2"}"#,
            ),
            ("200 OK", r#"{"pools":[{"name":"pools/b"}]}"#),
        ]);
        let rows = admin_client_for_endpoint(&ep).v5_pool(None).await.unwrap();
        assert_eq!(rows["pools"].as_array().unwrap().len(), 2);
        let r = rx.recv().unwrap();
        assert_eq!(r.target, "/rustfs/admin/v5/pools?view=OPERATIONS");
        assert_eq!(
            rx.recv().unwrap().target,
            format!("{}&pageToken=page%2B2", r.target)
        );
        h.join().unwrap();
    }

    const DECOMMISSION_TASK: &str =
        "decommissions/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[tokio::test]
    async fn test_decommission_status_uses_status_route() {
        let key = "b".repeat(64);
        let read=serde_json::json!({"snapshotEtag":"\"topology\"","decommissions":[{"name":DECOMMISSION_TASK,"pools":[format!("pools/{key}")],"etag":"\"one\""}]}).to_string();
        let (ep, rx, h) = start_admin_sequence_server(vec![("200 OK", &read)]);
        let v = admin_client_for_endpoint(&ep)
            .v5_decommission(None, "status")
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.target, "/rustfs/admin/v5/decommissions");
        assert_eq!(v["decommissions"][0]["name"], DECOMMISSION_TASK);
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_decommission_status_uses_status_route_with_by_id_query() {
        let key = "b".repeat(64);
        let read=serde_json::json!({"snapshotEtag":"\"topology\"","decommissions":[{"name":DECOMMISSION_TASK,"pools":[format!("pools/{key}")],"etag":"\"one\""}]}).to_string();
        let (ep, rx, h) = start_admin_sequence_server(vec![("200 OK", &read)]);
        let v = admin_client_for_endpoint(&ep)
            .v5_decommission(Some(&key), "status")
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(
            r.target,
            format!("/rustfs/admin/v5/decommissions?pool=pools%2F{key}")
        );
        assert_eq!(v["decommissions"][0]["name"], DECOMMISSION_TASK);
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_decommission_start_posts_pool_query() {
        let key = "b".repeat(64);
        let read=serde_json::json!({"snapshotEtag":"\"topology\"","pools":[{"name":format!("pools/{key}")}]}).to_string();
        let (ep, rx, h) = start_admin_sequence_server(vec![
            ("200 OK", &read),
            ("200 OK", &serde_json::json!({"name":DECOMMISSION_TASK,"pools":[format!("pools/{key}")],"etag":"\"two\"","progress":{"state":"RUNNING"}}).to_string()),
        ]);
        let v = admin_client_for_endpoint(&ep)
            .v5_decommission(Some(&key), "start")
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.target, "/rustfs/admin/v5/pools?view=OPERATIONS");
        assert_eq!(v["name"], DECOMMISSION_TASK);
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "POST");
        let id = r
            .target
            .strip_prefix("/rustfs/admin/v5/decommissions?requestId=")
            .unwrap();
        assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 4);
        let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(body["etag"], "\"topology\"");
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_decommission_start_rejects_ambiguous_numeric_pool_selectors() {
        let c = admin_client_for_endpoint("http://127.0.0.1:1");
        assert!(matches!(
            c.v5_decommission(Some("1,2"), "start").await,
            Err(Error::InvalidPath(_))
        ));
    }

    #[tokio::test]
    async fn test_decommission_cancel_posts_pool_cancel_route_with_by_id_query() {
        let key = "b".repeat(64);
        let read=serde_json::json!({"snapshotEtag":"\"topology\"","decommissions":[{"name":DECOMMISSION_TASK,"pools":[format!("pools/{key}")],"etag":"\"one\""}]}).to_string();
        let (ep, rx, h) = start_admin_sequence_server(vec![
            ("200 OK", &read),
            ("200 OK", &serde_json::json!({"name":DECOMMISSION_TASK,"pools":[format!("pools/{key}")],"etag":"\"two\"","progress":{"state":"CANCELLED"}}).to_string()),
        ]);
        let v = admin_client_for_endpoint(&ep)
            .v5_decommission(Some(&key), "cancel")
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(
            r.target,
            format!("/rustfs/admin/v5/decommissions?pool=pools%2F{key}")
        );
        assert_eq!(v["name"], DECOMMISSION_TASK);
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(
            r.target,
            format!("/rustfs/admin/v5/{DECOMMISSION_TASK}:cancel")
        );
        let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(body["etag"], "\"one\"");
        assert_eq!(
            uuid::Uuid::parse_str(body["requestId"].as_str().unwrap())
                .unwrap()
                .get_version_num(),
            4
        );
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_decommission_clear_posts_pool_clear_route_with_by_id_query() {
        let key = "b".repeat(64);
        let read=serde_json::json!({"snapshotEtag":"\"topology\"","decommissions":[{"name":DECOMMISSION_TASK,"pools":[format!("pools/{key}")],"etag":"\"one\""}]}).to_string();
        let (ep, rx, h) = start_admin_sequence_server(vec![("200 OK", &read), ("200 OK", "{}")]);
        let v = admin_client_for_endpoint(&ep)
            .v5_decommission(Some(&key), "clear")
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(
            r.target,
            format!("/rustfs/admin/v5/decommissions?pool=pools%2F{key}")
        );
        assert_eq!(v, serde_json::json!({}));
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(
            r.target,
            format!("/rustfs/admin/v5/{DECOMMISSION_TASK}:clear")
        );
        let body: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
        assert_eq!(body["etag"], "\"one\"");
        assert_eq!(
            uuid::Uuid::parse_str(body["requestId"].as_str().unwrap())
                .unwrap()
                .get_version_num(),
            4
        );
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_rebalance_start_posts_rebalance_start_route() {
        let (ep, rx, h) = start_admin_sequence_server(vec![(
            "200 OK",
            r#"{"name":"operations/job","done":false,"operation":"operations/job"}"#,
        )]);
        let v = admin_client_for_endpoint(&ep)
            .v5_rebalance("start")
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.target, "/rustfs/admin/v5/cluster:startRebalance");
        assert_eq!(v["name"], "operations/job");
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_rebalance_status_gets_rebalance_status_route() {
        let (ep, rx, h) = start_admin_sequence_server(vec![(
            "200 OK",
            r#"{"name":"operations/job","done":false,"operation":"operations/job"}"#,
        )]);
        let v = admin_client_for_endpoint(&ep)
            .v5_rebalance("status")
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.target, "/rustfs/admin/v5/rebalance");
        assert_eq!(v["name"], "operations/job");
        h.join().unwrap();
    }

    #[tokio::test]
    async fn test_rebalance_stop_posts_rebalance_stop_route() {
        let (ep, rx, h) = start_admin_sequence_server(vec![
            (
                "200 OK",
                r#"{"name":"operations/job","done":false,"operation":"operations/job"}"#,
            ),
            ("200 OK", r#"{"accepted":true}"#),
        ]);
        let v = admin_client_for_endpoint(&ep)
            .v5_rebalance("stop")
            .await
            .unwrap();
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.target, "/rustfs/admin/v5/rebalance");
        let r = rx.recv().unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.target, "/rustfs/admin/v5/operations/job:cancel");
        assert_eq!(v["accepted"], true);
        h.join().unwrap();
    }

    #[tokio::test]
    async fn scanner_status_uses_beta10_route_and_typed_response() {
        let body = r#"{
            "enabled":true,
            "disabled_reason":null,
            "freshness":{"state":"fresh","last_cycle_end_unix_secs":10,"max_expected_age_seconds":120,"reason":null},
            "metrics":{"collected_at":"2026-07-21T04:00:00Z","current_cycle":7,"last_cycle_end_unix_secs":10,"last_cycle_result":"success"},
            "cycle_schedule":{"effective_interval_seconds":60,"clean_idle_backoff_enabled":false,"clean_idle_backoff_multiplier":1},
            "runtime_config":{"speed":{"value":"fast","source":"default"}}
        }"#;
        let (endpoint, receiver, handle) = start_admin_test_server("200 OK", body);
        let client = admin_client_for_endpoint(&endpoint);

        let status = client
            .scanner_status()
            .await
            .expect("scanner status should succeed");

        assert_eq!(status.health(), rc_core::admin::ScannerHealth::Healthy);
        assert_eq!(status.metrics.current_cycle, 7);
        let request = receiver.recv().expect("captured request");
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/rustfs/admin/v5/scanner?view=DETAIL");
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn storage_info_unwraps_current_response_envelope() {
        let body = r#"{
            "info":{
                "disks":[{"endpoint":"node1","path":"/data1","state":"online","totalspace":100,"usedspace":40,"availspace":60}],
                "backend":{"BackendType":"Erasure","OnlineDisks":{"set-1":1},"OfflineDisks":{}}
            },
            "admin_discovery":{}
        }"#;
        let (endpoint, receiver, handle) = start_admin_test_server("200 OK", body);
        let client = admin_client_for_endpoint(&endpoint);

        let info = client
            .storage_info()
            .await
            .expect("storage info should succeed");

        assert_eq!(info.disks.len(), 1);
        assert_eq!(info.total_capacity(), 100);
        let request = receiver.recv().expect("captured request");
        assert_eq!(request.target, "/rustfs/admin/v5/storage?view=DETAIL");
        handle.join().expect("server thread should finish");
    }

    const SITE_REPLICATION_REPAIR_ID: &str = "550e8400-e29b-41d4-a716-446655440000";

    #[tokio::test]
    async fn realtime_metrics_encodes_exact_query_and_reads_ndjson_incrementally() {
        let body = concat!(
            "{\"errors\":[],\"hosts\":[],\"aggregated\":{\"scanner\":{\"collected\":\"2026-07-21T04:00:00Z\",\"current_cycle\":7}},\"by_host\":{},\"by_disk\":{},\"final\":false}\n",
            "{\"errors\":[],\"hosts\":[],\"aggregated\":{\"scanner\":{\"collected\":\"2026-07-21T04:00:03Z\",\"current_cycle\":8}},\"by_host\":{},\"by_disk\":{},\"final\":true}\n"
        );
        let (endpoint, receiver, handle) =
            start_admin_owned_test_server("200 OK", "application/x-ndjson", body.to_string());
        let client = admin_client_for_endpoint(&endpoint);
        let query = rc_core::admin::MetricsQuery {
            scopes: vec![
                rc_core::admin::MetricsScope::Scanner,
                rc_core::admin::MetricsScope::Disk,
            ],
            hosts: vec!["node 1".to_string()],
            disks: vec!["/data/one".to_string()],
            interval: Some("3s".to_string()),
            samples: 2,
            by_host: true,
            by_disk: true,
            job_id: Some("job/1".to_string()),
            deployment_id: Some("dep 1".to_string()),
        };

        let batch = client
            .realtime_metrics(&query)
            .await
            .expect("metrics should succeed");

        assert_eq!(batch.snapshots.len(), 2);
        assert!(!batch.is_partial());
        assert!(batch.encoded_bytes > 0);
        let request = receiver.recv().expect("captured request");
        assert_eq!(request.method, "GET");
        assert_eq!(
            request.target,
            "/rustfs/admin/media/v5/realtime?disks=%2Fdata%2Fone&hosts=node%201&interval=3s&n=2&types=3&by-disk=true&by-host=true&by-jobID=job%2F1&by-depID=dep%201"
        );
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn realtime_metrics_rejects_malformed_and_oversized_records() {
        let (endpoint, _receiver, handle) = start_admin_owned_test_server(
            "200 OK",
            "application/x-ndjson",
            "{not-json}\n".to_string(),
        );
        let client = admin_client_for_endpoint(&endpoint);
        let error = client
            .realtime_metrics(&rc_core::admin::MetricsQuery::default())
            .await
            .expect_err("malformed metrics should fail");
        assert!(matches!(error, Error::Json(_)));
        handle.join().expect("server thread should finish");

        let oversized = format!(
            "{{\"padding\":\"{}\"}}\n",
            "x".repeat(rc_core::admin::MAX_METRICS_LINE_BYTES)
        );
        let (endpoint, _receiver, handle) =
            start_admin_owned_test_server("200 OK", "application/x-ndjson", oversized);
        let client = admin_client_for_endpoint(&endpoint);
        let error = client
            .realtime_metrics(&rc_core::admin::MetricsQuery::default())
            .await
            .expect_err("oversized metrics should fail");
        assert!(matches!(error, Error::General(message) if message.contains("record limit")));
        handle.join().expect("server thread should finish");
    }

    #[tokio::test]
    async fn diagnostic_read_routes_use_typed_bounded_snapshots() {
        let health = r#"{"version":"1.0.0-beta.10","cpu":{"logical_cores":8,"brand":"test-cpu","frequency_mhz":2400,"usage_percent":12.5},"memory":{"total_bytes":1024,"used_bytes":512,"available_bytes":512,"total_swap_bytes":0,"used_swap_bytes":0},"os":{"os":"linux","kernel_version":"6.8","os_version":"test","hostname":"node-1","arch":"x86_64","uptime_secs":60},"process":{"pid":42,"cpu_usage_percent":1.25,"memory_bytes":128},"drives":[],"unsupported_probes":["perf-net"]}"#;
        let (endpoint, receiver, handle) = start_admin_test_server("200 OK", health);
        let client = admin_client_for_endpoint(&endpoint);
        let snapshot = client
            .health_snapshot()
            .await
            .expect("health snapshot should succeed");
        assert_eq!(snapshot.unsupported_probes, ["perf-net"]);
        assert_eq!(
            receiver.recv().expect("health request").target,
            "/rustfs/admin/v5/healthReport?view=DETAIL"
        );
        handle.join().expect("health server should finish");

        let (endpoint, receiver, handle) =
            start_admin_test_server("200 OK", r#"{"snapshot":null}"#);
        let client = admin_client_for_endpoint(&endpoint);
        let snapshot = client
            .cluster_snapshot()
            .await
            .expect("null cluster snapshot should succeed");
        assert!(snapshot.snapshot.is_none());
        assert_eq!(
            receiver.recv().expect("cluster request").target,
            "/rustfs/admin/v5/clusterSnapshot?view=DETAIL"
        );
        handle.join().expect("cluster server should finish");

        let (endpoint, receiver, handle) = start_admin_test_server("200 OK", EXTENSIONS_RESPONSE);
        let client = admin_client_for_endpoint(&endpoint);
        let catalog = client
            .extensions_catalog()
            .await
            .expect("extension catalog should succeed");
        assert_eq!(catalog.extensions.len(), 1);
        assert_eq!(
            receiver.recv().expect("extensions request").target,
            "/rustfs/admin/v5/extensions?view=DETAIL"
        );
        handle.join().expect("extensions server should finish");
    }

    #[tokio::test]
    async fn diagnostic_reads_reject_malformed_and_oversized_json() {
        let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", "{not-json}");
        let error = admin_client_for_endpoint(&endpoint)
            .health_snapshot()
            .await
            .expect_err("malformed health JSON should fail");
        assert!(matches!(error, Error::Json(_)));
        handle.join().expect("malformed server should finish");

        let (endpoint, _receiver, handle) = start_admin_content_length_test_server(
            "200 OK",
            rc_core::admin::MAX_DIAGNOSTIC_RESPONSE_BYTES + 1,
        );
        let error = admin_client_for_endpoint(&endpoint)
            .extensions_catalog()
            .await
            .expect_err("oversized catalog should fail");
        assert!(matches!(error, Error::General(message) if message.contains("8 MiB")));
        handle.join().expect("oversized server should finish");
    }

    #[tokio::test]
    async fn diagnostic_reads_reject_semantically_incomplete_json() {
        for (body, read) in [
            ("{}", DiagnosticCapability::HealthSnapshot),
            (
                r#"{"version":"1.0.0-beta.10","cpu":{},"memory":{"total_bytes":1024,"used_bytes":512,"available_bytes":512,"total_swap_bytes":0,"used_swap_bytes":0},"os":{"os":"linux","arch":"x86_64","uptime_secs":60},"process":{"pid":42,"cpu_usage_percent":1.25,"memory_bytes":128},"drives":[],"unsupported_probes":[]}"#,
                DiagnosticCapability::HealthSnapshot,
            ),
            ("{}", DiagnosticCapability::ClusterSnapshot),
            (
                r#"{"extensions":[]}"#,
                DiagnosticCapability::ExtensionsCatalog,
            ),
        ] {
            let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", body);
            let client = admin_client_for_endpoint(&endpoint);
            let error = match read {
                DiagnosticCapability::HealthSnapshot => client
                    .health_snapshot()
                    .await
                    .expect_err("incomplete health snapshot should fail"),
                DiagnosticCapability::ClusterSnapshot => client
                    .cluster_snapshot()
                    .await
                    .expect_err("missing cluster snapshot field should fail"),
                DiagnosticCapability::ExtensionsCatalog => client
                    .extensions_catalog()
                    .await
                    .expect_err("incomplete extension catalog should fail"),
                _ => unreachable!("fixture only covers diagnostic reads"),
            };
            assert!(matches!(error, Error::Json(_)));
            handle
                .join()
                .expect("incomplete response server should finish");
        }
    }

    #[tokio::test]
    async fn diagnostic_route_errors_distinguish_permission_and_unsupported() {
        for (status, expected_auth) in [("403 Forbidden", true), ("404 Not Found", false)] {
            let (endpoint, _receiver, handle) = start_admin_test_server(
                status,
                r#"{"code":"AccessDenied","message":"denied or absent"}"#,
            );
            let error = admin_client_for_endpoint(&endpoint)
                .health_snapshot()
                .await
                .expect_err("diagnostic route should fail");
            if expected_auth {
                assert!(matches!(error, Error::Auth(_)));
            } else {
                assert!(matches!(error, Error::UnsupportedFeature(_)));
            }
            handle.join().expect("error server should finish");
        }
    }

    #[test]
    fn test_admin_client_invalid_ca_bundle_path_surfaces_error() {
        let mut alias = Alias::new("test", "https://localhost:9000", "access", "secret");
        alias.ca_bundle = Some("/definitely-not-here/ca.pem".to_string());

        let result = shared_endpoint_admin_client(&alias);
        match result {
            Err(Error::Network(msg)) => {
                assert!(
                    msg.contains("Failed to read CA bundle"),
                    "Unexpected error message: {msg}"
                );
            }
            Ok(_) => panic!("Expected Error::Network for invalid path, got Ok(_)"),
            Err(e) => panic!("Expected Error::Network for invalid path, got Err({e})"),
        }
    }

    #[test]
    fn test_admin_client_invalid_ca_bundle_pem_surfaces_error() {
        let temp_dir = tempdir().expect("create temp dir");
        let bad_pem_path = temp_dir.path().join("bad-ca.pem");
        std::fs::write(
            &bad_pem_path,
            b"-----BEGIN CERTIFICATE-----\ninvalid-base64\n-----END CERTIFICATE-----\n",
        )
        .expect("write invalid PEM");

        let mut alias = Alias::new("test", "https://localhost:9000", "access", "secret");
        alias.ca_bundle = Some(bad_pem_path.display().to_string());

        let result = shared_endpoint_admin_client(&alias);
        match result {
            Err(Error::Network(msg)) => {
                assert!(
                    msg.contains("Invalid CA bundle") && msg.contains("bad-ca.pem"),
                    "Unexpected error message for invalid PEM CA bundle: {msg}"
                );
            }
            Ok(_) => panic!("Expected Error::Network for invalid PEM, got Ok(_)"),
            Err(e) => panic!("Expected Error::Network for invalid PEM, got Err({e})"),
        }
    }

    fn diff_artifact_operation(body: &str) -> String {
        serde_json::json!({"name":"operations/diff","done":true,"response":{"name":"artifacts/diff","sizeBytes":body.len().to_string(),"sha256":AdminClient::sha256_hash(body.as_bytes()),"mediaType":"application/json"}}).to_string()
    }
    #[tokio::test]
    async fn replication_diff_posts_signed_body_and_preserves_extensions() {
        let report = r#"{"bucket":"source bucket","prefix":"reports/2026 Q3/","entries":[{"object":"reports/a.json","versionId":"v1","sizeBytes":"42","deleteMarker":false,"replicationStatus":"FAILED","lastModified":"2026-07-21T04:00:00Z","TargetDetail":{"attempts":2}}],"truncated":false,"scannedVersions":"24","ServerRevision":7}"#;
        let operation = diff_artifact_operation(report);
        let (endpoint, receiver, handle) =
            start_admin_sequence_server(vec![("200 OK", &operation), ("200 OK", report)]);
        let diff = admin_client_for_endpoint(&endpoint)
            .replication_diff("source bucket", Some("reports/2026 Q3/"))
            .await
            .unwrap();
        assert_eq!(diff.entries[0].object, "reports/a.json");
        assert_eq!(diff.entries[0].extra["TargetDetail"]["attempts"], 2);
        assert_eq!(diff.extra["ServerRevision"], 7);
        let request = receiver.recv().unwrap();
        assert_eq!(request.method, "POST");
        assert!(
            request
                .target
                .starts_with("/rustfs/admin/v5/replicationDiffs?requestId=")
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&request.body).unwrap(),
            serde_json::json!({"bucket":"source bucket","prefix":"reports/2026 Q3/"})
        );
        assert!(request.headers.to_ascii_lowercase().contains(&format!(
            "x-amz-content-sha256: {}",
            AdminClient::sha256_hash(&request.body)
        )));
        assert_eq!(
            receiver.recv().unwrap().target,
            "/rustfs/admin/media/v5/artifacts/diff"
        );
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn replication_diff_omits_prefix_query_when_not_requested() {
        let report = r#"{"bucket":"source","prefix":"","entries":[],"truncated":false,"scannedVersions":"0"}"#;
        let operation = diff_artifact_operation(report);
        let (endpoint, receiver, handle) =
            start_admin_sequence_server(vec![("200 OK", &operation), ("200 OK", report)]);
        let diff = anonymous_admin_client_for_endpoint(&endpoint)
            .replication_diff("source", None)
            .await
            .unwrap();
        assert!(diff.entries.is_empty());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&receiver.recv().unwrap().body).unwrap(),
            serde_json::json!({"bucket":"source"})
        );
        assert_eq!(
            receiver.recv().unwrap().target,
            "/rustfs/admin/media/v5/artifacts/diff"
        );
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn replication_diff_maps_auth_missing_and_unsupported_responses() {
        let cases = [
            (
                "403 Forbidden",
                r#"{"Code":"AccessDenied","Message":"denied"}"#,
                "auth",
            ),
            (
                "404 Not Found",
                r#"{"Code":"NoSuchBucket","Message":"missing bucket"}"#,
                "not_found",
            ),
            (
                "404 Not Found",
                r#"{"Code":"ReplicationConfigurationNotFoundError","Message":"replication is not configured"}"#,
                "not_found",
            ),
            (
                "404 Not Found",
                r#"{"message":"route missing"}"#,
                "not_found",
            ),
            (
                "501 Not Implemented",
                r#"{"Code":"NotImplemented","Message":"not implemented"}"#,
                "unsupported",
            ),
        ];

        for (status, body, expected) in cases {
            let (endpoint, _receiver, handle) = start_admin_test_server(status, body);
            let error = anonymous_admin_client_for_endpoint(&endpoint)
                .replication_diff("source", None)
                .await
                .expect_err("HTTP error response");
            match expected {
                "auth" => assert!(matches!(error, Error::Auth(_))),
                "not_found" => assert!(matches!(error, Error::NotFound(_))),
                "unsupported" => assert!(matches!(error, Error::UnsupportedFeature(_))),
                _ => panic!("unexpected test expectation"),
            }
            handle.join().expect("server thread");
        }
    }

    #[tokio::test]
    async fn replication_diff_rejects_malformed_json_and_network_failure() {
        let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", "not-json");
        let malformed = anonymous_admin_client_for_endpoint(&endpoint)
            .replication_diff("source", None)
            .await
            .expect_err("malformed JSON response");
        assert!(
            matches!(malformed,Error::Network(message) if message.contains("outcome is unknown"))
        );
        handle.join().expect("server thread");

        let listener = TcpListener::bind("127.0.0.1:0").expect("reserve unused port");
        let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
        drop(listener);
        let network = anonymous_admin_client_for_endpoint(&endpoint)
            .replication_diff("source", None)
            .await
            .expect_err("connection failure");
        assert!(matches!(network, Error::Network(_)));
    }

    #[tokio::test]
    async fn replication_diff_rejects_declared_and_chunked_overflow() {
        let max = MAX_REPLICATION_DIFF_RESPONSE_BYTES;
        let artifact = serde_json::json!({"name":"artifacts/diff","sizeBytes":max.to_string(),"mediaType":"application/json","sha256":"bad"});
        let (endpoint, _rx, h) = start_admin_declared_length_server("200 OK", max + 1);
        let err = anonymous_admin_client_for_endpoint(&endpoint)
            .v5_download(&artifact, "application/json", max)
            .await
            .unwrap_err();
        assert!(matches!(err,Error::General(message) if message.contains("response limit")));
        h.join().unwrap();
        let (endpoint, _rx, completion) = start_admin_chunked_overflow_server(max);
        let err = anonymous_admin_client_for_endpoint(&endpoint)
            .v5_download(&artifact, "application/json", max)
            .await
            .unwrap_err();
        assert!(matches!(err,Error::General(message) if message.contains("response limit")));
        completion.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[tokio::test]
    async fn replication_metrics_reads_typed_truth_and_redacts_credentials() {
        let body = r#"{
            "stats":{"arn:secret":{"replicated_size":30,"replicated_count":3,
                "failed":{"count":2,"size":20},"fail_stats":{"count":2,"size":20},
                "latency":{"avg":1.0,"curr":2.0,"max":3.0},
                "xfer_rate_lrg":{"avg":4.0,"curr":5.0,"peak":6.0},
                "xfer_rate_sml":{"avg":7.0,"curr":8.0,"peak":9.0},
                "bandwidth_limit_bytes_per_sec":100,
                "current_bandwidth_bytes_per_sec":50.0,
                "latency_scope":"partial_cluster","bandwidth_scope":"node_local",
                "Future":"access"}},
            "replica_size":40,"replica_count":4,"replicated_size":30,"replicated_count":3,
            "q_stat":{"curr":{"count":1,"bytes":10},"avg":{"count":1,"bytes":10},
                "max":{"count":2,"bytes":20},"last_minute":{"count":1,"bytes":10}},
            "provider_available":true,"cluster_complete":false,
            "observed_node_count":1,"expected_node_count":2,"queue_scope":"partial_cluster"
        }"#;
        let (endpoint, receiver, handle) = start_admin_test_server("200 OK", body);
        let client = admin_client_for_endpoint(&endpoint);

        let metrics = client
            .replication_metrics("source bucket")
            .await
            .expect("typed metrics");

        assert_eq!(metrics.provider_available, Some(true));
        assert_eq!(metrics.q_stat.curr.size, 10);
        assert!(metrics.stats.contains_key("arn:[REDACTED]"));
        assert_eq!(
            metrics.stats["arn:[REDACTED]"].extra["Future"],
            "[REDACTED]"
        );
        assert_eq!(
            receiver.recv().expect("request").target,
            "/rustfs/admin/v5/replicationMetrics?bucket=source%20bucket&view=DETAIL"
        );
        handle.join().expect("server thread");
    }

    #[tokio::test]
    async fn replication_metrics_decodes_captured_minio_wire_and_sanitizes_extensions() {
        let mut body: serde_json::Value = serde_json::from_str(include_str!(
            "../../core/tests/fixtures/replication_metrics_minio_v1.json"
        ))
        .expect("captured metrics fixture");
        let arn =
            "arn:minio:replication:us-east-1:00000000-0000-0000-0000-000000000000:destination";
        body["Top-access"] = serde_json::json!({"credential": "secret"});
        body["Stats"][arn]["Target-secret"] =
            serde_json::json!({"credential": "access", "nested-access": "secret"});
        let (endpoint, receiver, handle) = start_admin_owned_test_server(
            "200 OK",
            "application/json",
            serde_json::to_string(&body).expect("encoded fixture"),
        );

        let metrics = admin_client_for_endpoint(&endpoint)
            .replication_metrics("source bucket")
            .await
            .expect("captured MinIO-compatible metrics");

        let target = &metrics.stats[arn];
        assert_eq!(metrics.replicated_count, 1);
        assert_eq!(metrics.replicated_size, 20);
        assert_eq!(target.replicated_count, 1);
        assert_eq!(target.replicated_size, 20);
        assert_eq!(
            target.latency_scope,
            Some(ReplicationMetricScope::Unavailable)
        );
        assert!(metrics.extra.contains_key("Top-[REDACTED]"));
        assert!(target.extra.contains_key("Target-[REDACTED]"));
        assert_eq!(metrics.extra["Top-[REDACTED]"]["credential"], "[REDACTED]");
        assert_eq!(
            target.extra["Target-[REDACTED]"]["credential"],
            "[REDACTED]"
        );
        assert_eq!(
            target.extra["Target-[REDACTED]"]["nested-[REDACTED]"],
            "[REDACTED]"
        );
        assert_eq!(
            receiver.recv().expect("request").target,
            "/rustfs/admin/v5/replicationMetrics?bucket=source%20bucket&view=DETAIL"
        );
        handle.join().expect("server thread");
    }

    #[tokio::test]
    async fn replication_mrf_preserves_partial_and_explicit_availability() {
        let body = r#"{"Bucket":"source","Targets":[
            {"ARN":"arn:a","FailedCount":2,"FailedSize":20,"ObservationScope":"partial_cluster"}
        ],"TotalFailedCount":2,"TotalFailedSize":20,"QueuedCount":1,"QueuedSize":10,
        "PerObjectEntriesAvailable":false,"RuntimeStatsAvailable":true,
        "ClusterComplete":false,"ObservedNodeCount":1,"ExpectedNodeCount":2,
        "DurableBacklogAvailable":true,"DurableCount":3,"DurableSize":30,
        "PerTargetDurableEntriesAvailable":false}"#;
        let (endpoint, receiver, handle) = start_admin_test_server("200 OK", body);

        let mrf = anonymous_admin_client_for_endpoint(&endpoint)
            .replication_mrf("source")
            .await
            .expect("typed MRF");

        assert!(!mrf.cluster_complete);
        assert!(!mrf.per_object_entries_available);
        assert_eq!(mrf.queued_count, 1);
        assert_eq!(
            receiver.recv().expect("request").target,
            "/rustfs/admin/v5/replicationFailures?bucket=source&view=DETAIL"
        );
        handle.join().expect("server thread");
    }

    #[tokio::test]
    async fn replication_inspection_distinguishes_errors_and_rejects_bad_truth() {
        for (status, body, expected) in [
            (
                "403 Forbidden",
                r#"{"Code":"AccessDenied","Message":"denied"}"#,
                "auth",
            ),
            (
                "404 Not Found",
                r#"{"Code":"ReplicationConfigurationNotFoundError","Message":"absent"}"#,
                "not_found",
            ),
            (
                "404 Not Found",
                r#"{"message":"route absent"}"#,
                "unsupported",
            ),
        ] {
            let (endpoint, _receiver, handle) = start_admin_test_server(status, body);
            let error = anonymous_admin_client_for_endpoint(&endpoint)
                .replication_metrics("source")
                .await
                .expect_err("inspection error");
            match expected {
                "auth" => assert!(matches!(error, Error::Auth(_))),
                "not_found" => assert!(matches!(error, Error::NotFound(_))),
                "unsupported" => assert!(matches!(error, Error::UnsupportedFeature(_))),
                _ => unreachable!(),
            }
            handle.join().expect("server thread");
        }

        let (endpoint, _receiver, handle) =
            start_admin_test_server("404 Not Found", r#"{"message":"route access absent"}"#);
        let redacted = admin_client_for_endpoint(&endpoint)
            .replication_metrics("source")
            .await
            .expect_err("unsupported response");
        assert!(!redacted.to_string().contains("access"));
        assert!(redacted.to_string().contains("[REDACTED]"));
        handle.join().expect("server thread");

        let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", "not-json");
        assert!(matches!(
            anonymous_admin_client_for_endpoint(&endpoint)
                .replication_metrics("source")
                .await
                .expect_err("malformed response"),
            Error::Json(_)
        ));
        handle.join().expect("server thread");

        let inconsistent = r#"{"Bucket":"source","Targets":[{"ARN":"a","FailedCount":1,"FailedSize":1,"ObservationScope":"node_local"}],"TotalFailedCount":2,"TotalFailedSize":1,"QueuedCount":0,"QueuedSize":0,"PerObjectEntriesAvailable":false,"RuntimeStatsAvailable":true,"ClusterComplete":true,"ObservedNodeCount":1,"ExpectedNodeCount":1,"DurableBacklogAvailable":false,"DurableCount":0,"DurableSize":0,"PerTargetDurableEntriesAvailable":false}"#;
        let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", inconsistent);
        assert!(matches!(
            anonymous_admin_client_for_endpoint(&endpoint)
                .replication_mrf("source")
                .await
                .expect_err("inconsistent totals"),
            Error::General(message) if message.contains("inconsistent")
        ));
        handle.join().expect("server thread");
    }

    #[tokio::test]
    async fn replication_inspection_bounds_error_and_success_bodies() {
        let (endpoint, _receiver, handle) = start_admin_declared_length_server(
            "200 OK",
            MAX_REPLICATION_INSPECTION_RESPONSE_BYTES + 1,
        );
        let error = anonymous_admin_client_for_endpoint(&endpoint)
            .replication_metrics("source")
            .await
            .expect_err("oversized success");
        assert!(matches!(error, Error::General(message) if message.contains("response limit")));
        handle.join().expect("server thread");

        let (endpoint, _receiver, completion) =
            start_admin_chunked_overflow_server(MAX_REPLICATION_INSPECTION_RESPONSE_BYTES);
        let error = anonymous_admin_client_for_endpoint(&endpoint)
            .replication_metrics("source")
            .await
            .expect_err("oversized chunked success");
        assert!(matches!(error, Error::General(message) if message.contains("response limit")));
        completion
            .recv_timeout(Duration::from_secs(5))
            .expect("chunked overflow server should complete within its socket timeout");

        let (endpoint, _receiver, handle) = start_admin_declared_length_server(
            "403 Forbidden",
            MAX_REPLICATION_INSPECTION_RESPONSE_BYTES + 1,
        );
        let error = anonymous_admin_client_for_endpoint(&endpoint)
            .replication_mrf("source")
            .await
            .expect_err("oversized error");
        assert!(matches!(error, Error::General(message) if message.contains("response limit")));
        handle.join().expect("server thread");
    }

    #[tokio::test]
    async fn observability_routes_distinguish_permission_denial_from_unsupported() {
        for (status, expected_auth) in [("403 Forbidden", true), ("404 Not Found", false)] {
            let (endpoint, _receiver, handle) = start_admin_test_server(
                status,
                r#"{"code":"AccessDenied","message":"denied or absent"}"#,
            );
            let client = admin_client_for_endpoint(&endpoint);
            let error = client
                .scanner_status()
                .await
                .expect_err("request should fail");
            if expected_auth {
                assert!(matches!(error, Error::Auth(_)));
            } else {
                assert!(matches!(error, Error::UnsupportedFeature(_)));
            }
            handle.join().expect("server thread should finish");
        }
    }
}

mod catalog;
#[cfg(test)]
mod on_demand_migration;
