#![cfg(not(windows))]

mod admin_support;
#[path = "admin_support/real_backend.rs"]
mod real_backend;

use real_backend::{ALIAS, run_rc, run_rc_success, with_server};
use serde_json::Value;

const BUCKET: &str = "rc-manual-transition-real-backend";

#[test]
#[ignore = "requires RC_REAL_RUSTFS_BINARY pointing at a rustfs binary"]
fn ilm_transition_status_wait_cancel_hits_real_rustfs_backend() {
    with_server(|config_dir, endpoints| {
        run_rc_success(
            config_dir,
            endpoints,
            &["mb", &format!("{ALIAS}/{BUCKET}")],
            "create test bucket",
        );
        let run = run_rc_success(
            config_dir,
            endpoints,
            &[
                "--json",
                "admin",
                "ilm",
                "transition",
                "run",
                ALIAS,
                BUCKET,
                "--async",
                "--max-objects",
                "1",
            ],
            "start async manual transition job",
        );
        let run_json: Value =
            serde_json::from_slice(&run.stdout).expect("run stdout should be JSON");
        assert_eq!(run_json["type"], "manual_transition_run");
        assert_eq!(run_json["data"]["state"], "accepted");
        assert_eq!(run_json["data"]["mode"], "durable_job");
        let job_id = run_json["data"]["job_id"]
            .as_str()
            .expect("async run must return job_id");
        assert!(!job_id.is_empty(), "async run must return non-empty job_id");
        let job_path = format!("/rustfs/admin/v5/transitionJobs/{job_id}");
        assert_eq!(
            run_json["data"]["status_endpoint"],
            format!("{job_path}?view=DETAIL")
        );
        assert_eq!(
            run_json["data"]["cancel_endpoint"],
            format!("{job_path}:cancel")
        );

        let status_args = [
            "--json",
            "admin",
            "ilm",
            "transition",
            "status",
            ALIAS,
            job_id,
        ];
        let status = run_rc_success(
            config_dir,
            endpoints,
            &status_args,
            "read manual transition job status",
        );
        let status_json: Value =
            serde_json::from_slice(&status.stdout).expect("status stdout should be JSON");
        assert_eq!(status_json["type"], "manual_transition_job_status");
        assert_eq!(status_json["data"]["job_id"], job_id);

        let wait = run_rc_success(
            config_dir,
            endpoints,
            &[
                "--json",
                "admin",
                "ilm",
                "transition",
                "wait",
                ALIAS,
                job_id,
                "--poll-interval-seconds",
                "1",
                "--timeout-seconds",
                "30",
            ],
            "wait for manual transition job",
        );
        let wait_json: Value =
            serde_json::from_slice(&wait.stdout).expect("wait stdout should be JSON");
        assert_eq!(wait_json["type"], "manual_transition_job_wait");
        assert_eq!(wait_json["data"]["job_id"], job_id);
        assert!(
            matches!(
                wait_json["data"]["status"].as_str(),
                Some("completed" | "partial")
            ),
            "wait should return a successful terminal state: {wait_json}"
        );

        assert!(wait_json["data"]["completed_at_unix_nanos"].is_number());

        // V5 rejects cancellation once the job has finished. Check the stored
        // job again so a conflict cannot hide a change to its terminal state.
        let cancel = run_rc(
            config_dir,
            endpoints,
            &[
                "--json",
                "admin",
                "ilm",
                "transition",
                "cancel",
                ALIAS,
                job_id,
            ],
        );
        assert_eq!(cancel.status.code(), Some(6));
        assert!(cancel.stdout.is_empty());
        let cancel_json: Value =
            serde_json::from_slice(&cancel.stderr).expect("cancel stderr should be JSON");
        assert_eq!(cancel_json["type"], "manual_transition_job_cancel");
        assert_eq!(cancel_json["status"], "error");
        assert_eq!(cancel_json["error"]["type"], "conflict");

        let after = run_rc_success(
            config_dir,
            endpoints,
            &status_args,
            "read the finished job after the cancellation conflict",
        );
        let after_json: Value =
            serde_json::from_slice(&after.stdout).expect("status stdout should be JSON");
        assert_eq!(after_json["type"], "manual_transition_job_status");
        let job = &after_json["data"];
        assert_eq!(job["job_id"], job_id);
        assert_eq!(job["status"], wait_json["data"]["status"]);
        assert_eq!(
            job["completed_at_unix_nanos"],
            wait_json["data"]["completed_at_unix_nanos"]
        );
        assert_eq!(job["cancel_requested"], false);
        assert!(
            matches!(
                job["status"].as_str(),
                Some("completed" | "partial" | "failed" | "unknown")
            ),
            "terminal cancel must not rewrite a finished job into cancelled: {after_json}"
        );
    });
}
