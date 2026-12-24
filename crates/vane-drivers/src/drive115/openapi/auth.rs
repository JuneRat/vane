//! OAuth 2.0 + PKCE device-code flow and the stateless refresh (architecture.md §5.1).
//!
//! Three steps, all form-encoded:
//! 1. `POST passportapi/open/authDeviceCode` → `data.{uid, time, qrcode, sign}` (`qrcode` is
//!    QR *content* the caller must render);
//! 2. `GET qrcodeapi/get/status/?uid&time&sign` — long-poll; `state 0` invalid,
//!    `data.status` 1 scanned / 2 confirmed / -1 expired;
//! 3. `POST passportapi/open/deviceCodeToToken` → `data.{access_token, refresh_token, expires_in}`.

use base64::Engine;
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use vane_core::secret::SecretString;

use super::{
    error,
    http::HttpClient,
    model::{lenient_string, opt_string, opt_u64},
};
use crate::{DriverError, RefreshedTokens};

/// PKCE pair. The verifier is 64 url-safe characters (43..=128 required) and
/// is kept as a [`SecretString`] so `Debug` never prints it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    /// Secret verifier, presented only at exchange time.
    pub verifier: SecretString,
    /// `base64url(sha256(verifier))` without padding.
    pub challenge: String,
}

impl Pkce {
    /// Fresh random pair.
    #[must_use]
    pub fn generate() -> Self {
        let mut bytes = [0u8; 48];
        rand::rng().fill_bytes(&mut bytes);
        let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        Self {
            challenge: Self::challenge_for(&verifier),
            verifier: SecretString::new(verifier),
        }
    }

    /// S256 challenge for a verifier.
    #[must_use]
    pub fn challenge_for(verifier: &str) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
    }
}

/// Device code returned by step 1.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DeviceCode {
    /// Device code / QR id.
    #[serde(deserialize_with = "lenient_string")]
    pub uid: String,
    /// Validation timestamp for the status poll (numeric on the wire).
    #[serde(deserialize_with = "lenient_string")]
    pub time: String,
    /// QR content to render (not an image URL).
    pub qrcode: String,
    /// Validation signature for the status poll.
    pub sign: String,
}

#[derive(Debug, Clone, Deserialize)]
struct DeviceCodeEnvelope {
    #[serde(default)]
    data: Option<DeviceCode>,
}

/// Result of one long-poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollStatus {
    /// Still waiting for a scan.
    Pending,
    /// Scanned, waiting for the user to confirm on the phone.
    Scanned,
    /// Confirmed — exchange the token now.
    Confirmed,
    /// QR expired — start over.
    Expired,
    /// Invalid — start over.
    Invalid,
}

/// Tokens from the device exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenSet {
    /// Access token.
    pub access_token: SecretString,
    /// Refresh token (fixed one-year lifetime from this moment).
    pub refresh_token: SecretString,
    /// Access-token lifetime in seconds.
    pub expires_in: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct TokenEnvelope {
    #[serde(default)]
    data: Option<TokenData>,
}

#[derive(Debug, Clone, Deserialize)]
struct TokenData {
    #[serde(deserialize_with = "opt_string", default)]
    access_token: Option<String>,
    #[serde(deserialize_with = "opt_string", default)]
    refresh_token: Option<String>,
    #[serde(deserialize_with = "opt_u64", default)]
    expires_in: Option<u64>,
}

impl TokenData {
    fn into_set(self) -> Result<TokenSet, DriverError> {
        match (self.access_token, self.refresh_token) {
            (Some(a), Some(r)) if !a.is_empty() && !r.is_empty() => Ok(TokenSet {
                access_token: SecretString::new(a),
                refresh_token: SecretString::new(r),
                expires_in: self.expires_in.unwrap_or(7200),
            }),
            _ => Err(DriverError::Protocol(
                "token response without access_token/refresh_token".into(),
            )),
        }
    }
}

/// Step 1: start the device flow for `app_id`.
pub async fn start_device_auth(
    http: &HttpClient,
    app_id: u64,
) -> Result<(Pkce, DeviceCode), DriverError> {
    let pkce = Pkce::generate();
    let rb = http.auth_post_form("/open/authDeviceCode").form(&[
        ("client_id", app_id.to_string()),
        ("code_challenge", pkce.challenge.clone()),
        ("code_challenge_method", "sha256".to_owned()),
    ]);
    let (status, _, body) = http.send_auth(rb).await?;
    error::check(status, &body)?;
    let env: DeviceCodeEnvelope = serde_json::from_slice(&body)
        .map_err(|e| DriverError::Protocol(format!("authDeviceCode: {e}")))?;
    let code = env
        .data
        .ok_or_else(|| DriverError::Protocol("authDeviceCode without data".into()))?;
    if [&code.uid, &code.time, &code.sign, &code.qrcode]
        .iter()
        .any(|s| s.is_empty() || s.chars().any(char::is_control))
        || code.uid.len() > 256
        || code.time.len() > 32
        || code.sign.len() > 512
        || code.qrcode.len() > 4096
    {
        return Err(DriverError::Protocol("invalid authorization ticket".into()));
    }
    Ok((pkce, code))
}

/// Step 2: one long-poll of the QR status.
pub async fn poll(http: &HttpClient, code: &DeviceCode) -> Result<PollStatus, DriverError> {
    let rb = http.poll_get("/get/status/").query(&[
        ("uid", code.uid.as_str()),
        ("time", code.time.as_str()),
        ("sign", code.sign.as_str()),
    ]);
    let (status, _, body) = http.send_auth(rb).await?;
    if !status.is_success() {
        return error::check(status, &body).map(|_| PollStatus::Invalid);
    }
    let v: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| DriverError::Protocol(format!("get/status: {e}")))?;
    let state = v
        .get("state")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    if state == 0 {
        return Ok(PollStatus::Invalid);
    }
    let step = v
        .get("data")
        .and_then(|d| d.get("status"))
        .and_then(serde_json::Value::as_i64);
    Ok(match step {
        Some(1) => PollStatus::Scanned,
        Some(2) => PollStatus::Confirmed,
        Some(-1) => PollStatus::Expired,
        _ => PollStatus::Pending,
    })
}

/// Step 3: exchange the confirmed device code for tokens.
pub async fn exchange(
    http: &HttpClient,
    code: &DeviceCode,
    pkce: &Pkce,
) -> Result<TokenSet, DriverError> {
    let rb = http.auth_post_form("/open/deviceCodeToToken").form(&[
        ("uid", code.uid.as_str()),
        ("code_verifier", pkce.verifier.expose()),
    ]);
    let (status, _, body) = http.send_auth(rb).await?;
    error::check(status, &body)?;
    let env: TokenEnvelope = serde_json::from_slice(&body)
        .map_err(|e| DriverError::Protocol(format!("deviceCodeToToken: {e}")))?;
    env.data
        .ok_or_else(|| DriverError::Protocol("deviceCodeToToken without data".into()))?
        .into_set()
}

/// Stateless refresh (`POST /open/refreshToken`). The old refresh token dies here;
/// persistence and `token_version` CAS are the orchestrator's job.
pub async fn refresh(
    http: &HttpClient,
    refresh_token: &SecretString,
) -> Result<RefreshedTokens, DriverError> {
    let rb = http
        .auth_post_form("/open/refreshToken")
        .form(&[("refresh_token", refresh_token.expose())]);
    let (status, _, body) = http.send_auth(rb).await?;
    error::check(status, &body)?;
    let env: TokenEnvelope = serde_json::from_slice(&body)
        .map_err(|e| DriverError::Protocol(format!("refreshToken: {e}")))?;
    let set = env
        .data
        .ok_or_else(|| DriverError::Protocol("refreshToken without data".into()))?
        .into_set()?;
    Ok(RefreshedTokens {
        access_token: set.access_token,
        refresh_token: set.refresh_token,
        expires_in: set.expires_in,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_shape_matches_rfc7636_s256() {
        let p = Pkce::generate();
        assert_eq!(p.verifier.len(), 64);
        assert!((43..=128).contains(&p.verifier.len()));
        assert!(
            p.verifier
                .expose()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_eq!(p.challenge.len(), 43);
        assert_eq!(p.challenge, Pkce::challenge_for(p.verifier.expose()));
        assert!(
            !format!("{p:?}").contains(p.verifier.expose()),
            "the verifier never appears in Debug output"
        );
        // RFC 7636 appendix B test vector
        assert_eq!(
            Pkce::challenge_for("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn token_data_requires_both_tokens() {
        assert!(
            TokenData {
                access_token: Some("a".into()),
                refresh_token: None,
                expires_in: None
            }
            .into_set()
            .is_err()
        );
        assert!(
            TokenData {
                access_token: Some(String::new()),
                refresh_token: Some("r".into()),
                expires_in: None
            }
            .into_set()
            .is_err()
        );
        let t = TokenData {
            access_token: Some("a".into()),
            refresh_token: Some("r".into()),
            expires_in: None,
        }
        .into_set()
        .unwrap();
        assert_eq!(t.expires_in, 7200);
        assert!(!format!("{t:?}").contains("\"a\"") || format!("{t:?}").contains("[REDACTED]"));
    }
}
