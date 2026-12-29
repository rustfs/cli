//! Error mapping tests and signed V5 transport coverage.
use super::parse_admin_error;
use rc_core::Error;
use reqwest::StatusCode;
/// Message for a 404 that is not one of the route's own not-found answers:
/// the whole route family is absent, so the server predates the feature.
pub const UNSUPPORTED_MESSAGE: &str = "server does not support on-demand migration";

/// Error codes the route family answers 404 with when the route itself exists.
const KNOWN_NOT_FOUND_CODES: &[&str] =
    &["NoSuchConfiguration", "NoSuchBucket", "NoSuchBackfillJob"];

/// `400` code meaning the probe could not reach the source: a network class,
/// not a usage class, because the configuration itself was accepted.
const SOURCE_UNREACHABLE_CODE: &str = "OnDemandMigrationSourceUnreachable";

/// Longest server message echoed back to the operator.
const MAX_ERROR_MESSAGE_CHARS: usize = 512;

pub(crate) fn map_on_demand_migration_error(status: StatusCode, body: &str) -> Error {
    let structured = parse_admin_error(body);
    let code = structured.as_ref().and_then(|error| error.code.clone());
    let message = structured
        .as_ref()
        .and_then(|error| error.message.clone())
        .map(|message| sanitize_message(&message))
        .filter(|message| !message.is_empty());
    let describe = |fallback: &str| {
        let mut text = format!("HTTP {}", status.as_u16());
        if let Some(code) = &code {
            text.push(' ');
            text.push_str(&sanitize_message(code));
        }
        text.push_str(": ");
        text.push_str(message.as_deref().unwrap_or(fallback));
        text
    };
    match status {
        StatusCode::BAD_REQUEST if code.as_deref() == Some(SOURCE_UNREACHABLE_CODE) => {
            Error::Network(describe("the source bucket did not answer the probe"))
        }
        StatusCode::BAD_REQUEST => Error::Config(describe("the request was rejected")),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Error::Auth(describe(
            "the admin action is not authorized or the licence denies it",
        )),
        StatusCode::NOT_FOUND
            if code
                .as_deref()
                .is_some_and(|code| KNOWN_NOT_FOUND_CODES.contains(&code)) =>
        {
            Error::NotFound(describe("not found"))
        }
        StatusCode::NOT_FOUND => Error::UnsupportedFeature(UNSUPPORTED_MESSAGE.to_string()),
        StatusCode::CONFLICT => Error::Conflict(describe("a backfill job is already running")),
        StatusCode::NOT_IMPLEMENTED => {
            Error::UnsupportedFeature(describe("the provider is not compiled into this server"))
        }
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => {
            Error::Network(describe("the server asked for a retry"))
        }
        status if status.is_server_error() => Error::Network(describe("server error")),
        _ => Error::General(describe("unexpected response")),
    }
}

/// Bound and de-control a server-authored string before it reaches a terminal.
fn sanitize_message(message: &str) -> String {
    message
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ERROR_MESSAGE_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_codes_map_to_the_documented_exit_classes() {
        let cases: &[(u16, &str, i32)] = &[
            (
                400,
                r#"{"Code":"InvalidArgument","Message":"bad endpoint"}"#,
                2,
            ),
            (
                400,
                r#"{"Code":"OnDemandMigrationDisabled","Message":"off"}"#,
                2,
            ),
            (
                400,
                r#"{"Code":"OnDemandMigrationSourceUnreachable","Message":"connect"}"#,
                3,
            ),
            (401, "", 4),
            (403, r#"{"Code":"AccessDenied","Message":"licence"}"#, 4),
            (
                404,
                r#"{"Code":"NoSuchConfiguration","Message":"unset"}"#,
                5,
            ),
            (404, r#"{"Code":"NoSuchBucket","Message":"missing"}"#, 5),
            (
                404,
                r#"{"Code":"NoSuchBackfillJob","Message":"never ran"}"#,
                5,
            ),
            (404, "", 7),
            (404, "<html>not found</html>", 7),
            (
                409,
                r#"{"Code":"OnDemandMigrationBackfillRunning","Message":"busy"}"#,
                6,
            ),
            (501, r#"{"Code":"OnDemandMigrationBackendNotCompiled"}"#, 7),
            (429, "", 3),
            (503, "", 3),
            (418, "", 1),
        ];
        for (status, body, exit_code) in cases {
            let error = map_on_demand_migration_error(StatusCode::from_u16(*status).unwrap(), body);
            assert_eq!(error.exit_code(), *exit_code, "{status} {body}");
        }
    }

    #[test]
    fn route_absence_uses_the_fixed_unsupported_message() {
        let error = map_on_demand_migration_error(StatusCode::NOT_FOUND, "");
        assert_eq!(
            error.to_string(),
            format!("Unsupported feature: {UNSUPPORTED_MESSAGE}")
        );
    }

    #[test]
    fn server_messages_are_bounded_and_de_controlled() {
        let body = format!(
            r#"{{"Code":"InvalidArgument","Message":"line\u001b[31mred\n{}"}}"#,
            "x".repeat(2000)
        );
        let text = map_on_demand_migration_error(StatusCode::BAD_REQUEST, &body).to_string();
        assert!(!text.contains('\u{1b}'));
        assert!(!text.contains('\n'));
        assert!(text.len() < 700);
        assert!(text.contains("HTTP 400 InvalidArgument"));
    }
}

#[cfg(test)]
mod transport_tests;
