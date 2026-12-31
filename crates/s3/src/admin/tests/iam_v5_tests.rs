use super::*;

const BINDING_CAPS: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["DetachPolicies","SearchPolicyBindings"]}"#;

const V5_RESPONSE_LIMIT: usize = 16 * 1024 * 1024;

#[tokio::test]
async fn iam_policy_entities_uses_typed_filters_and_drops_unknown_secrets() {
    let response = r#"{"policyBindings":[{"principal":"users/alice@example.com","policies":["policies/read only"],"secretKey":"server-secret"},{"principal":"groups/ops","policies":["policies/read only"]}],"sessionToken":"server-token"}"#;
    let (endpoint, receiver, handle) = start_admin_test_server("200 OK", response);
    let client = admin_client_for_endpoint(&endpoint);
    let result = client
        .policy_entities(&PolicyEntitiesQuery {
            users: vec!["alice@example.com".to_string(), "bob".to_string()],
            groups: vec!["ops".to_string()],
            policies: vec!["read only".to_string()],
        })
        .await
        .expect("policy entities request");

    let request = receiver.recv().expect("captured request");
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/rustfs/admin/v5/policyBindings:search");
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"principals":["users/alice@example.com","users/bob","groups/ops"],"policies":["policies/read only"]})
    );
    assert_eq!(result.user_mappings[0].user, "alice@example.com");
    assert_eq!(result.group_mappings[0].group, "ops");
    assert_eq!(result.policy_mappings[0].users, ["alice@example.com"]);
    assert_eq!(result.policy_mappings[0].groups, ["ops"]);
    let encoded = serde_json::to_string(&result).expect("serialize typed result");
    assert!(!encoded.contains("server-secret"));
    assert!(!encoded.contains("server-token"));
    handle.join().expect("join policy entities server");
}

#[tokio::test]
async fn iam_policy_entities_maps_route_absence_and_permission_without_echoing_body() {
    for (status, body, expected) in [
        (
            "404 Not Found",
            r#"{"Code":"NoSuchRoute","Message":"access secret leaked"}"#,
            "missing",
        ),
        (
            "405 Method Not Allowed",
            "access secret leaked",
            "unsupported",
        ),
        ("501 Not Implemented", "access secret leaked", "unsupported"),
        ("403 Forbidden", "access secret leaked", "auth"),
    ] {
        let (endpoint, _receiver, handle) = start_admin_test_server(status, body);
        let client = admin_client_for_endpoint(&endpoint);
        let error = client
            .policy_entities(&PolicyEntitiesQuery::default())
            .await
            .expect_err("request must fail");

        match expected {
            "missing" => assert!(matches!(error, Error::NotFound(_))),
            "unsupported" => assert!(matches!(error, Error::UnsupportedFeature(_))),
            "auth" => assert!(matches!(error, Error::Auth(_))),
            _ => unreachable!(),
        }
        assert!(!error.to_string().contains("access secret leaked"));
        handle.join().expect("join policy entities error server");
    }
}

#[tokio::test]
async fn iam_policy_entities_rejects_malformed_and_oversized_responses() {
    let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", "{");
    let client = admin_client_for_endpoint(&endpoint);
    let malformed = client
        .policy_entities(&PolicyEntitiesQuery::default())
        .await
        .expect_err("malformed JSON must fail");
    assert!(matches!(malformed, Error::General(_)));
    handle.join().expect("join malformed response server");

    let (endpoint, _receiver, handle) =
        start_admin_declared_length_server("200 OK", V5_RESPONSE_LIMIT + 1);
    let client = admin_client_for_endpoint(&endpoint);
    let oversized = client
        .policy_entities(&PolicyEntitiesQuery::default())
        .await
        .expect_err("oversized response must fail");
    assert!(matches!(oversized, Error::General(message) if message.contains("Admin v5 exceeded")));
    handle.join().expect("join oversized response server");
}

#[tokio::test]
async fn iam_policy_detach_sends_one_typed_target_and_normalizes_multi_policy_result() {
    let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
        (
            "200 OK",
            r#"{"policyBindings":[{"principal":"groups/ops","policies":["policies/readonly","policies/diagnostics"],"etag":"\"before\""}]}"#,
        ),
        (
            "200 OK",
            r#"{"principal":"groups/ops","policies":[],"etag":"\"after\""}"#,
        ),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    let request = PolicyDetachRequest::new(
        vec![
            "writeonly".to_string(),
            "readonly".to_string(),
            "diagnostics".to_string(),
        ],
        PolicyDetachEntity::Group,
        "ops".to_string(),
    )
    .expect("valid detach request");
    let result = client
        .detach_policies(&request)
        .await
        .expect("policy detach request");

    let lookup = receiver.recv().unwrap();
    assert_eq!(lookup.method, "POST");
    assert_eq!(lookup.target, "/rustfs/admin/v5/policyBindings:search");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&lookup.body).unwrap(),
        serde_json::json!({"principals":["groups/ops"]})
    );
    let captured = receiver.recv().unwrap();
    assert_eq!(captured.method, "POST");
    assert_eq!(captured.target, "/rustfs/admin/v5/policyBindings:detach");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&captured.body).unwrap(),
        serde_json::json!({"principal":"groups/ops","policies":["policies/diagnostics","policies/readonly","policies/writeonly"],"etag":"\"before\""})
    );
    assert_eq!(result.detached, ["diagnostics", "readonly"]);
    assert_eq!(result.unchanged, ["writeonly"]);
    assert!(result.attached.is_empty());
    assert_eq!(result.entity, PolicyDetachEntity::Group);
    assert_eq!(result.entity_name, "ops");
    handle.join().expect("join policy detach server");
}

#[tokio::test]
async fn iam_policy_detach_noop_retry_reports_every_requested_policy_unchanged() {
    let (endpoint, _receiver, handle) = start_admin_sequence_server(vec![
        ("200 OK", BINDING_CAPS),
        (
            "200 OK",
            r#"{"policyBindings":[{"principal":"users/alice","policies":[],"etag":"\"before\""}]}"#,
        ),
        (
            "200 OK",
            r#"{"principal":"users/alice","policies":[],"etag":"\"before\""}"#,
        ),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    let request = PolicyDetachRequest::new(
        vec!["readonly".to_string(), "diagnostics".to_string()],
        PolicyDetachEntity::User,
        "alice".to_string(),
    )
    .expect("valid detach request");
    let result = client
        .detach_policies(&request)
        .await
        .expect("idempotent no-op detach");

    assert!(result.detached.is_empty());
    assert_eq!(result.unchanged, ["diagnostics", "readonly"]);
    handle.join().expect("join policy detach server");
}

#[tokio::test]
async fn iam_policy_detach_classifies_missing_entity_and_access_denial() {
    for (status, body, expected) in [
        (
            "404 Not Found",
            r#"{"Code":"InvalidArgument","Message":"user not exist"}"#,
            "missing",
        ),
        (
            "403 Forbidden",
            r#"{"Code":"AccessDenied","Message":"do not echo this"}"#,
            "auth",
        ),
    ] {
        let (endpoint, _receiver, handle) =
            start_admin_sequence_server(vec![("200 OK", BINDING_CAPS), (status, body)]);
        let client = admin_client_for_endpoint(&endpoint);
        let request = PolicyDetachRequest::new(
            vec!["readonly".to_string()],
            PolicyDetachEntity::User,
            "missing".to_string(),
        )
        .expect("valid detach request");
        let error = client
            .detach_policies(&request)
            .await
            .expect_err("detach should fail");
        match expected {
            "missing" => assert!(matches!(error, Error::NotFound(_))),
            "auth" => assert!(matches!(error, Error::Auth(_))),
            _ => unreachable!(),
        }
        assert!(!error.to_string().contains("do not echo this"));
        handle.join().expect("join policy detach error server");
    }
}

#[tokio::test]
async fn bulk_access_keys_classifies_mixed_types_and_drops_secret_canaries() {
    let response = r#"{"accessKeys":[{"name":"accessKeys/svc-b","parent":"alice","provider":"builtin","kind":"SERVICE_ACCOUNT","secretKey":"must-not-survive"},{"name":"accessKeys/sts-a","parent":"alice","provider":"builtin","kind":"STS","sessionToken":"must-not-survive"}]}"#;
    let (endpoint, receiver, handle) = start_admin_test_server("200 OK", response);
    let client = admin_client_for_endpoint(&endpoint);
    let result = client
        .list_access_keys_bulk(&BulkAccessKeyQuery {
            provider: AccessKeyProvider::Builtin,
            users: vec!["alice@example.com".to_string(), "bob".to_string()],
            all: false,
            list_type: rc_core::admin::AccessKeyListType::All,
        })
        .await
        .expect("bulk access-key request");

    let request = receiver.recv().expect("captured request");
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/rustfs/admin/v5/accessKeys:search");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&request.body).unwrap(),
        serde_json::json!({"provider":"builtin","principals":["alice@example.com","bob"]})
    );
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].kind, AccessKeyKind::ServiceAccount);
    assert_eq!(result[1].kind, AccessKeyKind::Sts);
    assert!(result.iter().all(|record| {
        record.provider == AccessKeyProvider::Builtin && record.parent_user == "alice"
    }));
    let encoded = serde_json::to_string(&result).expect("serialize safe records");
    assert!(!encoded.contains("must-not-survive"));
    assert!(!encoded.contains("secretKey"));
    assert!(!encoded.contains("sessionToken"));
    handle.join().expect("join bulk access-key server");
}

#[tokio::test]
async fn bulk_access_keys_distinguishes_self_from_all_for_each_provider() {
    for provider in [
        AccessKeyProvider::Builtin,
        AccessKeyProvider::Ldap,
        AccessKeyProvider::Openid,
    ] {
        for all in [false, true] {
            let (endpoint, receiver, handle) =
                start_admin_test_server("200 OK", r#"{"accessKeys":[]}"#);
            let client = admin_client_for_endpoint(&endpoint);
            let result = client
                .list_access_keys_bulk(&BulkAccessKeyQuery {
                    provider,
                    all,
                    list_type: rc_core::admin::AccessKeyListType::ServiceAccountsOnly,
                    ..Default::default()
                })
                .await
                .expect("bulk request");

            assert!(result.is_empty());
            let request = receiver.recv().expect("captured request");
            if all {
                assert_eq!(request.method, "POST");
                assert_eq!(request.target, "/rustfs/admin/v5/accessKeys:search");
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&request.body).unwrap(),
                    serde_json::json!({"provider": provider, "principals":[]})
                );
            } else {
                assert_eq!(request.method, "GET");
                assert_eq!(
                    request.target,
                    format!("/rustfs/admin/v5/accessKeys?provider={provider}")
                );
                assert!(request.body.is_empty());
            }
            handle.join().expect("join provider route server");
        }
    }
}

#[tokio::test]
async fn iam_policy_detach_rejects_malformed_and_oversized_responses() {
    let request = PolicyDetachRequest::new(
        vec!["readonly".to_string()],
        PolicyDetachEntity::User,
        "alice".to_string(),
    )
    .expect("valid detach request");

    let (endpoint, _receiver, handle) =
        start_admin_sequence_server(vec![("200 OK", BINDING_CAPS), ("200 OK", "{")]);
    let malformed = admin_client_for_endpoint(&endpoint)
        .detach_policies(&request)
        .await
        .expect_err("malformed response must fail");
    assert!(
        matches!(malformed, Error::General(message) if message.contains("Invalid Admin API v5 response"))
    );
    handle.join().expect("join malformed detach server");

    let (endpoint, _receiver, handle) =
        start_admin_declared_length_after("200 OK", V5_RESPONSE_LIMIT + 1, Some(BINDING_CAPS));
    let oversized = admin_client_for_endpoint(&endpoint)
        .detach_policies(&request)
        .await
        .expect_err("oversized response must fail");
    assert!(matches!(oversized, Error::General(message) if message.contains("Admin v5 exceeded")));
    handle.join().expect("join oversized detach server");
}

#[tokio::test]
async fn iam_policy_detach_rejects_oversized_request_before_network_access() {
    let policies = (0..rc_core::admin::MAX_IAM_POLICY_DETACH_POLICIES)
        .map(|index| {
            format!(
                "{index:04}-{}",
                "p".repeat(rc_core::admin::MAX_IAM_POLICY_DETACH_SELECTOR_BYTES - 5)
            )
        })
        .collect();
    let request = PolicyDetachRequest::new(policies, PolicyDetachEntity::User, "alice".to_string())
        .expect("individual selectors fit their limits");
    let error = admin_client_for_endpoint("http://127.0.0.1:9")
        .detach_policies(&request)
        .await
        .expect_err("oversized request must fail locally");
    assert!(matches!(error, Error::InvalidPath(message) if message.contains("request exceeds")));
}

#[tokio::test]
async fn bulk_access_keys_distinguishes_malformed_denied_unsupported_and_oversized() {
    for (status, body, expected) in [
        ("200 OK", "{", "malformed"),
        ("403 Forbidden", "secret server body", "denied"),
        ("501 Not Implemented", "secret server body", "unsupported"),
    ] {
        let (endpoint, _receiver, handle) = start_admin_test_server(status, body);
        let client = admin_client_for_endpoint(&endpoint);
        let error = client
            .list_access_keys_bulk(&BulkAccessKeyQuery::default())
            .await
            .expect_err("bulk request should fail");
        match expected {
            "malformed" => assert!(matches!(error, Error::General(_))),
            "denied" => assert!(matches!(error, Error::Auth(_))),
            "unsupported" => assert!(matches!(error, Error::UnsupportedFeature(_))),
            _ => unreachable!(),
        }
        assert!(!error.to_string().contains("secret server body"));
        handle.join().expect("join bulk error server");
    }

    let (endpoint, _receiver, handle) =
        start_admin_declared_length_server("200 OK", V5_RESPONSE_LIMIT + 1);
    let client = admin_client_for_endpoint(&endpoint);
    let oversized = client
        .list_access_keys_bulk(&BulkAccessKeyQuery::default())
        .await
        .expect_err("oversized bulk response must fail");
    assert!(matches!(oversized, Error::General(message) if message.contains("Admin v5 exceeded")));
    handle.join().expect("join oversized bulk response server");
}

#[tokio::test]
async fn access_key_info_uses_named_resource() {
    let (endpoint, receiver, handle) = start_admin_test_server(
        "200 OK",
        r#"{"name":"accessKeys/svc-ldap","kind":"SERVICE_ACCOUNT","provider":"ldap","parent":"ldap-parent"}"#,
    );
    let client = admin_client_for_endpoint(&endpoint);
    let info = client.v5_access_key("svc-ldap").await.unwrap();
    assert_eq!(info["name"], "accessKeys/svc-ldap");
    assert_eq!(info["kind"], "SERVICE_ACCOUNT");
    assert_eq!(info["provider"], "ldap");
    assert_eq!(info["parent"], "ldap-parent");
    let request = receiver.recv().expect("captured request");
    assert_eq!(request.method, "GET");
    assert_eq!(request.target, "/rustfs/admin/v5/accessKeys/svc-ldap");
    assert!(request.body.is_empty());
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn update_service_account_binds_revision_and_patch_mask() {
    let record = r#"{"name":"serviceAccounts/service key","etag":"\"revision\""}"#;
    let (endpoint, receiver, handle) =
        start_admin_sequence_server(vec![("200 OK", record), ("200 OK", record)]);
    let client = admin_client_for_endpoint(&endpoint);

    client
        .update_service_account(
            "service key",
            rc_core::admin::UpdateServiceAccountRequest {
                new_policy: Some(r#"{"Version":"2012-10-17"}"#.to_string()),
                new_description: Some("Updated description".to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("update service account request");

    let read = receiver.recv().unwrap();
    assert_eq!(read.method, "GET");
    assert_eq!(
        read.target,
        "/rustfs/admin/v5/serviceAccounts/service%20key"
    );
    let patch = receiver.recv().unwrap();
    assert_eq!(patch.method, "PATCH");
    assert_eq!(
        patch.target,
        format!("{}?updateMask=description%2Cpolicy", read.target)
    );
    let body: serde_json::Value = serde_json::from_slice(&patch.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"name":"serviceAccounts/service key","etag":"\"revision\"","policy":{"Version":"2012-10-17"},"description":"Updated description"})
    );
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn distributed_noop_detach_still_requires_authorization() {
    let (endpoint, rx, handle) = start_admin_sequence_server(vec![
        (
            "200 OK",
            r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetUser","SetUserAccess"],"features":["USER_ACCESS_POLICIES_ONLY"]}"#,
        ),
        (
            "200 OK",
            r#"{"name":"users/alice","accessKey":"alice","accessEtag":"\"before\"","policyStatus":{"state":"AVAILABLE"},"policies":[]}"#,
        ),
        (
            "403 Forbidden",
            r#"{"error":{"status":"PERMISSION_DENIED"}}"#,
        ),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    let req = PolicyDetachRequest::new(
        vec!["readonly".to_string()],
        PolicyDetachEntity::User,
        "alice".to_string(),
    )
    .unwrap();
    let result = client.detach_policies(&req).await;
    assert!(matches!(result, Err(Error::Auth(_))));
    handle.join().unwrap();
    let sent = rx.iter().last().unwrap();
    assert_eq!(sent.target, "/rustfs/admin/v5/users/alice:setAccess");
}
