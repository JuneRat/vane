//! Deterministic error-code mapping (architecture.md §5.2).
//!
//! Bodies differ per family: auth endpoints answer `{"state": 0|1, "errno": N,
//! "error": "…"}` while file endpoints answer `{"state": false, "code": N,
//! "message": "…"}`. We read `errno ?? code` and treat `state` as truthy when it
//! is `1`/`true`; an envelope is a success only when `state` is truthy **and**
//! no error code is present (`state: false, code: 0` is a failure).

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

    /// Whether the envelope signals success: a truthy `state` with no non-zero
    /// code. `state: false` / `state: 0` is a failure even when `code` is `0`.
    #[must_use]
    pub fn is_success(&self) -> bool {
        let state_truthy = match &self.state {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_i64().is_some_and(|i| i != 0),
            Value::Null => false,
            other => other == &Value::String("1".into()),
        };
        state_truthy && matches!(self.effective_code(), None | Some(0))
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

/// Whether `code` is one of the 115 business codes in [`classify_code`].
#[must_use]
pub fn is_known_code(code: u64) -> bool {
    classify_code(code) != ErrorKind::Permanent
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
            kind: http_level_kind(status),
        });
    };
    if env.is_success() && status.is_success() {
        return Ok(());
    }
    let code = env
        .effective_code()
        .map_or_else(|| u64::from(status.as_u16()), |c| c.unsigned_abs());
    let kind = if is_known_code(code) {
        classify_code(code)
    } else {
        // No 115 business code: judge by the HTTP status. A gateway 5xx that
        // happens to echo `{"code": 503}` is transient, never permanent.
        http_level_kind(status)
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

/// Kind for a failure that carries no 115 business code: server-side errors
/// are transient, everything else (4xx) is permanent.
fn http_level_kind(status: StatusCode) -> ErrorKind {
    if status.is_server_error() {
        ErrorKind::Retryable
    } else {
        ErrorKind::Permanent
    }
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
    fn failure_state_never_passes_as_success() {
        for body in [
            r#"{"state":false,"code":0}"#,
            r#"{"state":0,"code":0}"#,
            r#"{"state":false}"#,
            r#"{"state":0,"errno":0}"#,
            r#"{"code":0}"#,
            r#"{"state":true,"code":40140125}"#,
            r#"{"state":1,"errno":40140117}"#,
        ] {
            let env: ErrorBody = serde_json::from_str(body).unwrap();
            assert!(!env.is_success(), "{body} must not be a success");
        }
        assert!(
            check(StatusCode::OK, br#"{"state":false,"code":0,"message":"x"}"#).is_err(),
            "a 200 with a failure envelope is an error"
        );
        let e = check(StatusCode::OK, br#"{"state":true,"errno":40140117}"#).unwrap_err();
        assert!(matches!(
            e,
            DriverError::Upstream {
                kind: ErrorKind::RefreshThrottled,
                ..
            }
        ));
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
        assert!(is_known_code(40140125) && is_known_code(40110000));
        assert!(!is_known_code(503) && !is_known_code(990002) && !is_known_code(0));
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

    #[test]
    fn gateway_5xx_with_an_echoed_code_is_retryable() {
        // A gateway hiccup that echoes its own status as `code` is not a 115
        // business code and must stay transient.
        for (status, body) in [
            (
                StatusCode::SERVICE_UNAVAILABLE,
                r#"{"state":false,"code":503}"#,
            ),
            (
                StatusCode::BAD_GATEWAY,
                r#"{"state":false,"code":502,"message":"bad gateway"}"#,
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                r#"{"state":false,"code":500}"#,
            ),
        ] {
            let e = check(status, body.as_bytes()).unwrap_err();
            assert!(
                matches!(
                    e,
                    DriverError::Upstream {
                        kind: ErrorKind::Retryable,
                        ..
                    }
                ),
                "{body}"
            );
        }
        // A genuine 115 business code keeps its classification regardless of the HTTP status.
        let e = check(
            StatusCode::SERVICE_UNAVAILABLE,
            br#"{"state":false,"code":40140116}"#,
        )
        .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::ReauthRequired);
        // Unknown 4xx codes remain permanent.
        let e = check(
            StatusCode::BAD_REQUEST,
            r#"{"state":false,"code":990002,"message":"参数错误。"}"#.as_bytes(),
        )
        .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Permanent);
    }
}
