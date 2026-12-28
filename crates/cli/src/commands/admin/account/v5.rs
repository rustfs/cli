//! Explicit v5 selection. Nothing here retries a write or probes ServerInfo.

use super::{PasswordChangeOutput, fail};
use crate::exit_code::ExitCode;
use crate::output::Formatter;
use rc_core::{Error, Result, admin::SecretValue};
use rc_s3::AdminClient;

pub(super) async fn run<T>(
    client: &AdminClient,
    method: &'static str,
    write: impl Future<Output = Result<T>>,
) -> Result<T> {
    // The pending future is polled only after this exact method is advertised.
    // Do not include a server- or proxy-supplied response body in diagnostics.
    let advertised = client
        .get_v5_api_capabilities()
        .await
        .map_err(|e| match e {
            Error::Auth(_) => Error::Auth("Account capability discovery denied".into()),
            Error::Network(_) => Error::Network("Account capability discovery failed".into()),
            Error::NotFound(_) | Error::UnsupportedFeature(_) => {
                Error::UnsupportedFeature("Admin v5 discovery is unavailable".into())
            }
            _ => Error::General("Invalid Admin v5 capability response".into()),
        })?;
    if !advertised.methods.iter().any(|name| name == method) {
        return Err(Error::UnsupportedFeature(format!(
            "This deployment does not advertise Admin v5 {method}"
        )));
    }
    write.await
}

pub(super) async fn password(
    client: &AdminClient,
    current: &SecretValue,
    new: &SecretValue,
    formatter: &Formatter,
) -> ExitCode {
    let result = run(
        client,
        "ChangeAccountPassword",
        client.change_v5_account_password(current, new),
    )
    .await;
    let result = match result {
        Ok(result) => result,
        Err(error) => return fail(formatter, "Failed to change the password", error),
    };
    let message = if result.sessions_revoked {
        "Password updated. Session revocation completed."
    } else {
        "Password updated. Session revocation is incomplete."
    };
    if formatter.is_json() {
        // The old signing key is obsolete. Do not fetch v3 account information.
        formatter.json(&PasswordChangeOutput {
            success: true,
            access_key: None,
            sessions_revoked: result.sessions_revoked,
            message: message.to_owned(),
        });
    } else {
        formatter.println(message);
        formatter
            .println("Update the alias with `rc alias set` so future commands use the new key.");
    }
    ExitCode::Success
}
