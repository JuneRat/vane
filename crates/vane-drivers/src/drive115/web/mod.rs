//! Cookie-authenticated endpoints. Never used as an OpenAPI fallback.
mod auth;
mod events;
pub use auth::{QrTicket, WebCookie};
pub use events::{CurrentObject, EventHint, changed_hints};
use serde_json::Value;
use std::time::Duration;
use vane_core::secret::SecretString;
/// Sanitized failures: never include the request URL, Cookie, or response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WebError {
    #[error("115 web login expired")]
    Auth,
    #[error("115 web service rate limited")]
    RateLimited,
    #[error("115 web service unavailable")]
    Transport,
    #[error("invalid 115 web response")]
    Protocol,
    #[error("invalid 115 web Cookie")]
    Cookie,
    #[error("event collection deferred by local quota")]
    Deferred,
    #[error("event snapshot exceeds page limit")]
    Truncated,
    #[error("115 OpenAPI application is invalid or unavailable")]
    AppMisconfigured,
}

/// Endpoint override is for deterministic mock tests. Redirects are always disabled.
pub struct WebClient {
    client: reqwest::Client,
    traffic: crate::traffic::Gate,
    app: String,
    web: String,
    qr: String,
}
impl WebClient {
    pub fn set_traffic(&self, traffic: std::sync::Arc<crate::traffic::Traffic>) {
        self.traffic.install(traffic);
    }

    pub fn new() -> Result<Self, WebError> {
        let client = Self::with_bases(
            "https://proapi.115.com",
            "https://webapi.115.com",
            "https://qrcodeapi.115.com",
        )?;
        client.set_traffic(crate::traffic::Traffic::new(Default::default()));
        Ok(client)
    }
    pub fn with_bases(app: &str, web: &str, qr: &str) -> Result<Self, WebError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(35))
            .build()
            .map_err(|_| WebError::Transport)?;
        Ok(Self {
            client,
            traffic: Default::default(),
            app: app.trim_end_matches('/').into(),
            web: web.trim_end_matches('/').into(),
            qr: qr.trim_end_matches('/').into(),
        })
    }
    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value, WebError> {
        self.json_checked(request, false).await
    }
    async fn json_checked(
        &self,
        request: reqwest::RequestBuilder,
        openapi: bool,
    ) -> Result<Value, WebError> {
        let request = request.build().map_err(|_| WebError::Transport)?;
        let path = request.url().path();
        let lane = if path.contains("qrcode")
            || path.contains("login")
            || path == "/get/status/"
            || path == "/api/1.0/web/1.0/token/"
            || openapi
        {
            crate::traffic::Lane::Auth
        } else {
            crate::traffic::Lane::Event
        };
        let _permit = self
            .traffic
            .acquire(lane)
            .await
            .map_err(|_| WebError::Transport)?;
        let mut response = self
            .client
            .execute(request)
            .await
            .map_err(|_| WebError::Transport)?;
        let status = response.status();
        match status.as_u16() {
            401 | 403 if !openapi => return Err(WebError::Auth),
            429 => return Err(WebError::RateLimited),
            200..=299 => {}
            // OpenAPI confirmation may put application errors in a 4xx JSON
            // envelope. Inspect its bounded body before judging Cookie health.
            400..=499 if openapi => {}
            _ => return Err(WebError::Transport),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| WebError::Transport)? {
            if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(WebError::Protocol);
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| match status.as_u16() {
            401 | 403 => WebError::Auth,
            400..=499 => WebError::Transport,
            _ => WebError::Protocol,
        })?;
        let code = value
            .get("errno")
            .and_then(number)
            .or_else(|| value.get("code").and_then(number));
        if openapi
            && code.is_some_and(|code| {
                super::openapi::error::classify_code(code.unsigned_abs())
                    == crate::ErrorKind::AppMisconfigured
            })
        {
            return Err(WebError::AppMisconfigured);
        }
        match status.as_u16() {
            401 | 403 => return Err(WebError::Auth),
            200..=299 => {}
            _ => return Err(WebError::Transport),
        }
        if value.get("state").is_some_and(|v| v == false || v == 0) {
            return Err(match code {
                Some(99 | 990001 | 401 | 40101032) => WebError::Auth,
                Some(429) => WebError::RateLimited,
                _ => WebError::Protocol,
            });
        }
        Ok(value)
    }
}
fn number(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}
fn string(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}
fn identifier(v: Option<&Value>) -> Result<String, WebError> {
    let id = string(v).ok_or(WebError::Protocol)?;
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(WebError::Protocol);
    }
    Ok(id)
}
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::events::parse_hint;
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path, query_param},
    };
    fn cookie() -> WebCookie {
        WebCookie::new("UID=42_A1; CID=private-c; SEID=private-s; KID=private-k").unwrap()
    }
    fn row() -> Value {
        serde_json::json!({"id":9223372036854775800u64,"type":24,"file_id":"9223372036854775801","parent_id":"0","file_category":1,"file_name":"电影.mkv","update_time":123,"pick_code":"must-never-store"})
    }
    #[test]
    fn cookie_validation_and_domain_data_are_redacted() {
        assert_eq!(cookie().user_id(), "42");
        assert!(!format!("{:?}", cookie()).contains("private"));
        for raw in [
            "UID=42; CID=c; SEID=s",
            "UID=42;CID=c;SEID=s;KID=k\r\nX:bad",
            "UID=42;UID=43;CID=c;SEID=s;KID=k",
        ] {
            assert!(WebCookie::new(raw).is_err());
        }
        let hint = parse_hint(&row()).unwrap();
        assert_eq!(hint.id, "9223372036854775800");
        assert!(
            !serde_json::to_string(&hint)
                .unwrap()
                .contains("must-never-store")
        );
    }
    #[test]
    fn mutable_events_and_disappearing_delete_records_become_recheck_hints() {
        let old = parse_hint(&row()).unwrap();
        let mut renamed = old.clone();
        renamed.name = "新名字.mkv".into();
        assert!(changed_hints(std::slice::from_ref(&old), std::slice::from_ref(&old)).is_empty());
        assert_eq!(
            changed_hints(std::slice::from_ref(&old), std::slice::from_ref(&renamed)),
            vec![renamed]
        );
        let mut deleted = old.clone();
        deleted.id = "42".into();
        deleted.kind = 22;
        let mut moved = old.clone();
        moved.kind = 6;
        moved.id = "43".into();
        let changes = changed_hints(std::slice::from_ref(&moved), std::slice::from_ref(&deleted));
        assert_eq!(changes.last(), Some(&deleted));
        let changes = changed_hints(&[old], &[deleted.clone(), moved]);
        assert_eq!(changes.last(), Some(&deleted));
        assert_eq!(changed_hints(&[deleted.clone()], &[]), vec![deleted]);
    }
    #[tokio::test]
    async fn pages_preserve_ids_and_auth_failures_never_echo_wire_secrets() {
        let mock = MockServer::start().await;
        let client = WebClient::with_bases(&mock.uri(), &mock.uri(), &mock.uri()).unwrap();
        Mock::given(method("GET"))
            .and(path("/android/behavior/detail"))
            .and(query_param("offset", "0"))
            .and(header("cookie", cookie().secret().expose()))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"state":true,"data":{"list":[row()]}})),
            )
            .expect(1)
            .mount(&mock)
            .await;
        assert_eq!(
            client.page(&cookie(), 0).await.unwrap()[0].file_id,
            "9223372036854775801"
        );
        Mock::given(query_param("offset", "100"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"state":false,"errno":990001,"message":"private-s"}),
            ))
            .mount(&mock)
            .await;
        let error = client.page(&cookie(), 100).await.unwrap_err();
        assert_eq!(error, WebError::Auth);
        assert!(!error.to_string().contains("private-s"));
    }
    #[tokio::test]
    async fn current_location_checks_identity_and_never_follows_redirects() {
        let mock = MockServer::start().await;
        let client = WebClient::with_bases(&mock.uri(), &mock.uri(), &mock.uri()).unwrap();
        Mock::given(query_param("file_id", "5"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"state":true,"data":[{"fid":"5","cid":"9","n":"current"}]}),
            ))
            .mount(&mock)
            .await;
        assert_eq!(client.current(&cookie(), "5").await.unwrap().parent_id, "9");
        Mock::given(query_param("file_id", "6"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/steal", mock.uri())),
            )
            .mount(&mock)
            .await;
        assert_eq!(
            client.current(&cookie(), "6").await.unwrap_err(),
            WebError::Transport
        );
        assert_eq!(mock.received_requests().await.unwrap().len(), 2);
    }
    #[tokio::test]
    async fn qr_exchange_preserves_all_four_cookie_parts() {
        let mock = MockServer::start().await;
        let client = WebClient::with_bases(&mock.uri(), &mock.uri(), &mock.uri()).unwrap();
        Mock::given(path("/api/1.0/web/1.0/token/")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":1,"data":{"uid":"opaque-uid","time":123,"sign":"opaque-sign","qrcode":"login-content"}}))).mount(&mock).await;
        Mock::given(path("/get/status/"))
            .and(query_param("uid", "opaque-uid"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"state":1,"data":{"status":2}})),
            )
            .mount(&mock)
            .await;
        Mock::given(method("POST")).and(path("/app/1.0/alipaymini/1.0/login/qrcode/")).respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"state":1,"data":{"cookie":{"UID":"42_A1","CID":"c","SEID":"s","KID":"k"}}}))).mount(&mock).await;
        let ticket = client.qr_start().await.unwrap();
        assert_eq!(client.qr_poll(&ticket).await.unwrap(), 2);
        assert!(
            client
                .qr_finish(&ticket)
                .await
                .unwrap()
                .secret()
                .expose()
                .contains("KID=k")
        );
    }
}
