use super::*;
/// Validated, redacted Cookie. Stored only through a separate encrypted envelope.
#[derive(Debug, Clone)]
pub struct WebCookie {
    secret: SecretString,
    user_id: String,
}
impl WebCookie {
    pub fn new(raw: &str) -> Result<Self, WebError> {
        if raw.len() > 8192 || raw.chars().any(|c| c.is_control()) {
            return Err(WebError::Cookie);
        }
        let mut fields = std::collections::BTreeMap::new();
        for pair in raw.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let (key, value) = pair.split_once('=').ok_or(WebError::Cookie)?;
            if !["UID", "CID", "SEID", "KID"].contains(&key) {
                continue;
            }
            if value.is_empty() || !value.is_ascii() || fields.insert(key, value).is_some() {
                return Err(WebError::Cookie);
            }
        }
        if fields.len() != 4 {
            return Err(WebError::Cookie);
        }
        let uid = fields
            .get("UID")
            .ok_or(WebError::Cookie)?
            .split('_')
            .next()
            .ok_or(WebError::Cookie)?;
        if uid.is_empty() || !uid.bytes().all(|b| b.is_ascii_digit()) {
            return Err(WebError::Cookie);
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

#[derive(Clone)]
pub struct QrTicket {
    pub uid: SecretString,
    pub time: String,
    pub sign: SecretString,
    pub content: String,
}

impl WebClient {
    pub async fn qr_start(&self) -> Result<QrTicket, WebError> {
        let v = self
            .json(
                self.client
                    .get(format!("{}/api/1.0/web/1.0/token/", self.qr)),
            )
            .await?;
        let d = v.get("data").ok_or(WebError::Protocol)?;
        let ticket = QrTicket {
            uid: SecretString::new(string(d.get("uid")).ok_or(WebError::Protocol)?),
            time: string(d.get("time")).ok_or(WebError::Protocol)?,
            sign: SecretString::new(string(d.get("sign")).ok_or(WebError::Protocol)?),
            content: string(d.get("qrcode")).ok_or(WebError::Protocol)?,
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
            return Err(WebError::Protocol);
        }
        Ok(ticket)
    }
    pub async fn qr_poll(&self, t: &QrTicket) -> Result<i64, WebError> {
        let v = self
            .json(self.client.get(format!("{}/get/status/", self.qr)).query(&[
                ("uid", t.uid.expose()),
                ("time", &t.time),
                ("sign", t.sign.expose()),
            ]))
            .await?;
        v.pointer("/data/status")
            .and_then(number)
            .ok_or(WebError::Protocol)
    }
    pub async fn qr_finish(&self, t: &QrTicket) -> Result<WebCookie, WebError> {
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
            .ok_or(WebError::Protocol)?;
        let raw = fields
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|s| format!("{k}={s}")))
            .collect::<Vec<_>>()
            .join("; ");
        WebCookie::new(&raw)
    }

    /// Confirm only the OpenAPI device code created by this authorization flow.
    /// Cookie login tickets must not be passed here as OAuth device codes.
    pub async fn confirm_openapi(
        &self,
        cookie: &WebCookie,
        code: &crate::drive115::openapi::DeviceCode,
    ) -> Result<(), WebError> {
        if code.uid.is_empty() || code.uid.len() > 256 || code.uid.chars().any(char::is_control) {
            return Err(WebError::Protocol);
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
                return Err(WebError::Protocol);
            }
        }
        Ok(())
    }
}
