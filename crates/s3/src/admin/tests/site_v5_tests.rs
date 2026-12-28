use super::*;

#[tokio::test]
async fn remote_target_update_names_its_field_groups() {
    use rc_core::replication::{
        BucketTarget, BucketTargetCredentials, RemoteTargetUpdateGroup as Group,
    };
    let arn = "arn:rustfs:replication::id:dest";
    for (update, mask) in [
        (None, ""),
        (
            Some([Group::Connection, Group::Sync, Group::Proxy].as_slice()),
            "credentials%2Coptions%2Csource",
        ),
        (
            Some([Group::HealthCheck, Group::Bandwidth, Group::Path].as_slice()),
            "options",
        ),
    ] {
        let mut steps = vec![];
        if update.is_some() {
            steps.push(("200 OK",r#"{"replicationTargets":[{"name":"buckets/source/replicationTargets/id","arn":"arn:rustfs:replication::id:dest","etag":"\"r1\""}]}"#));
        }
        steps.push(("200 OK",r#"{"name":"buckets/source/replicationTargets/id","arn":"arn:rustfs:replication::id:dest","etag":"\"r2\""}"#));
        let (endpoint, receiver, handle) = start_admin_sequence_server(steps);
        let target = BucketTarget {
            arn: arn.into(),
            endpoint: "dest.example".into(),
            target_bucket: "dest".into(),
            secure: true,
            credentials: Some(BucketTargetCredentials {
                access_key: "access".into(),
                secret_key: "secret".into(),
            }),
            path: "auto".into(),
            health_check_duration: 60_000_000_000,
            ..Default::default()
        };
        let result = admin_client_for_endpoint(&endpoint)
            .set_remote_target("source", target, update)
            .await
            .unwrap();
        assert_eq!(result, arn);
        if update.is_some() {
            let list = receiver.recv().unwrap();
            assert_eq!(list.method, "GET");
            assert_eq!(
                list.target,
                "/rustfs/admin/v5/buckets/source/replicationTargets"
            );
        }
        let request = receiver.recv().unwrap();
        assert!(request.headers.contains("AWS4-HMAC-SHA256"));
        let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
        if update.is_some() {
            assert_eq!(request.method, "PATCH");
            assert_eq!(
                request.target,
                format!("/rustfs/admin/v5/buckets/source/replicationTargets/id?updateMask={mask}")
            );
            assert_eq!(body["etag"], "\"r1\"");
        } else {
            assert_eq!(request.method, "POST");
            assert_eq!(
                request.target,
                "/rustfs/admin/v5/buckets/source/replicationTargets"
            );
        }
        assert_eq!(body.get("credentials").is_some(), mask != "options");
        if mask == "options" {
            assert_eq!(
                body["options"],
                serde_json::json!({"path":"auto","healthCheckDuration":"60000000000","bandwidthLimit":0})
            );
        }
        handle.join().unwrap();
    }
}

#[tokio::test]
async fn remote_target_update_without_field_groups_is_rejected() {
    // Nothing listens here: the error has to come before any request.
    let error = admin_client_for_endpoint("http://127.0.0.1:1")
        .set_remote_target("source", Default::default(), Some(&[]))
        .await
        .expect_err("an update without field groups changes nothing");
    assert!(
        error.to_string().contains("No target changes selected"),
        "{error}"
    );
}

#[tokio::test]
async fn site_replication_add_posts_scoped_credentials() {
    let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
        ("200 OK", TOPOLOGY),
        (
            "200 OK",
            r#"{"name":"operations/add","done":true,"metadata":{"state":"SUCCEEDED"}}"#,
        ),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    let mut alias = Alias::new(
        "site-a",
        "https://site-a.example:9000",
        "site-a-access",
        "site-a-secret",
    );
    alias.admin_endpoint = Some("https://admin.example:9001".into());
    let spec = PeerSiteSpec {
        name: "site-a".into(),
        endpoint: alias.endpoint.clone(),
        access_key: alias.access_key.clone(),
        secret_key: alias.secret_key.clone(),
        skip_tls_verify: false,
        ca_cert_pem: String::new(),
    };
    let result = client.v5_add_sites(&[alias], &[spec], false).await.unwrap();
    assert_eq!(result["done"], true);
    assert_eq!(
        receiver.recv().unwrap().target,
        "/rustfs/admin/v5/siteReplication"
    );
    let request = receiver.recv().unwrap();
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/rustfs/admin/v5/siteReplication:addSites");
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(
        body["sites"],
        serde_json::json!([{"displayName":"site-a","s3Endpoint":"https://site-a.example:9000","adminEndpoint":"https://admin.example:9001","credentials":{"accessKey":"site-a-access","secretKey":"site-a-secret"}}])
    );
    assert_eq!(body["etag"], "\"rev1\"");
    assert!(body["requestId"].is_string());
    handle.join().unwrap();
}

#[tokio::test]
async fn site_replication_add_rejects_non_root_admin_endpoint_path_prefix() {
    // Nothing listens here: rejection must happen locally before any HTTP call.
    let client = admin_client_for_endpoint("http://127.0.0.1:1");
    for invalid_admin in [
        "https://admin.example:9001/proxy",
        "https://admin.example:9001/proxy/",
    ] {
        let mut alias = Alias::new(
            "site-a",
            "https://site-a.example:9000",
            "site-a-access",
            "site-a-secret",
        );
        alias.admin_endpoint = Some(invalid_admin.into());
        let spec = PeerSiteSpec {
            name: "site-a".into(),
            endpoint: alias.endpoint.clone(),
            access_key: alias.access_key.clone(),
            secret_key: alias.secret_key.clone(),
            skip_tls_verify: false,
            ca_cert_pem: String::new(),
        };
        let error = client
            .v5_add_sites(&[alias], &[spec], false)
            .await
            .expect_err("non-root admin endpoint path prefix must fail");
        assert!(
            matches!(error, Error::Config(ref msg) if msg.contains("origin") && msg.contains("path prefix")),
            "unexpected error for {invalid_admin}: {error:?}"
        );
    }
}

#[tokio::test]
async fn site_replication_status_forwards_v5_filters_and_preserves_them_across_pages() {
    let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
        (
            "200 OK",
            r#"{"name":"siteReplication/status","state":"DRIFT","drift":[{"field":"buckets/my bucket","reason":"BUCKET_MISMATCH"}],"nextPageToken":"a+b"}"#,
        ),
        (
            "200 OK",
            r#"{"name":"siteReplication/status","state":"DRIFT","drift":[{"field":"policies/read+only","reason":"POLICY_MISMATCH"}]}"#,
        ),
        (
            "200 OK",
            r#"{"name":"siteReplication/status","state":"IN_SYNC","drift":[]}"#,
        ),
    ]);
    let client = admin_client_for_endpoint(&endpoint);

    let filtered = client
        .site_replication_status(&SiteStatusOptions {
            site: Some("replicationSites/west".into()),
            bucket: Some("my bucket".into()),
            policy: Some("read+only".into()),
            user: Some("alice".into()),
            group: Some("ops".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(filtered["drift"].as_array().unwrap().len(), 2);

    let legacy_booleans = client
        .site_replication_status(&SiteStatusOptions {
            buckets: true,
            users: true,
            groups: true,
            policies: true,
            metrics: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(legacy_booleans["state"], "IN_SYNC");

    let first = receiver.recv().unwrap();
    assert_eq!(first.method, "GET");
    assert_eq!(
        first.target,
        "/rustfs/admin/v5/siteReplication/status?site=replicationSites%2Fwest&bucket=my%20bucket&policy=read%2Bonly&user=alice&group=ops"
    );
    let second = receiver.recv().unwrap();
    assert_eq!(second.method, "GET");
    assert_eq!(
        second.target,
        "/rustfs/admin/v5/siteReplication/status?site=replicationSites%2Fwest&bucket=my%20bucket&policy=read%2Bonly&user=alice&group=ops&pageToken=a%2Bb"
    );
    let third = receiver.recv().unwrap();
    assert_eq!(third.method, "GET");
    assert_eq!(third.target, "/rustfs/admin/v5/siteReplication/status");
    handle.join().unwrap();

    let empty_err = admin_client_for_endpoint("http://127.0.0.1:1")
        .site_replication_status(&SiteStatusOptions {
            site: Some(String::new()),
            ..Default::default()
        })
        .await
        .expect_err("empty status filter must fail before network");
    assert!(matches!(empty_err, Error::Config(_)));
}

#[tokio::test]
async fn site_replication_info_reads_the_peer_revision() {
    let (endpoint, receiver, handle) = start_admin_test_server("200 OK", TOPOLOGY);
    let info = admin_client_for_endpoint(&endpoint)
        .site_replication_info()
        .await
        .unwrap();
    assert_eq!(info.sites[1].deployment_id(), Some("secondary"));
    assert_eq!(
        info.sites[1].endpoint(),
        Some("https://secondary.example.test")
    );
    assert_eq!(
        serde_json::to_value(&info.sites[1]).unwrap()["etag"],
        "\"site2\""
    );
    let request = receiver.recv().unwrap();
    assert_eq!(request.method, "GET");
    assert_eq!(request.target, "/rustfs/admin/v5/siteReplication");
    handle.join().unwrap();
}

#[tokio::test]
async fn site_replication_binding_distinguishes_absence_from_unsupported_route() {
    let deployment_id = "550e8400-e29b-41d4-a716-446655440000";
    let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
        ("404 Not Found", "<Error><Code>NoSuchKey</Code></Error>"),
        ("404 Not Found", ""),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    assert!(matches!(
        client.site_replication_admin_endpoint(deployment_id).await,
        Ok(None)
    ));
    assert!(matches!(
        client.site_replication_admin_endpoint(deployment_id).await,
        Err(Error::UnsupportedFeature(_))
    ));
    for _ in 0..2 {
        let captured = receiver.recv().expect("captured binding lookup");
        assert_eq!(captured.method, "GET");
        assert_eq!(
            captured.target,
            format!("/rustfs/admin/v5/siteReplication/adminEndpoint?deploymentId={deployment_id}")
        );
        assert!(
            captured
                .headers
                .to_ascii_lowercase()
                .contains("authorization: aws4-hmac-sha256 ")
        );
    }
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_registration_reports_stale_revision_without_exposing_body() {
    let (endpoint, receiver, handle) = start_admin_test_server(
        "412 Precondition Failed",
        r#"{"message":"STALE-RESPONSE-DO-NOT-PRINT"}"#,
    );
    let client = admin_client_for_endpoint(&endpoint);
    let request = SiteAdminEndpointRequest {
        data_endpoint: "https://data.example.test",
        admin_endpoint: "https://admin.example.test:9001",
        data_ca_cert_pem: "data-ca",
        admin_ca_cert_pem: "admin-ca",
        access_key: "peer-access-key",
        secret_key: "peer-secret-key",
        expected_deployment_id: "550e8400-e29b-41d4-a716-446655440000",
        expected_revision: 4,
    };
    let Err(Error::Conflict(message)) = client.register_site_admin_endpoint(&request).await else {
        panic!("a stale registration must return a conflict");
    };
    assert!(!message.contains("STALE-RESPONSE-DO-NOT-PRINT"));
    let captured = receiver.recv().expect("registration request");
    assert_eq!(captured.method, "PUT");
    assert_eq!(
        captured.target,
        "/rustfs/admin/v5/siteReplication/adminEndpoint"
    );
    let body: serde_json::Value =
        serde_json::from_slice(&captured.body).expect("registration JSON");
    assert_eq!(body["expectedRevision"], 4);
    assert_eq!(body["dataCaCertPem"], "data-ca");
    assert_eq!(body["adminCaCertPem"], "admin-ca");
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_patches_only_public_fields() {
    let (endpoint, receiver, handle) = start_admin_test_server(
        "200 OK",
        r#"{"name":"replicationSites/secondary","displayName":"secondary","s3Endpoint":"https://secondary.example.test","etag":"\"site3\""}"#,
    );
    let result = admin_client_for_endpoint(&endpoint)
        .site_replication_edit(&site_replication_resync_peer())
        .await
        .unwrap();
    assert!(result.success);
    let request = receiver.recv().unwrap();
    assert_eq!(request.method, "PATCH");
    assert_eq!(
        request.target,
        "/rustfs/admin/v5/replicationSites/secondary?updateMask=displayName%2Cs3Endpoint"
    );
    assert!(request.headers.contains("AWS4-HMAC-SHA256"));
    let body: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"name":"replicationSites/secondary","displayName":"secondary","s3Endpoint":"https://secondary.example.test","etag":"\"site2\""})
    );
    handle.join().unwrap();
}

#[tokio::test]
async fn site_replication_info_rejects_declared_success_overflow() {
    let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n",
            (16*1024*1024) + 1
        )
        .into_bytes();
    let (endpoint, handle) = start_admin_raw_response_server(response);
    let client = admin_client_for_endpoint(&endpoint);

    let error = client
        .site_replication_info()
        .await
        .expect_err("oversized declared response must fail");

    assert!(matches!(error, Error::General(_)));
    assert!(error.to_string().contains("exceeded"));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_info_rejects_chunked_success_overflow() {
    let mut response = b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n".to_vec();
    let chunk = vec![b'x'; 64 * 1024];
    for _ in 0..=(16 * 1024 * 1024) / chunk.len() {
        response.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        response.extend_from_slice(&chunk);
        response.extend_from_slice(b"\r\n");
    }
    response.extend_from_slice(b"0\r\n\r\n");
    let (endpoint, handle) = start_admin_raw_response_server(response);
    let client = admin_client_for_endpoint(&endpoint);

    let error = client
        .site_replication_info()
        .await
        .expect_err("oversized chunked response must fail");

    assert!(matches!(error, Error::General(_)));
    assert!(error.to_string().contains("exceeded"));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_rejects_chunked_error_overflow() {
    let mut response = b"HTTP/1.1 500 Internal Server Error\r\ntransfer-encoding: chunked\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n".to_vec();
    let body = vec![b'x'; rc_core::admin::MAX_SITE_REPLICATION_ERROR_RESPONSE_BYTES + 1];
    response.extend_from_slice(format!("{:x}\r\n", body.len()).as_bytes());
    response.extend_from_slice(&body);
    response.extend_from_slice(b"\r\n0\r\n\r\n");
    let (endpoint, handle) = start_admin_raw_response_server(response);
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("oversized chunked error must fail");

    assert!(matches!(error, Error::Network(_)));
    assert!(error.to_string().contains("outcome is unknown"));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_info_rejects_malformed_json() {
    let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", "{");
    let client = admin_client_for_endpoint(&endpoint);

    let error = client
        .site_replication_info()
        .await
        .expect_err("malformed JSON must fail");

    assert!(matches!(error, Error::General(_)));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_rejects_oversized_request_before_network() {
    let client = admin_client_for_endpoint("http://127.0.0.1:1");
    let mut peer = site_replication_resync_peer();
    peer.set_ca_cert_pem("x".repeat(rc_core::admin::MAX_SITE_REPLICATION_REQUEST_BYTES + 1));

    let error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("oversized request must fail before connecting");

    assert!(matches!(error, Error::Config(_)));
    assert!(error.to_string().contains("Register the verified"));
}

#[tokio::test]
async fn site_replication_edit_treats_success_false_as_failure() {
    let (endpoint, _receiver, handle) = start_admin_test_server(
        "200 OK",
        r#"{"success":false,"status":"rejected","errorDetail":"peer is invalid","apiVersion":"v1"}"#,
    );
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("success false must fail");

    assert!(matches!(error, Error::Network(_)));
    assert!(!error.to_string().contains("peer is invalid"));
    assert!(error.to_string().contains("outcome is unknown"));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_maps_typed_state_changes_to_conflict() {
    for message in [
        "site replication state changed",
        "site replication refresh state changed",
    ] {
        let body = format!(
            r#"{{"success":false,"status":"{message}","errorDetail":"","apiVersion":"v1"}}"#
        );
        let leaked: &'static str = Box::leak(body.into_boxed_str());
        let (endpoint, _receiver, handle) = start_admin_test_server("409 Conflict", leaked);
        let client = admin_client_for_endpoint(&endpoint);
        let peer = site_replication_resync_peer();

        let error = client
            .site_replication_edit(&peer)
            .await
            .expect_err("typed state change must conflict");

        assert!(matches!(error, Error::Conflict(_)));
        assert_eq!(error.exit_code(), 6);
        handle.join().expect("server thread should finish");
    }
}

#[tokio::test]
async fn site_replication_edit_maps_typed_known_pending_phrases_to_conflict() {
    for message in [
        "site replication operation pending",
        "site replication peer edit pending",
        "site replication IAM change pending",
    ] {
        let body = format!(
            r#"{{"success":false,"status":"{message}","errorDetail":"","apiVersion":"v1"}}"#
        );
        let leaked: &'static str = Box::leak(body.into_boxed_str());
        let (endpoint, _receiver, handle) = start_admin_test_server("409 Conflict", leaked);
        let client = admin_client_for_endpoint(&endpoint);
        let peer = site_replication_resync_peer();

        let error = client
            .site_replication_edit(&peer)
            .await
            .expect_err("known typed pending state must conflict");

        assert!(matches!(error, Error::Conflict(_)));
        assert_eq!(error.exit_code(), 6);
        handle.join().expect("server thread should finish");
    }
}

#[tokio::test]
async fn site_replication_edit_does_not_overclassify_arbitrary_pending_text() {
    let typed_body = r#"{"success":false,"status":"pending value is malformed","errorDetail":"","apiVersion":"v1"}"#;
    let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", typed_body);
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let typed_error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("arbitrary typed pending text must fail");

    assert!(matches!(typed_error, Error::Network(_)));
    assert!(typed_error.to_string().contains("outcome is unknown"));
    assert!(!typed_error.to_string().contains("pending value"));
    assert_eq!(typed_error.exit_code(), 3);
    handle.join().expect("server thread should finish");

    let http_body = r#"{"code":"InvalidRequest","message":"pending value is malformed"}"#;
    let (endpoint, _receiver, handle) = start_admin_test_server("400 Bad Request", http_body);
    let client = admin_client_for_endpoint(&endpoint);

    let http_error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("arbitrary HTTP pending text must fail");

    assert!(matches!(http_error, Error::General(_)));
    assert_eq!(http_error.exit_code(), 1);
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_does_not_follow_temporary_redirect() {
    let (endpoint, receiver, handle) = start_admin_test_server(
        "307 Temporary Redirect",
        r#"{"message":"do not redirect mutations"}"#,
    );
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("redirect must not be followed");

    assert!(matches!(error, Error::General(_)));
    let request = receiver.recv().expect("single captured request");
    assert_eq!(request.method, "PATCH");
    assert_eq!(
        request.target,
        "/rustfs/admin/v5/replicationSites/secondary?updateMask=displayName%2Cs3Endpoint"
    );
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_disconnect_reports_unknown_outcome_without_retry() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
    let endpoint = format!("http://{}", listener.local_addr().expect("local addr"));
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept request");
        sender
            .send(read_admin_request(&mut stream))
            .expect("send captured request");
    });
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("disconnect after PUT must be an unknown outcome");

    assert!(matches!(error, Error::Network(_)));
    assert_eq!(error.exit_code(), 3);
    assert!(error.to_string().contains("outcome is unknown"));
    assert!(error.to_string().contains("before retrying"));
    let request = receiver.recv().expect("single captured request");
    assert_eq!(request.method, "PATCH");
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_maps_pending_bad_request_to_conflict() {
    let (endpoint, _receiver, handle) = start_admin_test_server(
        "412 Precondition Failed",
        r#"{"code":"SiteReplicationOperationPending","message":"another site replication operation is pending"}"#,
    );
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("pending operation must conflict");

    assert!(matches!(error, Error::Conflict(_)));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_maps_precondition_failures_to_conflict() {
    for message in [
        "site replication state changed",
        "site replication refresh state changed",
    ] {
        let body = format!(r#"{{"code":"InvalidRequest","message":"{message}"}}"#);
        let leaked: &'static str = Box::leak(body.into_boxed_str());
        let (endpoint, _receiver, handle) =
            start_admin_test_server("412 Precondition Failed", leaked);
        let client = admin_client_for_endpoint(&endpoint);
        let peer = site_replication_resync_peer();

        let error = client
            .site_replication_edit(&peer)
            .await
            .expect_err("stale etag must conflict");

        assert!(matches!(error, Error::Conflict(_)));
        assert_eq!(error.exit_code(), 6);
        handle.join().expect("server thread should finish");
    }
}

#[tokio::test]
async fn site_replication_info_unsupported_message_names_info_operation() {
    let (endpoint, _receiver, handle) = start_admin_test_server("405 Method Not Allowed", "");
    let client = admin_client_for_endpoint(&endpoint);

    let error = client
        .site_replication_info()
        .await
        .expect_err("missing info route must be unsupported");
    let message = error.to_string();

    assert!(matches!(error, Error::UnsupportedFeature(_)));
    assert!(message.contains("Admin v5"));
    assert!(!message.contains("edit"));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_rejects_malformed_success_json() {
    let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", "{");
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("malformed JSON must fail");

    assert!(error.to_string().contains("outcome is unknown"));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_maps_method_not_allowed_to_unsupported() {
    let (endpoint, _receiver, handle) = start_admin_test_server("405 Method Not Allowed", "");
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("missing edit route must be unsupported");

    assert!(matches!(error, Error::UnsupportedFeature(_)));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_error_does_not_echo_sensitive_server_body() {
    let (endpoint, _receiver, handle) = start_admin_test_server(
        "409 Conflict",
        r#"{"code":"Conflict","message":"accessKey=DO-NOT-ECHO secret=DO-NOT-ECHO"}"#,
    );
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let error = client
        .site_replication_edit(&peer)
        .await
        .expect_err("conflict must fail");
    let message = error.to_string();

    assert!(matches!(error, Error::Conflict(_)));
    assert!(!message.contains("DO-NOT-ECHO"));
    assert!(!message.contains("accessKey"));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_edit_redacts_alias_credentials_from_typed_status() {
    let (endpoint, _receiver, handle) = start_admin_test_server(
        "200 OK",
        r#"{"success":true,"status":"updated by access using secret","errorDetail":"access secret","apiVersion":"v1"}"#,
    );
    let client = admin_client_for_endpoint(&endpoint);
    let peer = site_replication_resync_peer();

    let error = client.site_replication_edit(&peer).await.unwrap_err();
    let message = error.to_string();
    assert!(!message.contains("secret"));
    assert!(!message.contains("access"));
    handle.join().unwrap();
}

fn site_replication_resync_peer() -> SiteReplicationPeer {
    serde_json::from_str(
        r#"{
                "endpoint":"https://secondary.example.test",
                "name":"secondary",
                "deploymentID":"secondary","etag":"\"site2\"",
                "sync":"enable",
                "futurePeer":{"mode":"preserved"}
            }"#,
    )
    .expect("valid resync peer")
}

const TOPOLOGY: &str = r#"{"name":"siteReplication","enabled":true,"localSite":"replicationSites/primary","etag":"\"rev1\"","sites":[{"name":"replicationSites/primary","displayName":"primary","s3Endpoint":"https://primary.example.test","etag":"\"site1\""},{"name":"replicationSites/secondary","displayName":"secondary","s3Endpoint":"https://secondary.example.test","etag":"\"site2\""}]}"#;

fn start_repair_server(
    status: &'static str,
    body: &'static str,
) -> (
    String,
    mpsc::Receiver<CapturedAdminRequest>,
    thread::JoinHandle<()>,
) {
    if !status.is_empty() {
        return start_admin_sequence_server(vec![("200 OK", TOPOLOGY), (status, body)]);
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind server");
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        sender.send(read_admin_request(&mut stream)).unwrap();
        write!(stream,"HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{TOPOLOGY}",TOPOLOGY.len()).unwrap();
        drop(stream);
        let (mut stream, _) = listener.accept().unwrap();
        sender.send(read_admin_request(&mut stream)).unwrap();
    });
    (endpoint, receiver, handle)
}

#[tokio::test]
async fn site_replication_repair_rejects_malformed_mutation_response_without_echoing_it() {
    let (endpoint, _receiver, handle) = start_repair_server(
        "200 OK",
        r#"{"mode":"execute","credential":"MUST-NOT-ECHO"}"#,
    );
    let client = admin_client_for_endpoint(&endpoint);
    let error = client
        .v5_site_repair(Some(SITE_REPLICATION_REPAIR_ID))
        .await
        .expect_err("malformed repair response must fail");
    assert!(matches!(error, Error::Network(_)));
    assert!(error.to_string().contains("outcome is unknown"));
    assert!(!error.to_string().contains("MUST-NOT-ECHO"));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_repair_maps_stale_preflight_to_conflict() {
    let (endpoint, _receiver, handle) = start_repair_server(
        "412 Precondition Failed",
        r#"{"Code":"PreconditionFailed","Message":"token=DO-NOT-ECHO"}"#,
    );
    let client = admin_client_for_endpoint(&endpoint);
    let error = client
        .v5_site_repair(Some(SITE_REPLICATION_REPAIR_ID))
        .await
        .expect_err("stale repair preflight must fail");
    assert!(matches!(error, Error::Conflict(_)));
    assert!(!error.to_string().contains("DO-NOT-ECHO"));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_repair_capability_errors_never_echo_server_bodies() {
    for (status, expected_exit) in [
        ("500 Internal Server Error", 3),
        ("400 Bad Request", 1),
        ("403 Forbidden", 4),
    ] {
        let (endpoint, _receiver, handle) = start_admin_test_server(
            status,
            r#"{"Message":"https://user:secret@example.test token=MUST-NOT-ECHO"}"#,
        );
        let client = admin_client_for_endpoint(&endpoint);
        let error = client
            .v5_site_repair(None)
            .await
            .expect_err("capability failure must be sanitized");
        assert_eq!(error.exit_code(), expected_exit);
        assert!(!error.to_string().contains("MUST-NOT-ECHO"));
        assert!(!error.to_string().contains("user:secret"));
        handle.join().expect("server thread should finish");
    }
}

#[tokio::test]
async fn site_replication_repair_errors_have_distinct_redacted_categories() {
    for (status, body, expected_exit, expected_text) in [
        (
            "400 Bad Request",
            r#"{"Message":"execute requires a valid preflightToken"}"#,
            1,
            "request rejected",
        ),
        (
            "409 Conflict",
            r#"{"Message":"repair operation ID is already bound to a different preflight"}"#,
            6,
            "Admin v5 conflict",
        ),
        (
            "409 Conflict",
            r#"{"Message":"another site replication repair is active"}"#,
            6,
            "Admin v5 conflict",
        ),
        (
            "412 Precondition Failed",
            r#"{"Message":"site replication repair plan changed after partial execution"}"#,
            6,
            "Admin v5 conflict",
        ),
        (
            "500 Internal Server Error",
            r#"{"Message":"secret=MUST-NOT-ECHO"}"#,
            3,
            "outcome is unknown",
        ),
        (
            "403 Forbidden",
            r#"{"Message":"secret=MUST-NOT-ECHO"}"#,
            4,
            "access denied",
        ),
    ] {
        let (endpoint, _receiver, handle) = start_repair_server(status, body);
        let client = admin_client_for_endpoint(&endpoint);
        let error = client
            .v5_site_repair(Some(SITE_REPLICATION_REPAIR_ID))
            .await
            .expect_err("repair failure must remain typed");
        assert_eq!(error.exit_code(), expected_exit);
        assert!(error.to_string().contains(expected_text));
        assert!(!error.to_string().contains("MUST-NOT-ECHO"));
        handle.join().expect("server thread should finish");
    }
}

#[tokio::test]
async fn site_replication_repair_enforces_success_and_error_body_bounds() {
    let success_response = format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n",
            16*1024*1024+1
        )
        .into_bytes();
    let (endpoint, handle) = start_admin_raw_response_server(success_response);
    let client = admin_client_for_endpoint(&endpoint);
    let error = client
        .v5_operation(SITE_REPLICATION_REPAIR_ID)
        .await
        .expect_err("oversized repair success must fail");
    assert!(matches!(error, Error::General(_)));
    handle.join().expect("server thread should finish");

    let error_response = format!(
            "HTTP/1.1 500 Internal Server Error\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n",
            MAX_SITE_REPLICATION_ERROR_RESPONSE_BYTES + 1
        )
        .into_bytes();
    let (endpoint, handle) = start_admin_raw_response_server(error_response);
    let client = admin_client_for_endpoint(&endpoint);
    let error = client
        .v5_operation(SITE_REPLICATION_REPAIR_ID)
        .await
        .expect_err("oversized repair error must fail");
    assert!(matches!(error, Error::Network(_)));
    handle.join().expect("server thread should finish");
}

#[tokio::test]
async fn site_replication_repair_execute_disconnect_is_not_retried() {
    let (endpoint, receiver, handle) = start_repair_server("", "");
    let client = admin_client_for_endpoint(&endpoint);
    let error = client
        .v5_site_repair(Some(SITE_REPLICATION_REPAIR_ID))
        .await
        .expect_err("disconnected repair execute must fail");
    assert!(matches!(error, Error::Network(_)));
    assert!(error.to_string().contains("outcome is unknown"));
    let read = receiver.recv().expect("health precondition");
    assert_eq!(read.target, "/rustfs/admin/v5/siteReplication?view=HEALTH");
    let request = receiver.recv().expect("one execute request");
    assert_eq!(request.method, "POST");
    assert_eq!(request.target, "/rustfs/admin/v5/siteReplication:repair");
    assert!(request.headers.contains("AWS4-HMAC-SHA256"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&request.body).unwrap(),
        serde_json::json!({"requestId":SITE_REPLICATION_REPAIR_ID,"validateOnly":false,"sites":["replicationSites/secondary"]})
    );
    assert!(receiver.try_recv().is_err());
    handle.join().expect("server thread should finish");
}

use rc_core::admin::SiteReplicationResyncOperation as Op;
const JOB: &str = r#"{"name":"siteResyncs/job","site":"replicationSites/secondary","etag":"\"job1\"","progress":{"state":"RUNNING","completed":"1","total":"3"},"pendingBuckets":"2","runningBuckets":"1","failedBuckets":"0","canceledBuckets":"0","replicatedObjects":"1","replicatedBytes":"1024","failedObjects":"0","failedBytes":"0","buckets":[]}"#;

fn resync_response(
    op: Op,
    response: Vec<u8>,
) -> (
    String,
    mpsc::Receiver<CapturedAdminRequest>,
    thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        if !matches!(op, Op::Status) {
            let precondition = if matches!(op, Op::Start) {
                TOPOLOGY
            } else {
                JOB
            };
            let (mut stream, _) = listener.accept().unwrap();
            sender.send(read_admin_request(&mut stream)).unwrap();
            write!(stream,"HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{precondition}",precondition.len()).unwrap();
        }
        let (mut stream, _) = listener.accept().unwrap();
        sender.send(read_admin_request(&mut stream)).unwrap();
        let _ = stream.write_all(&response);
    });
    (endpoint, receiver, handle)
}

async fn resync_wire(op: Op, response: Vec<u8>) -> Result<serde_json::Value> {
    let (endpoint, receiver, handle) = resync_response(op, response);
    let selector = if matches!(op, Op::Start) {
        "secondary"
    } else {
        "job"
    };
    let result = admin_client_for_endpoint(&endpoint)
        .v5_site_resync(selector, op)
        .await;
    let got = receiver.try_iter().collect::<Vec<_>>();
    let expected: &[(&str, &str)] = match op {
        Op::Start => &[("GET", "siteReplication"), ("POST", "siteResyncs")],
        Op::Status => &[("GET", "siteResyncs/job")],
        Op::Cancel => &[
            ("GET", "siteResyncs/job"),
            ("POST", "siteResyncs/job:cancel"),
        ],
    };
    assert_eq!(got.len(), expected.len(), "{result:?}");
    for (r, (method, path)) in got.iter().zip(expected) {
        assert_eq!(&r.method, method);
        assert_eq!(r.target, format!("/rustfs/admin/v5/{path}"));
        assert!(r.headers.contains("AWS4-HMAC-SHA256"));
    }
    if op.is_mutation() {
        let body: serde_json::Value = serde_json::from_slice(&got[1].body).unwrap();
        if matches!(op, Op::Start) {
            assert_eq!(
                body,
                serde_json::json!({"site":"replicationSites/secondary"})
            );
        } else {
            assert_eq!(body, serde_json::json!({"etag":"\"job1\""}));
        }
    }
    // The client can stop reading an oversized response before the server
    // finishes writing. Let the runtime close the connection during the join.
    tokio::task::spawn_blocking(move || handle.join())
        .await
        .unwrap()
        .unwrap();
    result
}
async fn resync(op: Op, status: &str, body: &str) -> Result<serde_json::Value> {
    resync_wire(op,format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",body.len()).into_bytes()).await
}

#[tokio::test]
async fn site_replication_resync_binds_start_to_the_selected_site() {
    let result = resync(Op::Start, "200 OK", JOB).await.unwrap();
    assert_eq!(result["name"], "siteResyncs/job");
    assert_eq!(result["site"], "replicationSites/secondary");
}
#[tokio::test]
async fn site_replication_resync_status_works_with_a_fresh_client() {
    let result = resync(Op::Status, "200 OK", JOB).await.unwrap();
    assert_eq!(result["progress"]["state"], "RUNNING");
    assert_eq!(result["replicatedBytes"], "1024");
}
#[tokio::test]
async fn site_replication_resync_redacts_known_and_nested_extension_values() {
    let mut job: serde_json::Value = serde_json::from_str(JOB).unwrap();
    job["credentials"] = serde_json::json!({"secretKey":"DO-NOT-ECHO"});
    job["progress"]["sessionToken"] = "DO-NOT-ECHO".into();
    let result = resync(Op::Status, "200 OK", &job.to_string())
        .await
        .unwrap();
    assert!(!result.to_string().contains("DO-NOT-ECHO"));
}
#[tokio::test]
async fn site_replication_resync_preserves_semantics_when_credentials_match_status_values() {
    let (endpoint, _receiver, handle) = start_admin_test_server("200 OK", JOB);
    let alias = Alias::new("test", &endpoint, "RUNNING", "secondary");
    let client = shared_endpoint_admin_client(&alias).unwrap();
    let result = client.v5_site_resync("job", Op::Status).await.unwrap();
    assert_eq!(result["progress"]["state"], "RUNNING");
    assert_eq!(result["site"], "replicationSites/secondary");
    handle.join().unwrap();
}
#[tokio::test]
async fn site_replication_resync_redacts_overlapping_credentials() {
    let (endpoint, _receiver, handle) = start_admin_test_server(
        "400 Bad Request",
        r#"{"code":"access","message":"accessDEF access"}"#,
    );
    let alias = Alias::new("test", &endpoint, "access", "accessDEF");
    let error = shared_endpoint_admin_client(&alias)
        .unwrap()
        .v5_site_resync("job", Op::Status)
        .await
        .unwrap_err();
    assert!(!error.to_string().contains("DEF"));
    assert!(!error.to_string().contains("access"));
    handle.join().unwrap();
}
#[tokio::test]
async fn site_replication_resync_rejects_incomplete_success_payloads_without_echoing_them() {
    for malformed in [
        "{}",
        r#"{"name":"siteResyncs/job","secret":"DO-NOT-ECHO"}"#,
        r#"{"name":"siteResyncs/other","progress":{"state":"RUNNING"}}"#,
    ] {
        let error = resync(Op::Status, "200 OK", malformed).await.unwrap_err();
        assert!(!error.to_string().contains("DO-NOT-ECHO"));
    }
}
#[tokio::test]
async fn site_replication_resync_distinguishes_a_missing_job_from_unknown_state() {
    assert!(matches!(
        resync(Op::Status, "404 Not Found", "{}").await,
        Err(Error::NotFound(_))
    ));
    let result = resync(Op::Status, "200 OK", &JOB.replace("RUNNING", "UNKNOWN"))
        .await
        .unwrap();
    assert_eq!(result["progress"]["state"], "UNKNOWN");
}
#[tokio::test]
async fn site_replication_resync_requires_mutations_to_echo_the_selected_resource() {
    for (op, body) in [
        (
            Op::Start,
            JOB.replace("replicationSites/secondary", "replicationSites/other"),
        ),
        (
            Op::Cancel,
            JOB.replace("siteResyncs/job", "siteResyncs/other"),
        ),
    ] {
        let error = resync(op, "200 OK", &body).await.unwrap_err();
        assert!(error.to_string().contains("outcome is unknown"), "{error}");
    }
}
#[tokio::test]
async fn site_replication_resync_rejects_invalid_selector_before_network() {
    let client = admin_client_for_endpoint("http://127.0.0.1:1");
    for key in ["..", "other/job", ".", ""] {
        let error = client.v5_site_resync(key, Op::Cancel).await.unwrap_err();
        assert!(!matches!(error, Error::Network(_)));
    }
}
#[tokio::test]
async fn site_replication_resync_enforces_success_and_error_response_bounds() {
    let error = resync_wire(
        Op::Status,
        b"HTTP/1.1 200 OK\r\ncontent-length: 16777217\r\nconnection: close\r\n\r\n".to_vec(),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("exceed"), "{error}");
    let error = resync(
        Op::Cancel,
        "500 Internal Server Error",
        &"SENSITIVE".repeat(65536),
    )
    .await
    .unwrap_err();
    assert!(!error.to_string().contains("SENSITIVE"));
    assert!(error.to_string().contains("outcome is unknown"));
}
#[tokio::test]
async fn site_replication_resync_mutation_rejects_malformed_success_as_unknown() {
    let error = resync(Op::Start, "200 OK", "{not-json").await.unwrap_err();
    assert!(error.to_string().contains("outcome is unknown"), "{error}");
}
#[tokio::test]
async fn site_replication_resync_mutation_server_error_is_an_unknown_outcome() {
    for op in [Op::Start, Op::Cancel] {
        let error = resync(op, "500 Internal Server Error", "snapshot save failed")
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Network(_)));
        assert!(error.to_string().contains("outcome is unknown"));
        assert!(!error.to_string().contains("snapshot save failed"));
    }
}
#[tokio::test]
async fn site_replication_resync_does_not_follow_redirects() {
    for op in [Op::Start, Op::Cancel, Op::Status] {
        let error=resync_wire(op,b"HTTP/1.1 307 Temporary Redirect\r\nlocation: http://127.0.0.1:1/replayed\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec()).await.unwrap_err();
        assert!(error.to_string().contains("307"), "{error}");
    }
}
#[tokio::test]
async fn site_replication_resync_start_and_cancel_disconnects_have_unknown_outcomes() {
    for op in [Op::Start, Op::Cancel] {
        let error = resync_wire(op, vec![]).await.unwrap_err();
        assert!(matches!(error, Error::Network(_)));
        assert!(error.to_string().contains("outcome is unknown"));
    }
}
#[tokio::test]
async fn site_replication_resync_cancel_read_disconnect_has_unknown_outcome() {
    let error = resync_wire(
        Op::Cancel,
        b"HTTP/1.1 200 OK\r\ncontent-length: 128\r\nconnection: close\r\n\r\n{".to_vec(),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("outcome is unknown"), "{error}");
}
#[tokio::test]
async fn site_replication_resync_status_disconnect_is_retryable_network_semantics() {
    let error = resync_wire(Op::Status, vec![]).await.unwrap_err();
    assert!(matches!(error, Error::Network(_)));
    assert!(!error.to_string().contains("outcome is unknown"));
}
#[tokio::test]
async fn site_replication_resync_maps_route_and_state_errors() {
    for (status, expected) in [
        ("409 Conflict", 6),
        ("412 Precondition Failed", 6),
        ("405 Method Not Allowed", 7),
        ("404 Not Found", 5),
        ("403 Forbidden", 4),
        ("400 Bad Request", 1),
    ] {
        let error = resync(Op::Status, status, "DO-NOT-ECHO").await.unwrap_err();
        assert_eq!(error.exit_code(), expected);
        assert!(!error.to_string().contains("DO-NOT-ECHO"));
    }
}
