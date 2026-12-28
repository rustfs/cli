use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::admin_support::{rc_binary, rc_host_alias};

const ACCESS_KEY: &str = "ACCESS_KEY";
const SECRET_KEY: &str = "SECRET_KEY";
pub(super) const ALIAS: &str = "test";
const RUSTFS_BINARY_ENV: &str = "RC_REAL_RUSTFS_BINARY";

pub(super) struct Endpoints {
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

pub(super) fn with_server<T>(test: impl FnOnce(&Path, &Endpoints) -> T) -> T {
    let rustfs_binary = std::env::var_os(RUSTFS_BINARY_ENV)
        .map(PathBuf::from)
        .expect("set RC_REAL_RUSTFS_BINARY to a RustFS binary with Admin V5");
    assert!(
        rustfs_binary.is_file(),
        "{RUSTFS_BINARY_ENV} must point at a rustfs binary: {}",
        rustfs_binary.display()
    );

    let config_dir = tempfile::tempdir().expect("create rc config dir");
    let data_dir = tempfile::tempdir().expect("create rustfs data dir");
    let endpoints = loopback_endpoints();
    let _rustfs = start_rustfs(&rustfs_binary, &endpoints, data_dir.path());
    wait_for_rc_ready(config_dir.path(), &endpoints);

    test(config_dir.path(), &endpoints)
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

pub(super) fn run_rc_success(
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

pub(super) fn run_rc(config_dir: &Path, endpoints: &Endpoints, args: &[&str]) -> Output {
    Command::new(rc_binary())
        .args(args)
        .env("RC_CONFIG_DIR", config_dir)
        .env("NO_PROXY", "*")
        .env("no_proxy", "*")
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
