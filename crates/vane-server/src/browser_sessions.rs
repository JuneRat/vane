//! Revocable, origin-bound browser sessions. Raw session IDs never enter the store.
use axum::{
    extract::Request,
    http::{Method, header},
};
use rand::TryRngCore;
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use time::OffsetDateTime;
use tokio::time::Instant;
use vane_core::{
    admin_session::{CLIENT_HEADER, COOKIE_NAME, CSRF_HEADER},
    secret::SecretString,
};

pub const SESSION_PATH: &str = "/api/v1/session";
pub const COOKIE_PATH: &str = "/api/v1";
pub const ABSOLUTE_TTL: Duration = Duration::from_secs(12 * 60 * 60);
pub const IDLE_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    Unauthorized,
    Csrf,
    Capacity,
    Unavailable,
}

#[derive(Serialize)]
pub struct View {
    pub csrf_token: String,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
}

struct Entry {
    admin_fingerprint: [u8; 32],
    origin: String,
    csrf: SecretString,
    deadline: Instant,
    last_seen: Instant,
    expires_at: OffsetDateTime,
}

pub struct BrowserSessions {
    entries: Mutex<HashMap<[u8; 32], Entry>>,
    absolute: Duration,
    idle: Duration,
    capacity: usize,
    closed: AtomicBool,
}

impl Default for BrowserSessions {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            absolute: ABSOLUTE_TTL,
            idle: IDLE_TTL,
            capacity: CAPACITY,
            closed: AtomicBool::new(false),
        }
    }
}

impl BrowserSessions {
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn with_limits(
        absolute: Duration,
        idle: Duration,
        capacity: usize,
    ) -> Result<Self, Rejection> {
        if absolute.is_zero()
            || absolute > ABSOLUTE_TTL
            || idle.is_zero()
            || idle > IDLE_TTL
            || idle > absolute
            || capacity == 0
            || capacity > CAPACITY
        {
            return Err(Rejection::Unavailable);
        }
        Ok(Self {
            entries: Mutex::new(HashMap::new()),
            absolute,
            idle,
            capacity,
            closed: AtomicBool::new(false),
        })
    }

    /// The caller holds the application's configuration-publication gate.
    pub fn start(
        &self,
        request: &Request,
        admin: &SecretString,
    ) -> Result<(SecretString, View, bool), Rejection> {
        let origin = checked_origin(request)?;
        let secure = origin.scheme() == "https";
        let session = random_secret()?;
        let csrf = random_secret()?;
        let now = Instant::now();
        let deadline = now
            .checked_add(self.absolute)
            .ok_or(Rejection::Unavailable)?;
        let expires_at = OffsetDateTime::now_utc()
            .checked_add(
                time::Duration::try_from(self.absolute).map_err(|_| Rejection::Unavailable)?,
            )
            .ok_or(Rejection::Unavailable)?;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if self.closed.load(Ordering::Acquire) {
            return Err(Rejection::Unavailable);
        }
        entries.retain(|_, entry| {
            now < entry.deadline && now.saturating_duration_since(entry.last_seen) < self.idle
        });
        if let Ok(Some(previous)) = cookie(request) {
            entries.remove(&fingerprint(previous));
        }
        let key = fingerprint(session.expose());
        if entries.contains_key(&key) {
            return Err(Rejection::Unavailable);
        }
        if entries.len() >= self.capacity {
            return Err(Rejection::Capacity);
        }
        let view = View {
            csrf_token: csrf.expose().to_owned(),
            expires_at,
        };
        entries.insert(
            key,
            Entry {
                admin_fingerprint: fingerprint(admin.expose()),
                origin: origin.origin().ascii_serialization(),
                csrf,
                deadline,
                last_seen: now,
                expires_at,
            },
        );
        Ok((session, view, secure))
    }

    pub fn authorize(&self, request: &Request, admin: &SecretString) -> Result<(), Rejection> {
        if request.headers().contains_key(header::AUTHORIZATION) {
            return if crate::sidecar::bearer_matches(request, admin) {
                Ok(())
            } else {
                Err(Rejection::Unauthorized)
            };
        }
        if !request.uri().path().starts_with("/api/v1/") {
            return Err(Rejection::Unauthorized);
        }
        self.read(request, admin).map(|_| ())
    }

    pub fn read(&self, request: &Request, admin: &SecretString) -> Result<View, Rejection> {
        let raw = cookie(request)?.ok_or(Rejection::Unauthorized)?;
        let key = fingerprint(raw);
        let now = Instant::now();
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = entries.get_mut(&key) else {
            return Err(Rejection::Unauthorized);
        };
        if now >= entry.deadline
            || now.saturating_duration_since(entry.last_seen) >= self.idle
            || !ct_eq(&entry.admin_fingerprint, &fingerprint(admin.expose()))
        {
            entries.remove(&key);
            return Err(Rejection::Unauthorized);
        }
        let expected = reqwest::Url::parse(&entry.origin).map_err(|_| Rejection::Unauthorized)?;
        if !host_matches(request, &expected) {
            return Err(Rejection::Csrf);
        }
        if (!safe_method(request.method()) || request.headers().contains_key(header::ORIGIN))
            && checked_origin(request)?.origin() != expected.origin()
        {
            return Err(Rejection::Csrf);
        }
        if !safe_method(request.method()) {
            let csrf = single_header(request, CSRF_HEADER).ok_or(Rejection::Csrf)?;
            if !ct_eq(csrf.as_bytes(), entry.csrf.expose().as_bytes()) {
                return Err(Rejection::Csrf);
            }
        }
        entry.last_seen = now;
        Ok(View {
            csrf_token: entry.csrf.expose().to_owned(),
            expires_at: entry.expires_at,
        })
    }

    pub fn logout(&self, request: &Request, admin: &SecretString) -> Result<(), Rejection> {
        // A missing/expired cookie may still be cleared, but never across origins.
        let origin = checked_origin(request)?.origin().ascii_serialization();
        if request.method() != Method::DELETE {
            return Err(Rejection::Csrf);
        }
        let Some(raw) = cookie(request)? else {
            return Ok(());
        };
        let key = fingerprint(raw);
        let now = Instant::now();
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = entries.get(&key) else {
            return Ok(());
        };
        if entry.origin != origin {
            return Err(Rejection::Csrf);
        }
        if now >= entry.deadline
            || now.saturating_duration_since(entry.last_seen) >= self.idle
            || !ct_eq(&entry.admin_fingerprint, &fingerprint(admin.expose()))
        {
            entries.remove(&key);
            return Ok(());
        }
        let csrf = single_header(request, CSRF_HEADER).ok_or(Rejection::Csrf)?;
        if !ct_eq(csrf.as_bytes(), entry.csrf.expose().as_bytes()) {
            return Err(Rejection::Csrf);
        }
        entries.remove(&key);
        Ok(())
    }

    pub fn revoke_all(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn close(&self) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        self.closed.store(true, Ordering::Release);
        entries.clear();
    }
}

fn fingerprint(raw: &str) -> [u8; 32] {
    *blake3::hash(raw.as_bytes()).as_bytes()
}
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
fn safe_method(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

fn random_secret() -> Result<SecretString, Rejection> {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| Rejection::Unavailable)?;
    let mut raw = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(raw, "{byte:02x}");
    }
    Ok(SecretString::new(raw))
}

fn single_header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    let values = request.headers().get_all(name);
    if values.iter().count() != 1 {
        return None;
    }
    values.iter().next()?.to_str().ok()
}

fn cookie(request: &Request) -> Result<Option<&str>, Rejection> {
    let mut selected = None;
    for raw in request.headers().get_all(header::COOKIE) {
        let raw = raw.to_str().map_err(|_| Rejection::Unauthorized)?;
        for pair in raw.split(';') {
            let Some((name, value)) = pair.trim().split_once('=') else {
                continue;
            };
            if name.trim() != COOKIE_NAME {
                continue;
            }
            if selected.is_some()
                || value.len() != 64
                || !value.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(Rejection::Unauthorized);
            }
            selected = Some(value);
        }
    }
    Ok(selected)
}

fn host_matches(request: &Request, origin: &reqwest::Url) -> bool {
    single_header(request, header::HOST.as_str())
        .and_then(|host| reqwest::Url::parse(&format!("{}://{host}", origin.scheme())).ok())
        .is_some_and(|target| {
            target.username().is_empty()
                && target.password().is_none()
                && target.path() == "/"
                && target.query().is_none()
                && target.fragment().is_none()
                && target.origin() == origin.origin()
        })
}

pub fn checked_origin(request: &Request) -> Result<reqwest::Url, Rejection> {
    let origin = single_header(request, header::ORIGIN.as_str())
        .and_then(|raw| reqwest::Url::parse(raw).ok())
        .ok_or(Rejection::Csrf)?;
    if !matches!(origin.scheme(), "http" | "https")
        || !origin.has_host()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !host_matches(request, &origin)
    {
        return Err(Rejection::Csrf);
    }
    Ok(origin)
}

/// Error responses from unauthenticated navigations or failed Bearer logins
/// must not clear a browser's live Cookie. Custom browser headers require the
/// same-origin fetch path; the API does not grant cross-origin preflights.
pub fn may_clear_cookie(request: &Request) -> bool {
    if request.headers().contains_key(header::AUTHORIZATION)
        || (request.headers().contains_key(header::ORIGIN) && checked_origin(request).is_err())
    {
        return false;
    }
    single_header(request, CLIENT_HEADER) == Some("browser")
        || single_header(request, CSRF_HEADER)
            .is_some_and(|value| value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn session_cookie(secret: &SecretString, secure: bool) -> String {
    format!(
        "{COOKIE_NAME}={}; Path={COOKIE_PATH}; HttpOnly; SameSite=Strict{}",
        secret.expose(),
        if secure { "; Secure" } else { "" }
    )
}
pub fn clear_cookie() -> String {
    format!("{COOKIE_NAME}=; Path={COOKIE_PATH}; HttpOnly; SameSite=Strict; Max-Age=0")
}

#[cfg(test)]
mod tests;
