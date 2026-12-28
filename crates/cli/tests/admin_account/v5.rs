use super::{rc, rc_host_alias, start_admin_sequence_test_server};
use crate::admin_support::CapturedAdminRequest;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt};

pub(super) const AVAILABLE: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["ChangeAccountPassword","EnrollAccountMfa","ActivateAccountMfa","DisableAccountMfa","RegenerateMfaRecoveryCodes"]}"#;
const MISSING: &str = r#"{"name":"apiCapabilities","apiVersion":"v5","methods":["GetAccountMfa"]}"#;
const ENROLLMENT: &str = r#"{"secretBase32":"ABCD2345","otpauthUri":"otpauth://totp/fixture?secret=ABCD2345","qrSvg":"private-svg","qrUtf8":"private-qr","algorithm":"SHA1","digits":6,"periodSeconds":30,"expireTime":"2026-05-20T12:34:56Z"}"#;
const CODES: &str =
    r#"{"recoveryCodes":["issued-one","issued-two"],"generateTime":"2026-05-20T12:34:56Z"}"#;
const PASSWORD: &[&str] = &[
    "passwd",
    "self",
    "--current-password-from-env",
    "OLD",
    "--new-password-from-env",
    "NEW",
];
const ACTIVATE: &[&str] = &["mfa", "activate", "self", "--code-from-env", "OTP"];
const DISABLE: &[&str] = &[
    "mfa",
    "disable",
    "self",
    "--code-from-env",
    "OTP",
    "--password-from-env",
    "OLD",
];
const REGENERATE: &[&str] = &["mfa", "recovery-codes", "self", "--code-from-env", "OTP"];
const ENROLL: &[&str] = &["mfa", "enroll", "self"];

fn invoke(
    args: &[&str],
    replies: Vec<(&'static str, &'static str)>,
    expected_status: i32,
) -> (Vec<CapturedAdminRequest>, Value) {
    let dir = tempfile::tempdir().expect("private CLI configuration");
    let expected = replies.len();
    let (endpoint, receiver, handle) = start_admin_sequence_test_server(replies);
    let output = rc()
        .args(["--json", "admin", "account"])
        .args(args)
        .args(["--api-version", "v5"])
        .env("RC_CONFIG_DIR", dir.path())
        .env(
            "RC_HOST_self",
            format!(
                "{}?session_token=fixture-session",
                rc_host_alias("http://127.0.0.1:1")
            ),
        )
        .env("RC_ADMIN_ENDPOINT_self", format!("{endpoint}/control"))
        .env("OTP", "123456")
        .env("OLD", "current-fixture")
        .env("NEW", "updated-fixture")
        .output()
        .expect("account command");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    for secret in [
        "current-fixture",
        "updated-fixture",
        "123456",
        "fixture-session",
        "private-qr",
        "private-svg",
        "untrusted-response",
    ] {
        assert!(!stdout.contains(secret) && !stderr.contains(secret));
    }
    for issued in ["ABCD2345", "issued-one", "issued-two"] {
        assert!(!stderr.contains(issued));
        if expected_status != 0 || args.contains(&"--output-file") {
            assert!(!stdout.contains(issued));
        }
    }
    assert_eq!(output.status.code(), Some(expected_status));
    handle.join().expect("management responses consumed");
    let requests: Vec<_> = receiver.try_iter().collect();
    assert_eq!(requests.len(), expected);
    for request in &requests {
        let headers = request.headers.to_ascii_lowercase();
        assert!(headers.contains("authorization: aws4-hmac-sha256"));
        assert!(headers.contains("x-amz-security-token: fixture-session"));
        assert!(!request.target.contains('?'));
    }
    assert_eq!(requests[0].method, "GET");
    assert_eq!(
        requests[0].target,
        "/control/rustfs/admin/v5/apiCapabilities"
    );
    let result = if expected_status == 0 {
        serde_json::from_slice(&output.stdout).expect("account JSON")
    } else {
        Value::Null
    };
    (requests, result)
}

#[test]
fn account_v5_writes_sign_only_the_selected_management_route() {
    for (args, path, body, response) in [
        (
            PASSWORD,
            "account:changePassword",
            json!({"currentSecretKey":"current-fixture","newSecretKey":"updated-fixture"}),
            r#"{"sessionsRevoked":true}"#,
        ),
        (ENROLL, "account/mfa:enroll", json!({}), ENROLLMENT),
        (
            ACTIVATE,
            "account/mfa:activate",
            json!({"code":"123456"}),
            CODES,
        ),
        (
            DISABLE,
            "account/mfa:disable",
            json!({"code":"123456","currentSecretKey":"current-fixture"}),
            "{}",
        ),
        (
            REGENERATE,
            "account/mfa:regenerateRecoveryCodes",
            json!({"code":"123456"}),
            CODES,
        ),
    ] {
        let (requests, result) = invoke(args, vec![("200 OK", AVAILABLE), ("200 OK", response)], 0);
        let post = &requests[1];
        assert_eq!(post.method, "POST");
        assert_eq!(post.target, format!("/control/rustfs/admin/v5/{path}"));
        assert_eq!(serde_json::from_slice::<Value>(&post.body).unwrap(), body);
        match path {
            "account:changePassword" => assert_eq!(result["sessions_revoked"], true),
            "account/mfa:enroll" => {
                assert_eq!(result["secret_base32"], "ABCD2345");
                assert_eq!(result["expires_at"], "2026-05-20T12:34:56Z");
            }
            "account/mfa:disable" => assert_eq!(result["success"], true),
            _ => {
                assert_eq!(
                    result["recovery_codes"],
                    json!(["issued-one", "issued-two"])
                );
                assert_eq!(result["generated_at"], "2026-05-20T12:34:56Z");
            }
        }
    }
}

#[test]
fn account_v5_enrollment_replacement_uses_a_pair_of_proofs() {
    let mut args = ENROLL.to_vec();
    args.extend(["--code-from-env", "OTP", "--password-from-env", "OLD"]);
    let (requests, _) = invoke(
        &args,
        vec![("200 OK", AVAILABLE), ("200 OK", ENROLLMENT)],
        0,
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&requests[1].body).unwrap(),
        json!({"currentSecretKey":"current-fixture","code":"123456"})
    );
}

#[test]
fn account_v5_writes_without_the_named_capability_never_use_v3() {
    for args in [PASSWORD, ENROLL, ACTIVATE, DISABLE, REGENERATE] {
        invoke(args, vec![("200 OK", MISSING)], 7);
        invoke(
            args,
            vec![
                ("200 OK", AVAILABLE),
                ("403 Forbidden", r#"{"Message":"untrusted-response"}"#),
            ],
            4,
        );
    }
}

#[test]
fn account_v5_invalid_receipts_never_echo_or_repeat_credentials() {
    for (args, response) in [
        (PASSWORD, r#"{"sessionsRevoked":1}"#),
        (ENROLL, r#"{"secretBase32":"untrusted-response"}"#),
        (
            ACTIVATE,
            r#"{"recoveryCodes":[],"generateTime":"2026-05-20T12:34:56Z"}"#,
        ),
        (DISABLE, r#"{"unexpected":"untrusted-response"}"#),
        (
            REGENERATE,
            r#"{"recoveryCodes":["issued-one","issued-one"],"generateTime":"2026-05-20T12:34:56Z"}"#,
        ),
    ] {
        invoke(args, vec![("200 OK", AVAILABLE), ("200 OK", response)], 1);
    }
    invoke(
        PASSWORD,
        vec![("403 Forbidden", r#"{"Message":"untrusted-response"}"#)],
        4,
    );
}

#[test]
fn account_v5_private_recovery_file_is_the_only_output_for_codes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("codes");
    let mut args = REGENERATE.to_vec();
    args.extend(["--output-file", path.to_str().unwrap()]);
    invoke(&args, vec![("200 OK", AVAILABLE), ("200 OK", CODES)], 0);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "issued-one\nissued-two\n"
    );
    assert_eq!(
        fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn account_v5_rejects_partial_or_legacy_replacement_before_network_io() {
    let dir = tempfile::tempdir().unwrap();
    for flags in [
        &["--api-version", "v5", "--code-from-env", "OTP"][..],
        &["--api-version", "v5", "--password-from-env", "OLD"][..],
        &[
            "--api-version",
            "v4",
            "--code-from-env",
            "OTP",
            "--password-from-env",
            "OLD",
        ][..],
        &[
            "--api-version",
            "v3",
            "--code-from-env",
            "OTP",
            "--password-from-env",
            "OLD",
        ][..],
    ] {
        let output = rc()
            .args(["--json", "admin", "account"])
            .args(ENROLL)
            .args(flags)
            .env("RC_CONFIG_DIR", dir.path())
            .env("RC_HOST_self", rc_host_alias("http://127.0.0.1:1"))
            .env("RC_ADMIN_ENDPOINT_self", "http://127.0.0.1:1")
            .env("OTP", "123456")
            .env("OLD", "current-fixture")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
    }
}
