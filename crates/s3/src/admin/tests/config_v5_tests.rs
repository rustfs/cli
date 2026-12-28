use super::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const ID: &str = "identity_openid:blue+%2F";
const REQUEST_ID: &str = "47b7ff84-7c40-4a34-b3ed-1919ab699956";
const ROUTE: &str = "/management/rustfs/admin/v5/configSections/identity_openid%3Ablue%2B%252F";

fn client(endpoint: &str) -> AdminClient {
    let alias = Alias::new("test", "http://127.0.0.1:1", "access", "secret");
    AdminClient::with_management_endpoint(&alias, Some(&format!("{endpoint}/management"))).unwrap()
}

fn section() -> AdminV5ConfigSection {
    AdminV5ConfigSection {
        name: format!("configSections/{ID}"),
        etag: format!("\"{}\"", "a".repeat(64)),
        values: BTreeMap::new(),
        secret_keys: vec![],
    }
}

#[tokio::test]
async fn conditional_config_writes_sign_the_exact_body_and_bind_the_original_etag() {
    let source = section();
    for reset in [false, true] {
        let reply = AdminV5ConfigSection {
            etag: format!("\"{}\"", "b".repeat(64)),
            ..section()
        };
        let (endpoint, captured, server) = start_admin_owned_test_server(
            "200 OK",
            "application/json",
            serde_json::to_string(&reply).unwrap(),
        );
        let client = client(&endpoint);
        let receipt = if reset {
            client
                .reset_v5_config_section(&source, &["client_secret".into()], Some(REQUEST_ID))
                .await
                .unwrap()
        } else {
            client
                .update_v5_config_section(
                    &source,
                    &BTreeMap::new(),
                    &BTreeMap::from([("client_secret".into(), "fixture".into())]),
                    Some(REQUEST_ID),
                )
                .await
                .unwrap()
        };
        assert_eq!(receipt.section.etag, reply.etag);
        let req = captured.recv().unwrap();
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(body["etag"], source.etag);
        if reset {
            assert_eq!(req.method, "POST");
            assert_eq!(req.target, format!("{ROUTE}:reset"));
            assert_eq!(
                body,
                json!({"keys":["client_secret"],"etag":source.etag,"requestId":REQUEST_ID})
            );
        } else {
            assert_eq!(req.method, "PATCH");
            assert_eq!(
                req.target,
                format!("{ROUTE}?updateMask=secrets.client_secret&requestId={REQUEST_ID}")
            );
            assert_eq!(
                body,
                json!({"name":source.name,"etag":source.etag,"secrets":{"client_secret":"fixture"}})
            );
        }
        let headers = req.headers.to_ascii_lowercase();
        assert!(headers.contains("authorization: aws4-hmac-sha256"));
        assert!(headers.contains(&format!(
            "x-amz-content-sha256: {}",
            AdminClient::sha256_hash(&req.body)
        )));
        server.join().unwrap();
    }
}

#[tokio::test]
async fn configuration_reads_redact_unexpected_secrets_and_reject_mismatched_resources() {
    let (endpoint,captured,server)=start_admin_owned_test_server("200 OK","application/json",json!({
     "name":section().name,"etag":section().etag,"values":{"client_id":"public","client_secret":"private","uri":"https://user:pass@example.invalid"},"secretKeys":[]
    }).to_string());
    let response = client(&endpoint).get_v5_config_section(ID).await.unwrap();
    assert_eq!(
        response.values,
        BTreeMap::from([("client_id".into(), "public".into())])
    );
    assert_eq!(response.secret_keys, ["client_secret", "uri"]);
    assert_eq!(captured.recv().unwrap().target, ROUTE);
    server.join().unwrap();
    for (key, wrong) in [("name", "configSections/elsewhere"), ("etag", "invalid")] {
        let mut reply = serde_json::to_value(section()).unwrap();
        reply[key] = json!(wrong);
        let (endpoint, _captured, server) =
            start_admin_owned_test_server("200 OK", "application/json", reply.to_string());
        assert!(client(&endpoint).get_v5_config_section(ID).await.is_err());
        server.join().unwrap();
    }
}

#[tokio::test]
async fn configuration_rejects_unscoped_or_masked_writes_before_dispatch() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = client(&format!("http://{}", listener.local_addr().unwrap()));
    for value in ["", "***", "*REDACTED*", "•••"] {
        let secrets = BTreeMap::from([("client_secret".into(), value.to_owned())]);
        assert!(
            client
                .update_v5_config_section(&section(), &BTreeMap::new(), &secrets, None)
                .await
                .is_err()
        );
    }
    for keys in [vec![], vec!["client_id".into(), "client_id".into()]] {
        assert!(
            client
                .reset_v5_config_section(&section(), &keys, None)
                .await
                .is_err()
        );
    }
    for name in [
        "configSections/notify_webhook:test",
        "configSections/identity_openid:../../test",
    ] {
        let target = AdminV5ConfigSection {
            name: name.into(),
            ..section()
        };
        assert!(
            client
                .reset_v5_config_section(&target, &["client_id".into()], None)
                .await
                .is_err()
        );
    }
    assert!(
        client
            .reset_v5_config_section(&section(), &["client_id".into()], Some("invalid"))
            .await
            .is_err()
    );
    assert!(client.get_v5_config_section("a/b").await.is_err());
    assert!(listener.accept().is_err());
}

#[tokio::test]
async fn configuration_history_encodes_the_section_filter_and_rejects_cursor_loops() {
    let (endpoint, captured, server) = start_admin_owned_test_server(
        "200 OK",
        "application/json",
        json!({"configRevisions":[],"nextPageToken":"part +%2F"}).to_string(),
    );
    assert!(
        client(&endpoint)
            .list_v5_config_revisions(Some(ID), 1, Some("part +%2F"))
            .await
            .is_err()
    );
    assert_eq!(
        captured.recv().unwrap().target,
        "/management/rustfs/admin/v5/configRevisions?pageSize=1&filter=section%20%3D%20%22configSections%2Fidentity_openid%3Ablue%2B%252F%22&pageToken=part%20%2B%252F"
    );
    server.join().unwrap();
}
