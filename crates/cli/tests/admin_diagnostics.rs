#![cfg(not(windows))]

mod admin_support;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use admin_support::{rc_binary, rc_host_alias, start_admin_sequence_test_server};
use jsonschema::Validator;
use serde_json::Value;

const DEVNULL_RESPONSE: &str = r#"{"kind":"client-devnull","measured":true,"aggregate_write_throughput_bytes_per_sec":131072.0,"rx_bytes":65536,"duration_secs":0.5}"#;

fn output_v3_validator() -> Validator {
    let schema_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("schemas/output_v3.json");
    let schema = std::fs::read_to_string(&schema_path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", schema_path.display()));
    let schema: Value = serde_json::from_str(&schema).expect("output v3 schema should parse");
    jsonschema::validator_for(&schema).expect("output v3 schema should compile")
}

#[test]
fn client_devnull_json_runs_one_bounded_signed_upload() {
    let config_dir = tempfile::tempdir().expect("create config dir");
    let (endpoint, receiver, handle) =
        start_admin_sequence_test_server(vec![("200 OK", DEVNULL_RESPONSE)]);

    let data = std::net::TcpListener::bind("127.0.0.1:0").expect("bind data endpoint");
    data.set_nonblocking(true).expect("set nonblocking");
    let data_endpoint = format!("http://{}", data.local_addr().expect("data address"));
    let output = Command::new(rc_binary())
        .args([
            "--json",
            "admin",
            "diagnostics",
            "client-devnull",
            "myalias",
            "--size",
            "64KiB",
            "--timeout",
            "5s",
            "--concurrency",
            "1",
            "--yes",
        ])
        .env("RC_CONFIG_DIR", config_dir.path())
        .env("RC_HOST_myalias", rc_host_alias(&data_endpoint))
        .env("RC_ADMIN_ENDPOINT_myalias", &endpoint)
        .output()
        .expect("run rc command");

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_slice(&output.stdout).expect("stdout should be JSON");
    let result = &value["data"]["operations"][0]["result"];
    assert_eq!(value["schema_version"], 3);
    assert_eq!(value["type"], "admin_operations");
    assert_eq!(result["direction"], "client-to-server");
    assert_eq!(result["measurement_scope"], "management_endpoint");
    assert_eq!(result["measures_object_bandwidth"], false);
    assert_eq!(
        data.accept().expect_err("no data requests").kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(result["requested_bytes"], 65_536);
    assert_eq!(result["received_bytes"], 65_536);
    assert_eq!(result["concurrency"], 1);
    assert!(output_v3_validator().is_valid(&value));

    let requests = (0..1)
        .map(|_| {
            receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("captured admin request")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.target.as_str())
            .collect::<Vec<_>>(),
        vec!["/rustfs/admin/media/v5/speedTest",]
    );
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].body.len(), 65_536);
    assert!(requests[0].headers.contains("content-length: 65536"));
    handle.join().expect("admin test server finished");
}
