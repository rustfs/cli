#![cfg(not(windows))]

mod admin_support;

use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use admin_support::{rc_binary, rc_host_alias};
use serde_json::Value;

const ACCESS_KEY: &str = "ACCESS_KEY";
const SECRET_KEY: &str = "SECRET_KEY";
const ALIAS: &str = "realilm";
const BUCKET: &str = "rc-manual-transition-real-backend";
const RUSTFS_BINARY_ENV: &str = "RC_REAL_RUSTFS_BINARY";

struct Endpoints {
    s3: SocketAddr,
    admin: SocketAddr,
}

struct RustfsProcess {
    child: Child,
}

impl Drop for RustfsProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "requires RC_REAL_RUSTFS_BINARY pointing at a rustfs binary"]
fn ilm_transition_status_wait_cancel_hits_real_rustfs_backend() {
    let Some(rustfs_binary) = std::env::var_os(RUSTFS_BINARY_ENV).map(PathBuf::from) else {
        eprintln!("skipping real backend ILM transition CLI e2e; set {RUSTFS_BINARY_ENV}");
        return;
    };
    assert!(
        rustfs_binary.is_file(),
        "{RUSTFS_BINARY_ENV} must point at a rustfs binary: {}",
        rustfs_binary.display()
    );

    let config_dir = tempfile::tempdir().expect("create rc config dir");
    let data_dir = tempfile::tempdir().expect("create rustfs data dir");
    let endpoints = loopback_endpoints();
    let mut rustfs = start_rustfs(&rustfs_binary, &endpoints, data_dir.path());
    wait_for_rc_ready(config_dir.path(), &endpoints);

    run_rc_success(
        config_dir.path(),
        &endpoints,
        &["mb", &format!("{ALIAS}/{BUCKET}")],
        "create test bucket",
    );
    let run = run_rc_success(
        config_dir.path(),
        &endpoints,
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
    let run_json: Value = serde_json::from_slice(&run.stdout).expect("run stdout should be JSON");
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
        config_dir.path(),
        &endpoints,
        &status_args,
        "read manual transition job status",
    );
    let status_json: Value =
        serde_json::from_slice(&status.stdout).expect("status stdout should be JSON");
    assert_eq!(status_json["type"], "manual_transition_job_status");
    assert_eq!(status_json["data"]["job_id"], job_id);

    let wait = run_rc_success(
        config_dir.path(),
        &endpoints,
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
        config_dir.path(),
        &endpoints,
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
        config_dir.path(),
        &endpoints,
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

    let _ = rustfs.child.kill();
}

fn start_rustfs(binary: &Path, endpoints: &Endpoints, data_dir: &Path) -> RustfsProcess {
    let child = Command::new(binary)
        .args([
            "--address",
            &endpoints.s3.to_string(),
            "--access-key",
            ACCESS_KEY,
            "--secret-key",
            SECRET_KEY,
            data_dir
                .to_str()
                .expect("temp data dir path should be UTF-8"),
        ])
        .env("RUSTFS_CONSOLE_ADDRESS", endpoints.admin.to_string())
        .env("RUSTFS_ADMIN_LEGACY_ON_S3", "false")
        .env("RUSTFS_CONSOLE_ENABLE", "false")
        .env("RUSTFS_SCANNER_ENABLED", "false")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start rustfs process");
    RustfsProcess { child }
}

fn wait_for_rc_ready(config_dir: &Path, endpoints: &Endpoints) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let output = run_rc(config_dir, endpoints, &["ls", ALIAS]);
        if output.status.success() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "rustfs backend did not become ready: stdout={}, stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        thread::sleep(Duration::from_millis(250));
    }
}

fn run_rc_success(
    config_dir: &Path,
    endpoints: &Endpoints,
    args: &[&str],
    context: &str,
) -> Output {
    let output = run_rc(config_dir, endpoints, args);
    assert!(
        output.status.success(),
        "{context} failed: status={:?}, stdout={}, stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn run_rc(config_dir: &Path, endpoints: &Endpoints, args: &[&str]) -> Output {
    Command::new(rc_binary())
        .args(args)
        .env("RC_CONFIG_DIR", config_dir)
        .env(
            format!("RC_HOST_{ALIAS}"),
            rc_host_alias(&format!("http://{}", endpoints.s3)),
        )
        .env(
            format!("RC_ADMIN_ENDPOINT_{ALIAS}"),
            format!("http://{}", endpoints.admin),
        )
        .output()
        .expect("run rc command")
}

fn loopback_endpoints() -> Endpoints {
    // Keep both reservations alive until the OS has assigned distinct ports.
    let s3 = TcpListener::bind("127.0.0.1:0").expect("reserve S3 port");
    let admin = TcpListener::bind("127.0.0.1:0").expect("reserve admin port");
    Endpoints {
        s3: s3.local_addr().expect("read S3 address"),
        admin: admin.local_addr().expect("read admin address"),
    }
}
