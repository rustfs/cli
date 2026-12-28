use super::*;

#[tokio::test]
async fn account_v5_checks_proofs_and_the_encoded_body_before_dispatch() {
    let client = admin_client_for_endpoint("http://127.0.0.1:1");
    let blank = SecretValue::new(String::new());
    let secret = SecretValue::new("test-value".into());
    let oversized = SecretValue::new("\"".repeat(8192));
    assert!(matches!(
        client.change_v5_account_password(&secret, &secret).await,
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        client.enroll_v5_account_mfa(Some((&secret, &blank))).await,
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        client.disable_v5_account_mfa(&blank, &secret).await,
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        client.activate_v5_account_mfa(&oversized).await,
        Err(Error::InvalidPath(_))
    ));
}

#[tokio::test]
async fn account_v5_lost_or_oversized_code_sets_are_indeterminate() {
    let code = SecretValue::new("proof-fixture".into());
    for (url, captured, server) in [
        start_admin_disconnect_server(),
        start_admin_declared_length_server("200 OK", MAX_ACCOUNT_RESPONSE_BYTES + 1),
    ] {
        let result = admin_client_for_endpoint(&url)
            .regenerate_v5_mfa_recovery_codes(&code)
            .await;
        assert!(matches!(
            result, Err(Error::General(ref message))
                if message.contains("outcome is unknown") && !message.contains(code.expose())
        ));
        server.join().unwrap();
        let requests: Vec<_> = captured.try_iter().collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].target,
            "/rustfs/admin/v5/account/mfa:regenerateRecoveryCodes"
        );
        assert!(requests[0].headers.to_ascii_lowercase().contains(&format!(
            "x-amz-content-sha256: {}",
            AdminClient::sha256_hash(&requests[0].body)
        )));
    }
}

#[tokio::test]
async fn account_v5_distinguishes_incomplete_cleanup_from_an_empty_receipt() {
    let current = SecretValue::new("test-current".into());
    let new = SecretValue::new("test-updated".into());
    for (body, valid) in [
        (
            r#"{"sessionsRevoked":false,"propagationState":"NOT_CONFIGURED"}"#,
            true,
        ),
        ("{}", false),
        ("[true,null]", false),
        (r#"{"sessionsRevoked":true,"secret":"test-updated"}"#, false),
    ] {
        let (url, captured, server) =
            start_admin_owned_test_server("200 OK", "application/json", body.to_owned());
        let result = admin_client_for_endpoint(&url)
            .change_v5_account_password(&current, &new)
            .await;
        server.join().unwrap();
        assert_eq!(
            captured.recv().unwrap().target,
            "/rustfs/admin/v5/account:changePassword"
        );
        if valid {
            let receipt = result.unwrap();
            assert!(!receipt.sessions_revoked);
            assert_eq!(receipt.propagation_state.as_deref(), Some("NOT_CONFIGURED"));
        } else {
            assert!(matches!(result, Err(Error::General(ref msg)) if !msg.contains(new.expose())));
        }
    }
}
