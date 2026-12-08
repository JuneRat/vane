//! Cookie-only mutable operation snapshots. These are hints, never deletion facts.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use vane_core::secret::SecretString;

/// Only bounded, normalized facts may leave this adapter. No play keys or URLs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventHint {
    pub id: String,
    pub kind: u32,
    pub file_id: String,
    pub parent_id: String,
    pub is_dir: bool,
    pub name: String,
    pub updated: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub sha1: String,
}

/// Sanitized failures: never include the request URL, Cookie, or response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EventError {
    #[error("event login expired")]
    Auth,
    #[error("event service rate limited")]
    RateLimited,
    #[error("event service unavailable")]
    Transport,
    #[error("invalid event service response")]
    Protocol,
    #[error("invalid event Cookie")]
    Cookie,
    #[error("event collection deferred by local quota")]
    Deferred,
    #[error("event snapshot exceeds page limit")]
    Truncated,
    #[error("115 OpenAPI application is invalid or unavailable")]
    AppMisconfigured,
}

/// Validated, redacted Cookie. Stored only through a separate encrypted envelope.
#[derive(Debug, Clone)]
pub struct EventCookie {
    secret: SecretString,
    user_id: String,
}
impl EventCookie {
    pub fn new(raw: &str) -> Result<Self, EventError> {
        if raw.len() > 8192 || raw.chars().any(|c| c.is_control()) {
            return Err(EventError::Cookie);
        }
        let mut fields = std::collections::BTreeMap::new();
        for pair in raw.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let (key, value) = pair.split_once('=').ok_or(EventError::Cookie)?;
            if !["UID", "CID", "SEID", "KID"].contains(&key) {
                continue;
            }
            if value.is_empty() || !value.is_ascii() || fields.insert(key, value).is_some() {
                return Err(EventError::Cookie);
            }
        }
        if fields.len() != 4 {
            return Err(EventError::Cookie);
        }
        let uid = fields
            .get("UID")
            .ok_or(EventError::Cookie)?
            .split('_')
            .next()
            .ok_or(EventError::Cookie)?;
        if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            return Err(EventError::Cookie);
        }
        let user_id = uid.to_owned();
        let secret = SecretString::new(
            fields
                .into_iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        );
        Ok(Self { secret, user_id })
    }
    pub fn user_id(&self) -> &str {
        &self.user_id
    }
    pub fn secret(&self) -> &SecretString {
        &self.secret
    }
}

#[derive(Debug, Clone)]
pub struct CurrentObject {
    pub file_id: String,
    pub parent_id: String,
    pub is_dir: bool,
}

#[derive(Clone)]
pub struct QrTicket {
    pub uid: SecretString,
    pub time: String,
    pub sign: SecretString,
    pub content: String,
}

/// Endpoint override is for deterministic mock tests. Redirects are always disabled.
pub struct EventClient {
    client: reqwest::Client,
    traffic: crate::traffic::Gate,
    app: String,
    web: String,
    qr: String,
}
impl EventClient {
    pub fn set_traffic(&self, traffic: std::sync::Arc<crate::traffic::Traffic>) {
        self.traffic.install(traffic);
    }

    pub fn new() -> Result<Self, EventError> {
        let client = Self::with_bases(
            "https://proapi.115.com",
            "https://webapi.115.com",
            "https://qrcodeapi.115.com",
        )?;
        client.set_traffic(crate::traffic::Traffic::new(Default::default()));
        Ok(client)
    }
    pub fn with_bases(app: &str, web: &str, qr: &str) -> Result<Self, EventError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(35))
            .build()
            .map_err(|_| EventError::Transport)?;
        Ok(Self {
            client,
            traffic: Default::default(),
            app: app.trim_end_matches('/').into(),
            web: web.trim_end_matches('/').into(),
            qr: qr.trim_end_matches('/').into(),
        })
    }
    async fn json(&self, request: reqwest::RequestBuilder) -> Result<Value, EventError> {
        self.json_checked(request, false).await
    }
    async fn json_checked(
        &self,
        request: reqwest::RequestBuilder,
        openapi: bool,
    ) -> Result<Value, EventError> {
        let request = request.build().map_err(|_| EventError::Transport)?;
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
            .map_err(|_| EventError::Transport)?;
        let mut response = self
            .client
            .execute(request)
            .await
            .map_err(|_| EventError::Transport)?;
        let status = response.status();
        match status.as_u16() {
            401 | 403 if !openapi => return Err(EventError::Auth),
            429 => return Err(EventError::RateLimited),
            200..=299 => {}
            // OpenAPI confirmation may put application errors in a 4xx JSON
            // envelope. Inspect its bounded body before judging Cookie health.
            400..=499 if openapi => {}
            _ => return Err(EventError::Transport),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| EventError::Transport)? {
            if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(EventError::Protocol);
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| match status.as_u16() {
            401 | 403 => EventError::Auth,
            400..=499 => EventError::Transport,
            _ => EventError::Protocol,
        })?;
        let code = value
            .get("errno")
            .and_then(number)
            .or_else(|| value.get("code").and_then(number));
        if openapi
            && code.is_some_and(|code| {
                super::error::classify_code(code.unsigned_abs())
                    == crate::ErrorKind::AppMisconfigured
            })
        {
            return Err(EventError::AppMisconfigured);
        }
        match status.as_u16() {
            401 | 403 => return Err(EventError::Auth),
            200..=299 => {}
            _ => return Err(EventError::Transport),
        }
        if value.get("state").is_some_and(|v| v == false || v == 0) {
            return Err(match code {
                Some(99 | 990001 | 401 | 40101032) => EventError::Auth,
                Some(429) => EventError::RateLimited,
                _ => EventError::Protocol,
            });
        }
        Ok(value)
    }
    /// One overlap page. A successful short page marks a complete snapshot.
    pub async fn page(
        &self,
        cookie: &EventCookie,
        offset: u32,
    ) -> Result<Vec<EventHint>, EventError> {
        let v = self
            .json(
                self.client
                    .get(format!("{}/android/behavior/detail", self.app))
                    .header(reqwest::header::COOKIE, cookie.secret.expose())
                    .query(&[("limit", 100), ("offset", offset)]),
            )
            .await?;
        let rows = v
            .pointer("/data/list")
            .and_then(Value::as_array)
            .ok_or(EventError::Protocol)?;
        if rows.len() > 100 {
            return Err(EventError::Protocol);
        }
        rows.iter().map(parse_hint).collect()
    }
    /// Read current location. Ambiguous negative responses fail closed.
    pub async fn current(
        &self,
        cookie: &EventCookie,
        id: &str,
    ) -> Result<CurrentObject, EventError> {
        let v = self
            .json(
                self.client
                    .get(format!("{}/files/get_info", self.web))
                    .header(reqwest::header::COOKIE, cookie.secret.expose())
                    .query(&[("file_id", id)]),
            )
            .await?;
        let data = v.get("data").ok_or(EventError::Protocol)?;
        let row = if let Some(rows) = data.as_array() {
            if rows.len() != 1 {
                return Err(EventError::Protocol);
            }
            &rows[0]
        } else {
            data
        };
        let file = string(row.get("fid")).filter(|v| !v.is_empty() && v != "0");
        let is_dir = file.is_none();
        let file_id = file
            .or_else(|| string(row.get("cid")))
            .ok_or(EventError::Protocol)?;
        let parent_id =
            string(row.get(if is_dir { "pid" } else { "cid" })).ok_or(EventError::Protocol)?;
        if file_id != id {
            return Err(EventError::Protocol);
        }
        Ok(CurrentObject {
            file_id,
            parent_id,
            is_dir,
        })
    }
    pub async fn qr_start(&self) -> Result<QrTicket, EventError> {
        let v = self
            .json(
                self.client
                    .get(format!("{}/api/1.0/web/1.0/token/", self.qr)),
            )
            .await?;
        let d = v.get("data").ok_or(EventError::Protocol)?;
        let ticket = QrTicket {
            uid: SecretString::new(string(d.get("uid")).ok_or(EventError::Protocol)?),
            time: string(d.get("time")).ok_or(EventError::Protocol)?,
            sign: SecretString::new(string(d.get("sign")).ok_or(EventError::Protocol)?),
            content: string(d.get("qrcode")).ok_or(EventError::Protocol)?,
        };
        if [
            ticket.uid.expose(),
            &ticket.time,
            ticket.sign.expose(),
            &ticket.content,
        ]
        .iter()
        .any(|s| s.is_empty() || s.chars().any(char::is_control))
            || ticket.uid.len() > 256
            || ticket.time.len() > 32
            || ticket.sign.len() > 512
            || ticket.content.is_empty()
            || ticket.content.len() > 4096
        {
            return Err(EventError::Protocol);
        }
        Ok(ticket)
    }
    pub async fn qr_poll(&self, t: &QrTicket) -> Result<i64, EventError> {
        let v = self
            .json(self.client.get(format!("{}/get/status/", self.qr)).query(&[
                ("uid", t.uid.expose()),
                ("time", &t.time),
                ("sign", t.sign.expose()),
            ]))
            .await?;
        v.pointer("/data/status")
            .and_then(number)
            .ok_or(EventError::Protocol)
    }
    pub async fn qr_finish(&self, t: &QrTicket) -> Result<EventCookie, EventError> {
        let v = self
            .json(
                self.client
                    .post(format!("{}/app/1.0/alipaymini/1.0/login/qrcode/", self.qr))
                    .form(&[("account", t.uid.expose())]),
            )
            .await?;
        let fields = v
            .pointer("/data/cookie")
            .and_then(Value::as_object)
            .ok_or(EventError::Protocol)?;
        let raw = fields
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|s| format!("{k}={s}")))
            .collect::<Vec<_>>()
            .join("; ");
        EventCookie::new(&raw)
    }

    /// Confirm only the OpenAPI device code created by this authorization flow.
    /// Cookie login tickets must not be passed here as OAuth device codes.
    pub async fn confirm_openapi(
        &self,
        cookie: &EventCookie,
        code: &super::DeviceCode,
    ) -> Result<(), EventError> {
        if code.uid.is_empty() || code.uid.len() > 256 || code.uid.chars().any(char::is_control) {
            return Err(EventError::Protocol);
        }
        for (path, params) in [
            ("/api/2.0/prompt.php", vec![("uid", code.uid.as_str())]),
            (
                "/api/2.0/slogin.php",
                vec![
                    ("key", code.uid.as_str()),
                    ("uid", code.uid.as_str()),
                    ("client", "0"),
                ],
            ),
        ] {
            let value = self
                .json_checked(
                    self.client
                        .get(format!("{}{path}", self.qr))
                        .header(reqwest::header::COOKIE, cookie.secret.expose())
                        .query(&params),
                    true,
                )
                .await?;
            if !value
                .get("state")
                .is_some_and(|v| v == true || v == 1 || v == "1")
                || ["code", "errno"].into_iter().any(|k| {
                    value
                        .get(k)
                        .is_some_and(|v| !v.is_null() && number(v) != Some(0))
                })
            {
                return Err(EventError::Protocol);
            }
        }
        Ok(())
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
fn identifier(v: Option<&Value>) -> Result<String, EventError> {
    let id = string(v).ok_or(EventError::Protocol)?;
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EventError::Protocol);
    }
    Ok(id)
}
fn parse_hint(v: &Value) -> Result<EventHint, EventError> {
    let kind = v
        .get("type")
        .and_then(number)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(EventError::Protocol)?;
    let category = v
        .get("file_category")
        .and_then(number)
        .ok_or(EventError::Protocol)?;
    if ![0, 1].contains(&category) {
        return Err(EventError::Protocol);
    }
    let name = string(v.get("file_name")).ok_or(EventError::Protocol)?;
    if name.len() > 4096 {
        return Err(EventError::Protocol);
    }
    Ok(EventHint {
        id: identifier(v.get("id"))?,
        kind,
        file_id: identifier(v.get("file_id"))?,
        parent_id: identifier(v.get("parent_id"))?,
        is_dir: category == 0,
        name,
        updated: string(v.get("update_time")).unwrap_or_default(),
        size: string(v.get("file_size")).unwrap_or_default(),
        sha1: string(v.get("sha1")).unwrap_or_default(),
    })
}
impl EventHint {
    pub fn affects_files(&self) -> bool {
        matches!(self.kind, 1 | 2 | 5 | 6 | 14 | 17 | 18 | 20 | 22 | 23 | 24)
    }
}
/// Missing snapshot rows are only recheck hints (e.g. restore erases a delete row).
pub fn changed_hints(previous: &[EventHint], current: &[EventHint]) -> Vec<EventHint> {
    let before: std::collections::HashMap<_, _> = previous.iter().map(|h| (&h.id, h)).collect();
    let after: HashSet<_> = current.iter().map(|h| &h.id).collect();
    current
        .iter()
        .filter(|h| before.get(&h.id).is_none_or(|old| *old != *h))
        .chain(previous.iter().filter(|h| !after.contains(&h.id)))
        .filter(|h| h.affects_files())
        .cloned()
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path, query_param},
    };
    fn cookie() -> EventCookie {
        EventCookie::new("UID=42_A1; CID=private-c; SEID=private-s; KID=private-k").unwrap()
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
            assert!(EventCookie::new(raw).is_err());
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
        let mut deleted = old;
        deleted.kind = 22;
        assert_eq!(changed_hints(&[deleted.clone()], &[]), vec![deleted]);
    }
    #[tokio::test]
    async fn pages_preserve_ids_and_auth_failures_never_echo_wire_secrets() {
        let mock = MockServer::start().await;
        let client = EventClient::with_bases(&mock.uri(), &mock.uri(), &mock.uri()).unwrap();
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
        assert_eq!(error, EventError::Auth);
        assert!(!error.to_string().contains("private-s"));
    }
    #[tokio::test]
    async fn current_location_checks_identity_and_never_follows_redirects() {
        let mock = MockServer::start().await;
        let client = EventClient::with_bases(&mock.uri(), &mock.uri(), &mock.uri()).unwrap();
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
            EventError::Transport
        );
        assert_eq!(mock.received_requests().await.unwrap().len(), 2);
    }
    #[tokio::test]
    async fn qr_exchange_preserves_all_four_cookie_parts() {
        let mock = MockServer::start().await;
        let client = EventClient::with_bases(&mock.uri(), &mock.uri(), &mock.uri()).unwrap();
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
