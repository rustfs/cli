use super::*;
use serde_json::{Value, json};

const TRANSITION_JOB_ID: &str = "11111111-1111-4111-8111-111111111111";

fn transition_job_detail(prefix: &str, tier: Option<&str>, dry_run: bool) -> String {
    json!({
        "status": "running",
        "mode": "durable_job",
        "job_id": TRANSITION_JOB_ID,
        "status_endpoint": format!("/rustfs/admin/v5/transitionJobs/{TRANSITION_JOB_ID}?view=DETAIL"),
        "cancel_endpoint": format!("/rustfs/admin/v5/transitionJobs/{TRANSITION_JOB_ID}:cancel"),
        "cancel_requested": false,
        "bucket": "photos",
        "prefix": prefix,
        "tier": tier,
        "dry_run": dry_run,
        "created_at_unix_nanos": 100,
        "updated_at_unix_nanos": 200,
        "completed_at_unix_nanos": Value::Null,
        "report": {
            "bucket": "photos",
            "prefix": prefix,
            "tier": tier,
            "dry_run": dry_run,
            "lifecycle_config_found": true,
            "scanned": 0,
            "eligible": 0,
            "enqueued": 0,
            "dry_run_eligible": 0,
            "skipped_not_transition": 0,
            "skipped_tier": 0,
            "skipped_delete_marker": 0,
            "skipped_directory": 0,
            "skipped_replication": 0,
            "skipped_already_transitioned": 0,
            "skipped_already_in_flight": 0,
            "skipped_queue_full": 0,
            "skipped_queue_closed": 0,
            "skipped_queue_timeout": 0,
            "truncated_by_limit": false,
            "truncated_by_duration": false
        },
        "queue_snapshot": {},
        "failure_reason": Value::Null
    })
    .to_string()
}

#[tokio::test]
async fn transition_start_omits_unset_optional_fields_without_nulls() {
    let created = format!(r#"{{"name":"transitionJobs/{TRANSITION_JOB_ID}","etag":"\"job-1\""}}"#);
    let detail = transition_job_detail("", None, false);
    let created_static: &'static str = Box::leak(created.into_boxed_str());
    let detail_static: &'static str = Box::leak(detail.into_boxed_str());
    let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
        ("202 Accepted", created_static),
        ("200 OK", detail_static),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    let response = client
        .run_manual_transition_async(ManualTransitionRunRequest {
            bucket: "photos".into(),
            prefix: String::new(),
            tier: None,
            dry_run: false,
            max_objects: 0,
            max_duration_seconds: None,
        })
        .await
        .unwrap();
    assert_eq!(response.job_id.as_deref(), Some(TRANSITION_JOB_ID));

    let post = receiver.recv().unwrap();
    assert_eq!(post.method, "POST");
    let request_id = post
        .target
        .strip_prefix("/rustfs/admin/v5/transitionJobs?requestId=")
        .expect("requestId query param");
    assert_eq!(
        uuid::Uuid::parse_str(request_id).unwrap().get_version_num(),
        4
    );
    let body: Value = serde_json::from_slice(&post.body).unwrap();
    assert_eq!(
        body,
        json!({"bucket":"photos","mode":"ASYNC","dryRun":false})
    );
    assert!(body.get("prefix").is_none());
    assert!(body.get("maxObjects").is_none());
    assert!(body.get("tier").is_none());
    assert!(body.get("maxDurationSeconds").is_none());

    let get = receiver.recv().unwrap();
    assert_eq!(get.method, "GET");
    assert_eq!(
        get.target,
        format!("/rustfs/admin/v5/transitionJobs/{TRANSITION_JOB_ID}?view=DETAIL")
    );
    handle.join().unwrap();
}

#[tokio::test]
async fn transition_start_sends_explicit_prefix_max_objects_tier_and_duration() {
    let created = format!(r#"{{"name":"transitionJobs/{TRANSITION_JOB_ID}","etag":"\"job-1\""}}"#);
    let detail = transition_job_detail("logs/", Some("COLDTIER"), true);
    let created_static: &'static str = Box::leak(created.into_boxed_str());
    let detail_static: &'static str = Box::leak(detail.into_boxed_str());
    let (endpoint, receiver, handle) = start_admin_sequence_server(vec![
        ("202 Accepted", created_static),
        ("200 OK", detail_static),
    ]);
    let client = admin_client_for_endpoint(&endpoint);
    client
        .run_manual_transition_async(ManualTransitionRunRequest {
            bucket: "photos".into(),
            prefix: "logs/".into(),
            tier: Some("COLDTIER".into()),
            dry_run: true,
            max_objects: 25,
            max_duration_seconds: Some(30),
        })
        .await
        .unwrap();

    let post = receiver.recv().unwrap();
    let body: Value = serde_json::from_slice(&post.body).unwrap();
    assert_eq!(
        body,
        json!({
            "bucket": "photos",
            "mode": "ASYNC",
            "prefix": "logs/",
            "tier": "COLDTIER",
            "maxObjects": 25,
            "maxDurationSeconds": 30,
            "dryRun": true
        })
    );
    let _ = receiver.recv().unwrap();
    handle.join().unwrap();
}
