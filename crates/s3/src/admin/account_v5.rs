//! Signed, single-attempt account mutations. Discovery belongs to the caller.

use super::{
    AdminClient, MAX_ACCOUNT_RESPONSE_BYTES, SensitiveRequestBody, read_bounded_response_body,
};
use bytes::Bytes;
use rc_core::{
    Error, Result,
    admin::{MfaEnrollment, RecoveryCodes, SecretValue},
};
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::HashSet;
use zeroize::Zeroizing;

/// v5 reports whether the cleanup finished, not a count of revoked sessions.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdminV5PasswordChange {
    pub sessions_revoked: bool,
    pub propagation_state: Option<String>,
}

#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Proof<'a> {
    Password {
        current_secret_key: &'a str,
        new_secret_key: &'a str,
    },
    FirstEnrollment {},
    Factor {
        code: &'a str,
        current_secret_key: &'a str,
    },
    Code {
        code: &'a str,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Enrollment {
    secret_base32: String,
    otpauth_uri: String,
    qr_svg: String,
    #[serde(default)]
    qr_utf8: String,
    algorithm: String,
    digits: u8,
    period_seconds: u32,
    expire_time: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Codes {
    recovery_codes: Vec<String>,
    generate_time: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

fn unknown() -> Error {
    Error::General(
        "Account change outcome is unknown. Check the account before trying again.".into(),
    )
}

fn required(value: &SecretValue) -> Result<&str> {
    if value.is_empty() {
        return Err(Error::InvalidPath(
            "An account proof cannot be empty".into(),
        ));
    }
    Ok(value.expose())
}

impl AdminClient {
    async fn account_v5<T: DeserializeOwned>(
        &self,
        path: &'static str,
        proof: Proof<'_>,
    ) -> Result<T> {
        let mut body = Zeroizing::new(Vec::new());
        serde_json::to_writer(&mut *body, &proof)
            .map_err(|_| Error::General("Could not encode the account request".into()))?;
        if body.len() > 16 * 1024 {
            return Err(Error::InvalidPath("Account request exceeds 16 KiB".into()));
        }
        let url = format!("{}/rustfs/admin/v5/{path}", self.endpoint);
        let headers = self.request_headers(&body)?;
        let signed = self
            .sign_request(&Method::POST, &url, &headers, &body)
            .await?;
        // A proof and any credential issued in exchange are single-use. The
        // streaming body cannot be cloned for a transport-level retry.
        let bytes = Bytes::from_owner(SensitiveRequestBody(body));
        let response = self
            .http_client
            .post(url)
            .headers(signed)
            .body(reqwest::Body::wrap(http_body_util::Full::new(bytes)))
            .send()
            .await
            .map_err(|_| unknown())?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE => {
                return Err(Error::InvalidPath(
                    "The server rejected the account request".into(),
                ));
            }
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(Error::Auth("Account change denied".into()));
            }
            StatusCode::CONFLICT | StatusCode::PRECONDITION_FAILED => {
                return Err(Error::Conflict("Account change precondition failed".into()));
            }
            StatusCode::NOT_FOUND
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::NOT_IMPLEMENTED => {
                return Err(Error::UnsupportedFeature(
                    "Account operation unavailable".into(),
                ));
            }
            _ => return Err(unknown()),
        }
        if !response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
        {
            return Err(unknown());
        }
        let reply = Zeroizing::new(
            read_bounded_response_body(response, MAX_ACCOUNT_RESPONSE_BYTES, "account")
                .await
                .map_err(|_| unknown())?,
        );
        // Serde also accepts positional arrays for named structs. Only a JSON
        // object is a valid receipt, including the empty disable response.
        if !reply.trim_ascii_start().starts_with(b"{") {
            return Err(unknown());
        }
        serde_json::from_slice(&reply).map_err(|_| unknown())
    }

    /// Change only the identity that signs this request.
    pub async fn change_v5_account_password(
        &self,
        current: &SecretValue,
        new: &SecretValue,
    ) -> Result<AdminV5PasswordChange> {
        if new.expose().len() < 8 || current.expose() == new.expose() {
            return Err(Error::InvalidPath(
                "Choose a different password of at least eight bytes".into(),
            ));
        }
        self.account_v5(
            "account:changePassword",
            Proof::Password {
                current_secret_key: required(current)?,
                new_secret_key: new.expose(),
            },
        )
        .await
    }

    /// Start a first enrollment, or replace an active factor with its code and current password.
    pub async fn enroll_v5_account_mfa(
        &self,
        replacement: Option<(&SecretValue, &SecretValue)>,
    ) -> Result<MfaEnrollment> {
        let proof = match replacement {
            Some((code, password)) => Proof::Factor {
                code: required(code)?,
                current_secret_key: required(password)?,
            },
            None => Proof::FirstEnrollment {},
        };
        let enrolled: Enrollment = self.account_v5("account/mfa:enroll", proof).await?;
        if enrolled.secret_base32.is_empty()
            || !enrolled.otpauth_uri.starts_with("otpauth://totp/")
            || enrolled.algorithm.is_empty()
            || enrolled.digits == 0
            || enrolled.period_seconds == 0
            || enrolled.expire_time.parse::<jiff::Timestamp>().is_err()
        {
            return Err(unknown());
        }
        Ok(MfaEnrollment {
            secret_base32: enrolled.secret_base32,
            otpauth_uri: enrolled.otpauth_uri,
            qr_svg: enrolled.qr_svg,
            qr_utf8: enrolled.qr_utf8,
            algorithm: enrolled.algorithm,
            digits: enrolled.digits,
            period_seconds: enrolled.period_seconds,
            expires_at: enrolled.expire_time,
        })
    }

    /// Confirm the pending factor and receive its recovery codes once.
    pub async fn activate_v5_account_mfa(&self, code: &SecretValue) -> Result<RecoveryCodes> {
        self.account_v5_codes("account/mfa:activate", code).await
    }

    /// Invalidate the prior recovery codes and receive a new set once.
    pub async fn regenerate_v5_mfa_recovery_codes(
        &self,
        code: &SecretValue,
    ) -> Result<RecoveryCodes> {
        self.account_v5_codes("account/mfa:regenerateRecoveryCodes", code)
            .await
    }

    async fn account_v5_codes(
        &self,
        path: &'static str,
        code: &SecretValue,
    ) -> Result<RecoveryCodes> {
        let issued: Codes = self
            .account_v5(
                path,
                Proof::Code {
                    code: required(code)?,
                },
            )
            .await?;
        let mut seen = HashSet::new();
        if issued.recovery_codes.is_empty()
            || issued
                .recovery_codes
                .iter()
                .any(|s| s.is_empty() || s.chars().any(char::is_control) || !seen.insert(s))
            || issued.generate_time.parse::<jiff::Timestamp>().is_err()
        {
            return Err(unknown());
        }
        Ok(RecoveryCodes {
            recovery_codes: issued.recovery_codes,
            generated_at: issued.generate_time,
        })
    }

    /// Disable the caller's second factor with its current code and password.
    pub async fn disable_v5_account_mfa(
        &self,
        code: &SecretValue,
        password: &SecretValue,
    ) -> Result<()> {
        let _: Empty = self
            .account_v5(
                "account/mfa:disable",
                Proof::Factor {
                    code: required(code)?,
                    current_secret_key: required(password)?,
                },
            )
            .await?;
        Ok(())
    }
}
