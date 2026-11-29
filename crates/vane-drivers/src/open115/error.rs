//! Deterministic error-code mapping (architecture.md §5.2).
//!
//! Bodies differ per family: auth endpoints answer `{"state": 0|1, "errno": N,
//! "error": "…"}` while file endpoints answer `{"state": false, "code": N,
//! "message": "…"}`. We read `errno ?? code` and treat `state` as truthy when it
//! is `1`/`true`; success is a truthy `state` or code `0`.

use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::Value;

use crate::{DriverError, ErrorKind};

/// Tolerant envelope shared by every 115 endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct ErrorBody {
    /// `0|1` on auth endpoints, `true|false` on file endpoints.
    #[serde(default)]
    pub state: Value,
    /// Code on file endpoints.
    #[serde(default)]
    pub code: Option<i64>,
    /// Code on auth endpoints.
    #[serde(default)]
    pub errno: Option<i64>,
    /// Auth message.
    #[serde(default)]
    pub error: Option<String>,
    /// File-endpoint message.
    #[serde(default)]
    pub message: Option<String>,
}

impl ErrorBody {
    /// Effective code: `errno` wins over `code`.
    #[must_use]
    pub fn effective_code(&self) -> Option<i64> {
        self.errno.or(self.code)
    }

    /// Whether the envelope signals success.
    #[must_use]
    pub fn is_success(&self) -> bool {
        let state_truthy = match &self.state {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_i64().is_some_and(|i| i != 0),
            Value::Null => false,
            other => other == &Value::String("1".into()),
        };
        state_truthy || self.effective_code() == Some(0)
    }

    /// Human message from either field.
    #[must_use]
    pub fn text(&self) -> String {
        self.error
            .clone()
            .or_else(|| self.message.clone())
            .unwrap_or_default()
    }
}

/// Classify an upstream code (Wave 0 + official table `rnq0cbz8tt7cu43i`).
#[must_use]
pub fn classify_code(code: u64) -> ErrorKind {
    match code {
        40140125 | 40140126 => ErrorKind::AuthExpired,
        40140116 | 40140119 | 40140120 | 40140122 | 40140137 => ErrorKind::ReauthRequired,
        40140117 => ErrorKind::RefreshThrottled,
        40140121 => ErrorKind::RefreshFailed,
        40140106..=40140110 | 40140118 => ErrorKind::AppMisconfigured,
        40110000 => ErrorKind::Retryable,
        _ => ErrorKind::Permanent,
    }
}

/// Interpret a response: `Ok(())` for success, otherwise the typed error.
pub fn check(status: StatusCode, body: &[u8]) -> Result<(), DriverError> {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(DriverError::Upstream {
            code: 429,
            message: "HTTP 429".into(),
            kind: ErrorKind::RateLimited,
        });
    }
    let parsed: Option<ErrorBody> = serde_json::from_slice(body).ok();
    let Some(env) = parsed else {
        if status.is_success() {
            return Err(DriverError::Protocol(format!(
                "{} without a JSON body",
                status.as_u16()
            )));
        }
        return Err(DriverError::Upstream {
            code: u64::from(status.as_u16()),
            message: format!("HTTP {} with non-JSON body", status.as_u16()),
            kind: if status.is_server_error() {
                ErrorKind::Retryable
            } else {
                ErrorKind::Permanent
            },
        });
    };
    if env.is_success() && status.is_success() {
        return Ok(());
    }
    let code = env
        .effective_code()
        .map_or_else(|| u64::from(status.as_u16()), |c| c.unsigned_abs());
    let kind = if code == u64::from(status.as_u16()) && env.effective_code().is_none() {
        // HTTP-level failure without a 115 code: 5xx → retryable, otherwise permanent.
        if status.is_server_error() {
            ErrorKind::Retryable
        } else {
            ErrorKind::Permanent
        }
    } else {
        classify_code(code)
    };
    let message = if env.text().is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        env.text()
    };
    Err(DriverError::Upstream {
        code,
        message,
        kind,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_tolerates_numeric_and_boolean() {
        let a: ErrorBody = serde_json::from_str(
            r#"{"state":0,"code":40140118,"errno":40140118,"error":"开发者证件已过期"}"#,
        )
        .unwrap();
        assert!(!a.is_success());
        assert_eq!(a.effective_code(), Some(40140118));
        assert_eq!(a.text(), "开发者证件已过期");
        let b: ErrorBody =
            serde_json::from_str(r#"{"state":false,"code":990002,"error":null}"#).unwrap();
        assert!(!b.is_success());
        assert_eq!(b.effective_code(), Some(990002));
        let ok: ErrorBody =
            serde_json::from_str(r#"{"state":true,"code":0,"message":""}"#).unwrap();
        assert!(ok.is_success());
        let ok2: ErrorBody =
            serde_json::from_str(r#"{"state":1,"code":0,"errno":0,"error":""}"#).unwrap();
        assert!(ok2.is_success());
    }

    #[test]
    fn codes_map_to_the_state_machine() {
        for c in [40140125, 40140126] {
            assert_eq!(classify_code(c), ErrorKind::AuthExpired);
        }
        for c in [40140116, 40140119, 40140120, 40140122, 40140137] {
            assert_eq!(classify_code(c), ErrorKind::ReauthRequired, "{c}");
        }
        assert_eq!(classify_code(40140117), ErrorKind::RefreshThrottled);
        assert_eq!(classify_code(40140121), ErrorKind::RefreshFailed);
        for c in [40140106, 40140108, 40140109, 40140110, 40140118] {
            assert_eq!(classify_code(c), ErrorKind::AppMisconfigured, "{c}");
        }
        assert_eq!(classify_code(40110000), ErrorKind::Retryable);
        assert_eq!(classify_code(990002), ErrorKind::Permanent);
        assert_eq!(classify_code(999999), ErrorKind::Permanent);
    }

    #[test]
    fn http_status_fallbacks() {
        let e = check(StatusCode::TOO_MANY_REQUESTS, b"").unwrap_err();
        assert_eq!(e.kind(), ErrorKind::RateLimited);
        let e = check(StatusCode::BAD_GATEWAY, b"<html>bad gateway</html>").unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Retryable);
        let e = check(StatusCode::OK, b"not json").unwrap_err();
        assert!(matches!(e, DriverError::Protocol(_)));
        let e = check(
            StatusCode::OK,
            r#"{"state":false,"code":40140116,"message":"refresh_token 无效（已解除授权）"}"#
                .as_bytes(),
        )
        .unwrap_err();
        assert!(matches!(
            e,
            DriverError::Upstream {
                code: 40140116,
                kind: ErrorKind::ReauthRequired,
                ..
            }
        ));
        assert!(check(StatusCode::OK, br#"{"state":true,"code":0,"message":""}"#).is_ok());
    }
}
