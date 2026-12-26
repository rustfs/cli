use super::*;
use serde_json::{Value, json};

const ID: &str = "组+ops%2F:disable";
const RESOURCE: &str = "groups/组+ops%2F:disable";
const TARGET: &str = "/proxy/rustfs/admin/v5/groups/%E7%BB%84%2Bops%252F%3Adisable";
const ETAG: &str = r#""opaque:+/v1=""#;

fn client_at(endpoint: &str) -> AdminClient {
    let alias = Alias::new("test", "http://127.0.0.1:1", "access", "secret");
    AdminClient::with_management_endpoint(&alias, Some(&format!("{endpoint}/proxy"))).unwrap()
}

fn details() -> Value {
    json!({"name": RESOURCE, "status": "DISABLED", "members": ["users/alice"],
        "memberCount": "1", "policies": ["policies/read"], "etag": ETAG})
}

#[tokio::test]
async fn get_v5_group_reads_a_single_segment_with_or_without_a_revision() {
    for etag in [Some(ETAG), None] {
        let mut response = details();
        if etag.is_none() {
            response.as_object_mut().unwrap().remove("etag");
        }
        let (endpoint, requests, server) =
            start_admin_owned_test_server("200 OK", "application/json", response.to_string());
        let group = client_at(&endpoint).get_v5_group(ID).await.unwrap();
        assert_eq!(group.name, RESOURCE);
        assert_eq!(group.status, "DISABLED");
        assert_eq!(group.members, ["users/alice"]);
        assert_eq!(group.member_count, "1");
        assert_eq!(group.policies, ["policies/read"]);
        assert_eq!(group.etag.as_deref(), etag);
        let request = requests.recv().unwrap();
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, TARGET);
        assert!(request.body.is_empty());
        assert!(
            request
                .headers
                .to_lowercase()
                .contains("authorization: aws4-hmac-sha256")
        );
        server.join().unwrap();
    }
}

#[tokio::test]
async fn get_v5_group_rejects_unusable_details() {
    for (key, value) in [
        ("name", json!("groups/other")),
        ("status", json!("UNKNOWN")),
        ("members", json!(["groups/team"])),
        ("memberCount", json!("2")),
        ("policies", json!(["users/read"])),
        ("etag", json!("unquoted")),
    ] {
        let mut response = details();
        response[key] = value;
        let (endpoint, _requests, server) =
            start_admin_owned_test_server("200 OK", "application/json", response.to_string());
        assert!(
            client_at(&endpoint).get_v5_group(ID).await.is_err(),
            "{key}"
        );
        server.join().unwrap();
    }
}

#[tokio::test]
async fn v5_group_actions_preserve_the_opaque_etag_and_add_only_a_literal_verb() {
    for (verb, status) in [
        (":addMembers", "DISABLED"),
        (":removeMembers", "DISABLED"),
        (":enable", "ENABLED"),
        (":disable", "DISABLED"),
    ] {
        let (endpoint, requests, server) = start_admin_owned_test_server(
            "200 OK",
            "application/json",
            json!({"name": RESOURCE, "status": status}).to_string(),
        );
        let client = client_at(&endpoint);
        let members = ["users/a+b".to_string()];
        let result = match verb {
            ":addMembers" => client.add_v5_group_members(ID, &members, ETAG).await,
            ":removeMembers" => client.remove_v5_group_members(ID, &members, ETAG).await,
            ":enable" => client.enable_v5_group(ID, ETAG).await,
            ":disable" => client.disable_v5_group(ID, ETAG).await,
            _ => unreachable!(),
        }
        .unwrap();
        assert_eq!(result.name, RESOURCE);
        assert_eq!(result.status, status);
        let request = requests.recv().unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, format!("{TARGET}{verb}"));
        let expected = if verb.ends_with("Members") {
            json!({"etag": ETAG, "members": members})
        } else {
            json!({"etag": ETAG})
        };
        assert_eq!(
            serde_json::from_slice::<Value>(&request.body).unwrap(),
            expected
        );
        let headers = request.headers.to_lowercase();
        assert!(headers.contains("authorization: aws4-hmac-sha256"));
        assert!(headers.contains(&format!(
            "x-amz-content-sha256: {}",
            AdminClient::sha256_hash(&request.body)
        )));
        server.join().unwrap();
    }
}

#[tokio::test]
async fn v5_group_paths_accept_255_utf8_bytes_and_reject_256_without_sending() {
    async fn call(client: &AdminClient, id: &str, action: &str) -> Result<()> {
        let members = ["users/alice".to_owned()];
        match action {
            "" => client.get_v5_group(id).await.map(drop),
            ":addMembers" => client
                .add_v5_group_members(id, &members, ETAG)
                .await
                .map(drop),
            ":removeMembers" => client
                .remove_v5_group_members(id, &members, ETAG)
                .await
                .map(drop),
            ":enable" => client.enable_v5_group(id, ETAG).await.map(drop),
            ":disable" => client.disable_v5_group(id, ETAG).await.map(drop),
            _ => unreachable!(),
        }
    }
    let id = "组".repeat(85);
    let oversized = format!("{id}a");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let reject = client_at(&format!("http://{}", listener.local_addr().unwrap()));
    for action in ["", ":addMembers", ":removeMembers", ":enable", ":disable"] {
        let mut response = if action.is_empty() {
            details()
        } else {
            json!({})
        };
        response["name"] = json!(format!("groups/{id}"));
        response["status"] = json!(if action == ":disable" {
            "DISABLED"
        } else {
            "ENABLED"
        });
        let (endpoint, requests, server) =
            start_admin_owned_test_server("200 OK", "application/json", response.to_string());
        call(&client_at(&endpoint), &id, action).await.unwrap();
        assert_eq!(
            requests.recv().unwrap().target,
            format!(
                "/proxy/rustfs/admin/v5/groups/{}{action}",
                "%E7%BB%84".repeat(85)
            )
        );
        server.join().unwrap();
        let result =
            tokio::time::timeout(Duration::from_secs(1), call(&reject, &oversized, action)).await;
        assert!(
            matches!(result, Ok(Err(Error::InvalidPath(_)))),
            "action {action:?}: {result:?}"
        );
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn v5_group_actions_require_a_revision_and_direct_nonempty_members() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = client_at(&format!("http://{}", listener.local_addr().unwrap()));
    tokio::time::timeout(Duration::from_secs(2), async {
        for tag in ["", "unquoted", r#""""#, r#""a"b""#] {
            assert!(matches!(
                client.enable_v5_group(ID, tag).await,
                Err(Error::InvalidPath(_))
            ));
        }
        for members in [
            vec![],
            vec!["users/..".into()],
            vec!["groups/team".into()],
            vec![format!("users/{}", "é".repeat(128))],
        ] {
            assert!(matches!(
                client.add_v5_group_members(ID, &members, ETAG).await,
                Err(Error::InvalidPath(_))
            ));
            assert!(matches!(
                client.remove_v5_group_members(ID, &members, ETAG).await,
                Err(Error::InvalidPath(_))
            ));
        }
        for id in ["", ".", "..", "groups/ops", "a\\b"] {
            assert!(matches!(
                client.get_v5_group(id).await,
                Err(Error::InvalidPath(_))
            ));
            assert!(matches!(
                client.disable_v5_group(id, ETAG).await,
                Err(Error::InvalidPath(_))
            ));
        }
    })
    .await
    .unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test]
async fn v5_group_actions_do_not_refresh_or_retry_a_stale_or_denied_write() {
    for (status, reply) in [
        ("403 Forbidden", "sensitive"),
        ("405 Method Not Allowed", "sensitive"),
        ("409 Conflict", r#"{"error":{"status":"ABORTED"}}"#),
        ("501 Not Implemented", "sensitive"),
        ("200 OK", r#"{"name":"groups/ops","status":"DISABLED"}"#),
        ("200 OK", r#"{"name":"groups/wrong","status":"ENABLED"}"#),
    ] {
        let (endpoint, requests, server) = start_admin_test_server(status, reply);
        let error = client_at(&endpoint)
            .enable_v5_group("ops", ETAG)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("sensitive"));
        match status {
            "403 Forbidden" => assert!(matches!(error, Error::Auth(_))),
            "405 Method Not Allowed" | "501 Not Implemented" => {
                assert!(matches!(error, Error::UnsupportedFeature(_)))
            }
            "409 Conflict" => {
                assert!(matches!(error,Error::Conflict(message) if message.contains("etag")))
            }
            _ => assert!(
                matches!(error,Error::General(message) if message.contains("outcome is unknown"))
            ),
        }
        assert_eq!(
            requests.recv().unwrap().target,
            "/proxy/rustfs/admin/v5/groups/ops:enable"
        );
        server.join().unwrap();
    }
}

#[tokio::test]
async fn get_v5_group_distinguishes_access_absence_and_unsupported_routes() {
    for status in [
        "403 Forbidden",
        "404 Not Found",
        "405 Method Not Allowed",
        "501 Not Implemented",
    ] {
        let (endpoint, _requests, server) = start_admin_test_server(status, "sensitive");
        let error = client_at(&endpoint).get_v5_group("ops").await.unwrap_err();
        match status {
            "403 Forbidden" => assert!(matches!(error, Error::Auth(_))),
            "404 Not Found" => assert!(matches!(error, Error::NotFound(_))),
            _ => assert!(matches!(error, Error::UnsupportedFeature(_))),
        }
        assert!(!error.to_string().contains("sensitive"));
        server.join().unwrap();
    }
}
