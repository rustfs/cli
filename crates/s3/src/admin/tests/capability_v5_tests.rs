use super::*;

const ROUTE: &str = "/rustfs/admin/v5/apiCapabilities";
const EMPTY: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":[]}"#;
const IAM: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["SearchPolicyBindings","DetachPolicies","SearchAccessKeys"]}"#;
const DIAGNOSTICS: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetDataUsage","GetStorage","GetHealthReport","GetClusterSnapshot","ListExtensions","CreateInspectionArchive"]}"#;

fn assert_probe(request: CapturedAdminRequest) {
    assert_eq!(request.method, "GET");
    assert_eq!(request.target, ROUTE);
    assert!(request.body.is_empty());
    assert!(
        request
            .headers
            .to_ascii_lowercase()
            .contains("authorization: aws4-hmac-sha256")
    );
}

fn assert_entries(report: &CapabilityReport, names: &[&str]) {
    assert_eq!(report.runtime_path, ROUTE);
    assert!(report.server_version.is_none());
    assert!(report.extensions.is_empty());
    assert!(report.cluster.summary.is_none());
    assert_eq!(report.capabilities.len(), names.len());
    for name in names {
        assert!(
            report.capabilities.iter().any(|entry| entry.name == *name
                && entry.availability == CapabilityAvailability::Available
                && entry.reason.is_none()),
            "expected {name}"
        );
    }
}

async fn discover(document: &'static str) -> CapabilityReport {
    let (endpoint, receiver, handle) = start_admin_test_server("200 OK", document);
    let report = admin_client_for_endpoint(&endpoint)
        .discover_capabilities(false)
        .await
        .unwrap();
    assert_probe(receiver.recv().unwrap());
    handle.join().unwrap();
    report
}

#[tokio::test]
async fn capability_discovery_maps_only_advertised_diagnostics() {
    let report = discover(DIAGNOSTICS).await;
    assert_entries(
        &report,
        &[
            "admin.data-usage",
            DiagnosticCapability::DriveObservations.name(),
            DiagnosticCapability::HealthSnapshot.name(),
            DiagnosticCapability::ClusterSnapshot.name(),
            DiagnosticCapability::ExtensionsCatalog.name(),
            DiagnosticCapability::InspectArchive.name(),
        ],
    );
    assert_eq!(
        report.cluster_snapshot_path,
        "/rustfs/admin/v5/clusterSnapshot"
    );
    assert_eq!(report.extensions_path, "/rustfs/admin/v5/extensions");
}

#[tokio::test]
async fn unknown_methods_do_not_infer_support_from_versions() {
    assert_entries(&discover(r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["FutureMethod"],"serverVersion":"1.0.0-rc.1"}"#).await,&[]);
}

#[tokio::test]
async fn a_beta_version_does_not_enable_unadvertised_operations() {
    for response in [
        r#"{"name":"apiCapabilities","apiVersion":"v5","methods":[],"serverVersion":"1.0.0-beta.10"}"#,
        r#"{"name":"apiCapabilities","apiVersion":"v5","methods":[],"serverVersion":"1.0.0-beta.100"}"#,
    ] {
        assert_entries(&discover(response).await, &[]);
    }
}

#[tokio::test]
async fn capability_discovery_keeps_management_prefix_and_does_not_probe_data() {
    let (endpoint, receiver, handle) = start_admin_test_server("200 OK", EMPTY);
    let alias = Alias::new("test", "http://127.0.0.1:1", "access", "secret");
    let client =
        AdminClient::with_management_endpoint(&alias, Some(&format!("{endpoint}/admin"))).unwrap();
    assert_entries(&client.discover_capabilities(false).await.unwrap(), &[]);
    let request = receiver.recv().unwrap();
    assert_eq!(request.method, "GET");
    assert_eq!(request.target, format!("/admin{ROUTE}"));
    handle.join().unwrap();
}

#[tokio::test]
async fn iam_support_requires_advertised_operations() {
    assert_entries(
        &discover(IAM).await,
        &[
            IAM_POLICY_ENTITIES_CAPABILITY,
            IAM_POLICY_DETACH_CAPABILITY,
            IAM_ACCESS_KEYS_BULK_CAPABILITY,
            IAM_ACCESS_KEYS_BULK_LDAP_CAPABILITY,
            IAM_ACCESS_KEYS_BULK_OPENID_CAPABILITY,
        ],
    );
}

#[tokio::test]
async fn discovery_does_not_infer_detach_from_a_read_method() {
    assert_entries(&discover(r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["SearchPolicyBindings","SearchPolicyBindings"],"features":["DetachPolicies"]}"#).await,&[IAM_POLICY_ENTITIES_CAPABILITY]);
}

#[tokio::test]
async fn capability_discovery_rechecks_revocations_with_or_without_refresh() {
    let (endpoint, requests, server) = start_admin_sequence_server(vec![
        ("200 OK", IAM),
        ("200 OK", EMPTY),
        ("200 OK", DIAGNOSTICS),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    for (refresh, expected) in [(false, 5), (false, 0), (true, 6)] {
        let report = client.discover_capabilities(refresh).await.unwrap();
        assert_eq!(report.capabilities.len(), expected);
        assert_probe(requests.recv().unwrap());
    }
    server.join().unwrap();
}

#[tokio::test]
async fn a_new_deployment_at_the_same_address_never_inherits_prior_grants() {
    let (endpoint, requests, server) = start_admin_sequence_server(vec![
        ("200 OK", IAM),
        ("403 Forbidden", "{}"),
        ("200 OK", EMPTY),
    ]);
    let old = admin_client_for_endpoint(&endpoint);
    assert_eq!(
        old.discover_capabilities(false)
            .await
            .unwrap()
            .capabilities
            .len(),
        5
    );
    let current = admin_client_for_endpoint(&endpoint);
    assert!(matches!(
        current.discover_capabilities(false).await,
        Err(Error::Auth(_))
    ));
    assert_entries(&current.discover_capabilities(false).await.unwrap(), &[]);
    for _ in 0..3 {
        assert_probe(requests.recv().unwrap());
    }
    server.join().unwrap();
}

#[tokio::test]
async fn tls_contexts_cannot_share_discovery_results() {
    let (endpoint, requests, server) = start_admin_sequence_server(vec![
        ("200 OK", IAM),
        ("200 OK", EMPTY),
        ("200 OK", DIAGNOSTICS),
        ("200 OK", EMPTY),
    ]);
    for (insecure, refresh, expected) in [
        (false, false, 5),
        (true, false, 0),
        (true, true, 6),
        (false, false, 0),
    ] {
        let mut alias = Alias::new("test", &endpoint, "access", "secret");
        alias.insecure = insecure;
        let client = shared_endpoint_admin_client(&alias).unwrap();
        assert_eq!(
            client
                .discover_capabilities(refresh)
                .await
                .unwrap()
                .capabilities
                .len(),
            expected
        );
        assert_probe(requests.recv().unwrap());
    }
    server.join().unwrap();
}

async fn rejected(status: &'static str, body: &'static str) -> Error {
    let (endpoint, requests, server) = start_admin_test_server(status, body);
    let error = admin_client_for_endpoint(&endpoint)
        .discover_capabilities(false)
        .await
        .unwrap_err();
    assert_probe(requests.recv().unwrap());
    server.join().unwrap();
    error
}

#[tokio::test]
async fn capability_discovery_404_takes_precedence_over_not_implemented_body() {
    assert!(matches!(
        rejected("404 Not Found", r#"{"code":"NotImplemented"}"#).await,
        Error::NotFound(_)
    ));
}

#[tokio::test]
async fn capability_discovery_rejects_oversized_v5_json() {
    let (endpoint, requests, server) =
        start_admin_declared_length_server("200 OK", MAX_DIAGNOSTIC_RESPONSE_BYTES + 1);
    let error = admin_client_for_endpoint(&endpoint)
        .discover_capabilities(false)
        .await
        .unwrap_err();
    assert!(matches!(error,Error::General(message) if message.contains("exceeded")));
    assert_probe(requests.recv().unwrap());
    server.join().unwrap();
}

#[tokio::test]
async fn a_501_is_an_error_not_a_guessed_capability_report() {
    assert!(matches!(
        rejected("501 Not Implemented", "{}").await,
        Error::UnsupportedFeature(_)
    ));
}

#[tokio::test]
async fn discovery_propagates_permission_denial() {
    for status in ["401 Unauthorized", "403 Forbidden"] {
        assert!(matches!(
            rejected(status, r#"{"error":{"status":"PERMISSION_DENIED"}}"#).await,
            Error::Auth(_)
        ));
    }
}

#[tokio::test]
async fn capability_discovery_maps_rustfs_missing_credentials_to_auth() {
    let (endpoint, requests, server) = start_admin_test_server(
        "400 Bad Request",
        "<Error><Code>InvalidRequest</Code><Message>get cred failed</Message></Error>",
    );
    let client = anonymous_admin_client_for_endpoint(&endpoint);
    assert!(matches!(
        client.discover_capabilities(false).await,
        Err(Error::Auth(_))
    ));
    assert_eq!(requests.recv().unwrap().target, ROUTE);
    server.join().unwrap();
}

#[tokio::test]
async fn discovery_rejects_malformed_or_wrong_resource_documents() {
    for body in [
        "{",
        r#"{"summary":{}}"#,
        r#"{"name":"apiCapabilities","apiVersion":"v5","methods":null}"#,
    ] {
        assert!(matches!(rejected("200 OK", body).await, Error::Json(_)));
    }
    for body in [
        r#"{"name":"other","apiVersion":"v5","methods":[]}"#,
        r#"{"name":"apiCapabilities","apiVersion":"v4","methods":[]}"#,
    ] {
        assert!(matches!(rejected("200 OK", body).await, Error::General(_)));
    }
}

#[tokio::test]
async fn discovery_uses_the_current_credential_even_at_the_same_endpoint() {
    let (endpoint, requests, server) = start_admin_sequence_server(vec![
        ("200 OK", IAM),
        ("200 OK", EMPTY),
        ("200 OK", DIAGNOSTICS),
    ]);
    for (key, secret, count) in [
        ("first", "secret-one", 5),
        ("second", "secret-two", 0),
        ("first", "secret-three", 6),
    ] {
        let alias = Alias::new("test", &endpoint, key, secret);
        let client = shared_endpoint_admin_client(&alias).unwrap();
        let report = client.discover_capabilities(false).await.unwrap();
        assert_eq!(report.capabilities.len(), count);
        let request = requests.recv().unwrap();
        assert!(request.headers.contains(&format!("Credential={key}/")));
        assert!(!request.headers.contains(secret));
        assert_probe(request);
    }
    server.join().unwrap();
}
