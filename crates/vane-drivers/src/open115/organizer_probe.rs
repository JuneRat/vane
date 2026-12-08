//! Opt-in Stage 0 protocol transport. This is not a production write driver.
//! Only fixed endpoints, singleton IDs and bounded, sanitized observations exist.

use serde::Serialize;
use vane_cloud::credentials::Credentials;
use vane_core::ids::FileId;

use super::{error, http::HttpClient};
use crate::{DriverError, ErrorKind};

/// A diagnostic call. The application owns isolation and disposable-resource checks.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "operation", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProbeWrite {
    /// Documented mkdir protocol, verified at the official endpoint reference.
    CreateFolder {
        #[serde(serialize_with = "serialize_id")]
        parent: FileId,
        name: String,
    },
    /// Rename a probe-owned resource.
    Rename {
        #[serde(serialize_with = "serialize_id")]
        id: FileId,
        name: String,
    },
    /// Move one probe-owned resource to a probe-owned directory.
    Move {
        #[serde(serialize_with = "serialize_id")]
        id: FileId,
        #[serde(serialize_with = "serialize_id")]
        parent: FileId,
    },
}

fn serialize_id<S: serde::Serializer>(id: &FileId, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(id.as_str())
}

impl ProbeWrite {
    fn form(&self) -> Result<ProbeForm, DriverError> {
        let id = |id: &FileId| {
            if id.as_str().bytes().all(|c| c.is_ascii_digit()) {
                Ok(id.to_string())
            } else {
                Err(DriverError::Protocol("probe requires decimal IDs".into()))
            }
        };
        let name = |name: &str| {
            if name.is_empty()
                || name.len() > 255
                || name.contains(['/', '\\'])
                || name.chars().any(char::is_control)
                || matches!(name, "." | "..")
            {
                Err(DriverError::Protocol("invalid probe name".into()))
            } else {
                Ok(name.to_owned())
            }
        };
        Ok(match self {
            Self::CreateFolder { parent, name: n } => (
                "/open/folder/add",
                vec![("pid", id(parent)?), ("file_name", name(n)?)],
            ),
            Self::Rename { id: i, name: n } => (
                "/open/ufile/update",
                vec![("file_id", id(i)?), ("file_name", name(n)?)],
            ),
            Self::Move { id: i, parent } => (
                "/open/ufile/move",
                vec![("file_ids", id(i)?), ("to_cid", id(parent)?)],
            ),
        })
    }
}
type ProbeForm = (&'static str, Vec<(&'static str, String)>);

/// Only allowlisted response facts; upstream message, headers and payload never escape.
#[derive(Clone, Debug, Serialize)]
pub struct ProbeReply {
    pub http_status: u16,
    pub accepted: bool,
    pub code: Option<i64>,
    pub created_id: Option<String>,
    pub created_id_field: Option<&'static str>,
    pub retry_after_seconds: Option<u64>,
    #[serde(skip)]
    replay_error: Option<(u64, ErrorKind)>,
}

impl ProbeReply {
    /// Feed definitive auth failures and 429 into the existing shared services.
    /// Other business refusals remain observations, not automatic retries.
    pub fn check_for_replay(&self) -> Result<(), DriverError> {
        if let Some((code, kind)) = self.replay_error {
            Err(DriverError::Upstream {
                code,
                kind,
                message: "organizer protocol probe refused".into(),
            })
        } else {
            Ok(())
        }
    }
}

pub(super) async fn send(
    http: &HttpClient,
    creds: &Credentials,
    request: &ProbeWrite,
) -> Result<ProbeReply, DriverError> {
    let (path, form) = request.form()?;
    let form = form
        .into_iter()
        .fold(reqwest::multipart::Form::new(), |form, (key, value)| {
            form.text(key, value)
        });
    let (status, headers, body) = http
        .send_auth(
            http.api_post_form(creds.access_token(), path)
                .multipart(form),
        )
        .await
        .map_err(|error| match error {
            DriverError::Protocol(_) => {
                DriverError::Protocol("probe response exceeds limit".into())
            }
            _ => DriverError::Transport("probe request or response failed".into()),
        })?;
    let env: Option<error::ErrorBody> = serde_json::from_slice(&body).ok();
    if status.is_success() && env.is_none() {
        return Err(DriverError::Protocol(
            "probe response is not an envelope".into(),
        ));
    }
    let replay_error = match error::check(status, &body) {
        Err(DriverError::Upstream { code, kind, .. }) if kind != ErrorKind::Permanent => {
            Some((code, kind))
        }
        _ => None,
    };
    let mut reply = ProbeReply {
        http_status: status.as_u16(),
        accepted: status.is_success() && env.as_ref().is_some_and(error::ErrorBody::is_success),
        code: env.as_ref().and_then(error::ErrorBody::effective_code),
        created_id: None,
        created_id_field: None,
        retry_after_seconds: headers
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.parse().ok()),
        replay_error,
    };
    if matches!(request, ProbeWrite::CreateFolder { .. }) && reply.accepted {
        let value: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|_| DriverError::Protocol("invalid mkdir response".into()))?;
        for key in ["file_id", "cid"] {
            let Some(value) = value.get("data").and_then(|data| data.get(key)) else {
                continue;
            };
            let id = match value {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n
                    .as_u64()
                    .ok_or_else(|| DriverError::Protocol("invalid mkdir ID".into()))?
                    .to_string(),
                _ => return Err(DriverError::Protocol("invalid mkdir ID".into())),
            };
            if id == "0"
                || FileId::new(&id).is_err()
                || !id.bytes().all(|c| c.is_ascii_digit())
                || reply.created_id.as_ref().is_some_and(|old| old != &id)
            {
                return Err(DriverError::Protocol(
                    "invalid or conflicting mkdir ID".into(),
                ));
            }
            reply.created_id = Some(id);
            reply.created_id_field = Some(key);
        }
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open115::{Open115Bases, Open115Driver};
    use time::OffsetDateTime;
    use vane_core::secret::SecretString;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::*};

    fn creds() -> Credentials {
        Credentials::new(
            SecretString::new("probe-access-secret"),
            SecretString::new("probe-refresh-secret"),
            OffsetDateTime::now_utc() + time::Duration::hours(1),
            OffsetDateTime::now_utc() + time::Duration::days(365),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn fixed_form_and_large_id_response_are_exact_and_sanitized() {
        let wire = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/open/folder/add"))
            .and(body_string_contains("name=\"pid\"\r\n\r\n3578133184270829145"))
            .and(body_string_contains("name=\"file_name\"\r\n\r\nprobe"))
            .and(header("authorization", "Bearer probe-access-secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "state":true,"code":0,"data":{"file_id":3578133184270829146u64,"token":"response-secret"},"message":"never-output-me"
            })))
            .expect(1)
            .mount(&wire)
            .await;
        let driver = Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 200).unwrap();
        let reply = driver
            .organizer_probe(
                &creds(),
                &ProbeWrite::CreateFolder {
                    parent: FileId::new("3578133184270829145").unwrap(),
                    name: "probe".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(reply.created_id.as_deref(), Some("3578133184270829146"));
        assert_eq!(reply.created_id_field, Some("file_id"));
        let output = serde_json::to_string(&reply).unwrap();
        for secret in ["response-secret", "never-output-me", "probe-access-secret"] {
            assert!(!output.contains(secret));
        }
    }

    #[tokio::test]
    async fn refusal_auth_quota_and_uncertain_responses_do_not_retry_in_transport() {
        for (status, code, expected) in [
            (200, 1001, None),
            (200, 40140125, Some(ErrorKind::AuthExpired)),
            (429, 0, Some(ErrorKind::RateLimited)),
            (503, 503, Some(ErrorKind::Retryable)),
        ] {
            let wire = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/open/ufile/update"))
                .and(body_string_contains("name=\"file_id\"\r\n\r\n123"))
                .and(body_string_contains("name=\"file_name\"\r\n\r\nrenamed"))
                .respond_with(
                    ResponseTemplate::new(status)
                        .insert_header("Retry-After", "17")
                        .set_body_json(serde_json::json!({
                            "state":false,"code":code,"message":"secret-upstream-text"
                        })),
                )
                .expect(1)
                .mount(&wire)
                .await;
            let driver = Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 200).unwrap();
            let reply = driver
                .organizer_probe(
                    &creds(),
                    &ProbeWrite::Rename {
                        id: FileId::new("123").unwrap(),
                        name: "renamed".into(),
                    },
                )
                .await
                .unwrap();
            assert!(!reply.accepted);
            assert_eq!(reply.retry_after_seconds, Some(17));
            match (reply.check_for_replay(), expected) {
                (Ok(()), None) => (),
                (Err(DriverError::Upstream { kind, message, .. }), Some(expected)) => {
                    assert_eq!(kind, expected);
                    assert!(!message.contains("secret-upstream-text"));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn singleton_move_and_malformed_or_oversized_bodies_are_bounded() {
        for body in ["not-json".into(), "x".repeat(2 * 1024 * 1024 + 1)] {
            let wire = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/open/ufile/move"))
                .and(body_string_contains("name=\"file_ids\"\r\n\r\n123"))
                .and(body_string_contains("name=\"to_cid\"\r\n\r\n456"))
                .respond_with(ResponseTemplate::new(200).set_body_string(body))
                .expect(1)
                .mount(&wire)
                .await;
            let driver = Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 200).unwrap();
            assert!(matches!(
                driver
                    .organizer_probe(
                        &creds(),
                        &ProbeWrite::Move {
                            id: FileId::new("123").unwrap(),
                            parent: FileId::new("456").unwrap()
                        }
                    )
                    .await,
                Err(DriverError::Protocol(_))
            ));
        }
    }

    #[tokio::test]
    async fn non_json_http_quota_and_server_errors_keep_their_classification() {
        for (status, kind) in [(429, ErrorKind::RateLimited), (503, ErrorKind::Retryable)] {
            let wire = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/open/folder/add"))
                .respond_with(
                    ResponseTemplate::new(status)
                        .set_body_string("<html>gateway-error-secret</html>"),
                )
                .expect(1)
                .mount(&wire)
                .await;
            let driver = Open115Driver::with_bases(Open115Bases::all(&wire.uri()), 200).unwrap();
            let reply = driver
                .organizer_probe(
                    &creds(),
                    &ProbeWrite::CreateFolder {
                        parent: FileId::new("123").unwrap(),
                        name: "probe".into(),
                    },
                )
                .await
                .unwrap();
            assert_eq!(reply.http_status, status);
            assert!(
                matches!(reply.check_for_replay(),Err(DriverError::Upstream{kind:actual,..}) if actual == kind)
            );
            assert!(
                !serde_json::to_string(&reply)
                    .unwrap()
                    .contains("gateway-error-secret")
            );
        }
    }
}
