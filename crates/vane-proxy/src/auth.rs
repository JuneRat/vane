//! Layer 2 — client user authorization (architecture.md §3.2).
//!
//! The oracle endpoint differs per dialect, and only one endpoint per dialect
//! enforces library permissions (Wave 0, Emby 4.9.5 and P2-0.2, Jellyfin
//! 10.10.7):
//! - **Emby**: `GET /emby/Items?Ids={id}&Fields=Path,MediaSources` —
//!   `TotalRecordCount == 1` means the token's user may see the item, `0`
//!   means forbidden. (`/emby/Items/{id}` does not exist and
//!   `/Users/{uid}/Items/{id}` answers 200 for a user without access.)
//! - **Jellyfin**: `GET /Items/{id}?Fields=Path,MediaSources` — the item
//!   object for a user who may see it, `404` otherwise. (`/Items?Ids=`
//!   returns the item for *every* authenticated user regardless of library
//!   access and must never be used.)
//!
//! `PlaybackInfo` and the stream endpoints do not check on either dialect
//! and must never be used for authorization.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use crate::mapping::AuthorizedItem;
use http::request::Parts;
use vane_core::{ids::MediaServerId, secret::SecretString};

/// One bounded cache entry per route, token and item. Serialise only the
/// publication of decisions, never the media server request.
#[derive(Default)]
pub(crate) struct Authorization {
    issued: u64,
    applied: u64,
    grant: Option<(Instant, Arc<AuthorizedItem>)>,
    play_refusals: u64,
    download_refusals: u64,
}

impl Authorization {
    pub fn current(&self, ttl: Duration) -> Option<Arc<AuthorizedItem>> {
        self.grant
            .as_ref()
            .filter(|(at, _)| at.elapsed() < ttl)
            .map(|(_, item)| Arc::clone(item))
    }

    // Do not cache action grants. Only track intervening refusals so that
    // a concurrent, older success cannot issue a link after a refusal.
    pub fn refusals(&self, action: MediaAction) -> u64 {
        match action {
            MediaAction::Play => self.play_refusals,
            MediaAction::Download => self.download_refusals,
        }
    }

    pub fn refuse(&mut self, action: MediaAction) {
        match action {
            MediaAction::Play => self.play_refusals += 1,
            MediaAction::Download => self.download_refusals += 1,
        }
    }

    pub fn still_current(
        &self,
        grant: &Arc<AuthorizedItem>,
        action: MediaAction,
        before: u64,
    ) -> bool {
        self.refusals(action) == before
            && self
                .grant
                .as_ref()
                .is_some_and(|(_, current)| Arc::ptr_eq(current, grant))
    }

    pub fn begin(&mut self) -> u64 {
        self.issued += 1;
        self.issued
    }

    pub fn apply(&mut self, ticket: u64, grant: Option<Arc<AuthorizedItem>>) -> bool {
        if ticket <= self.applied {
            return false;
        }
        self.applied = ticket;
        self.grant = grant.map(|item| (Instant::now(), item));
        true
    }
}

#[derive(Clone, Copy)]
pub(crate) enum MediaAction {
    Play,
    Download,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct EmbySession {
    pub device_id: Option<String>,
    pub user_id: Option<String>,
}

pub(crate) fn valid_user_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains('?')
        && !id.contains('#')
        && !id.contains("..")
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct CurrentUser {
    pub id: String,
    policy: Option<UserPolicy>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct UserPolicy {
    is_disabled: Option<bool>,
    enable_media_playback: Option<bool>,
    enable_content_downloading: Option<bool>,
}

impl CurrentUser {
    pub fn cacheable(&self) -> bool {
        let Some(policy) = &self.policy else {
            return false;
        };
        policy.is_disabled == Some(false)
            && (policy.enable_media_playback == Some(true)
                || policy.enable_content_downloading == Some(true))
    }

    pub fn permits(&self, action: MediaAction) -> bool {
        let Some(policy) = &self.policy else {
            return false;
        };
        policy.is_disabled == Some(false)
            && match action {
                MediaAction::Play => policy.enable_media_playback == Some(true),
                MediaAction::Download => policy.enable_content_downloading == Some(true),
            }
    }
}

/// Per-token user policy cache key: `(routing_namespace, media_server_id, blake3(token)[..16])`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct UserPolicyKey {
    pub routing: [u8; 32],
    pub server: MediaServerId,
    pub token_hash: [u8; 16],
}

impl UserPolicyKey {
    pub fn for_route(server: &crate::MediaServerRoute, token: &SecretString) -> Self {
        Self {
            routing: server.cache_namespace(),
            server: server.id,
            token_hash: blake3::hash(token.expose().as_bytes()).as_bytes()[..16]
                .try_into()
                .unwrap_or([0; 16]),
        }
    }
}

/// Short-TTL cache entry for `/Users/Me` identity and action permissions.
/// Uses monotonic tickets so a slow older success cannot overwrite a newer refusal.
#[derive(Default)]
pub(crate) struct UserPolicySlot {
    issued: u64,
    applied: u64,
    user: Option<(Instant, Arc<CurrentUser>)>,
}

impl UserPolicySlot {
    pub fn current(&self, ttl: Duration) -> Option<Arc<CurrentUser>> {
        self.user
            .as_ref()
            .filter(|(at, _)| at.elapsed() < ttl)
            .map(|(_, user)| Arc::clone(user))
    }

    pub fn begin(&mut self) -> u64 {
        self.issued += 1;
        self.issued
    }

    pub fn apply(&mut self, ticket: u64, user: Option<Arc<CurrentUser>>) -> bool {
        if ticket <= self.applied {
            return false;
        }
        self.applied = ticket;
        self.user = user.map(|u| (Instant::now(), u));
        true
    }
}

/// Authorization cache key: `(media_server_id, blake3(token)[..16], item_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AuthKey {
    pub routing: [u8; 32],
    pub server: MediaServerId,
    pub token_hash: [u8; 16],
    pub item: String,
}

impl AuthKey {
    /// Build the key for a server/token/item triple.
    pub fn new(server: MediaServerId, token: &SecretString, item: &str) -> Self {
        Self {
            routing: [0; 32],
            server,
            token_hash: blake3::hash(token.expose().as_bytes()).as_bytes()[..16]
                .try_into()
                .unwrap_or([0; 16]),
            item: item.to_owned(),
        }
    }

    pub fn for_route(server: &crate::MediaServerRoute, token: &SecretString, item: &str) -> Self {
        let mut key = Self::new(server.id, token, item);
        key.routing = server.cache_namespace();
        key
    }
}

/// Extract the client's token from, in order: `api_key` query, `X-Emby-Token`,
/// `X-MediaBrowser-Token`, `Authorization` / `X-Emby-Authorization`
/// (`MediaBrowser …Token="x"` or `Token=x`, or `Bearer x`). Query and header
/// names are matched ASCII-case-insensitively (`ApiKey=`, `static=` …).
pub fn extract_client_token(parts: &Parts) -> Option<SecretString> {
    let query = parts.uri.query().unwrap_or("");
    // Both `api_key` (underscore) and `ApiKey` (no underscore) are in the wild.
    if let Some(v) =
        crate::query_param(query, "api_key").or_else(|| crate::query_param(query, "apikey"))
    {
        return Some(SecretString::new(percent_decode(v)));
    }
    for header in ["x-emby-token", "x-mediabrowser-token"] {
        if let Some(v) = parts
            .headers
            .get(header)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
        {
            return Some(SecretString::new(v));
        }
    }
    for header in ["authorization", "x-emby-authorization"] {
        if let Some(v) = parts.headers.get(header).and_then(|v| v.to_str().ok())
            && let Some(token) = parse_authorization_token(v)
        {
            return Some(SecretString::new(token));
        }
    }
    None
}

/// Pull a token out of an `Authorization`-style header value.
#[must_use]
pub fn parse_authorization_token(value: &str) -> Option<String> {
    let value = value.trim();
    let rest = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("MediaBrowser "))
        .map(str::trim)
        .unwrap_or(value);
    // A bare token (no scheme, no spaces); anything like `Basic …` is a scheme we do not honour.
    if !rest.is_empty() && !rest.contains('=') && !rest.contains(char::is_whitespace) {
        return Some(rest.to_owned());
    }
    // `Client="c", Device="d", Token="abc", UserId="u"` or `Token=abc`
    for part in rest.split(',') {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case("token") {
            let v = v.trim().trim_matches('"');
            if !v.is_empty() {
                return Some(v.to_owned());
            }
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(b) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::Request;

    fn parts(uri: &str, headers: &[(&str, &str)]) -> Parts {
        let mut b = Request::builder().uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        b.body(()).unwrap().into_parts().0
    }

    #[test]
    fn token_extraction_covers_every_emby_jellyfin_form() {
        assert_eq!(
            extract_client_token(&parts("/emby/Videos/1/stream?api_key=abc&Static=true", &[]))
                .unwrap()
                .expose(),
            "abc"
        );
        assert_eq!(
            extract_client_token(&parts("/Videos/1/stream", &[("X-Emby-Token", "t1")]))
                .unwrap()
                .expose(),
            "t1"
        );
        assert_eq!(
            extract_client_token(&parts("/", &[("X-MediaBrowser-Token", "t2")]))
                .unwrap()
                .expose(),
            "t2"
        );
        assert_eq!(
            extract_client_token(&parts(
                "/",
                &[(
                    "Authorization",
                    "MediaBrowser Client=\"c\", Device=\"d\", Token=\"t3\", UserId=\"u\""
                )]
            ))
            .unwrap()
            .expose(),
            "t3"
        );
        assert_eq!(
            extract_client_token(&parts(
                "/",
                &[("X-Emby-Authorization", "MediaBrowser Token=t4")]
            ))
            .unwrap()
            .expose(),
            "t4"
        );
        assert_eq!(
            extract_client_token(&parts("/", &[("Authorization", "Bearer t5")]))
                .unwrap()
                .expose(),
            "t5"
        );
        assert!(extract_client_token(&parts("/Videos/1/stream", &[])).is_none());
        assert!(extract_client_token(&parts("/Videos/1/stream?api_key=", &[])).is_none());
        assert!(
            extract_client_token(&parts("/", &[("Authorization", "Basic dXNlcjpwYXNz")])).is_none()
        );
        assert_eq!(
            extract_client_token(&parts("/x?api_key=a%2Bb%3Dc", &[]))
                .unwrap()
                .expose(),
            "a+b=c"
        );
        assert_eq!(
            extract_client_token(&parts("/Videos/42/stream?ApiKey=ci&static=true", &[]))
                .unwrap()
                .expose(),
            "ci",
            "parameter names are case-insensitive"
        );
        assert!(
            extract_client_token(&parts("/Videos/42/stream?api_key=&X-Emby-Token=", &[])).is_none(),
            "empty values never count as a token"
        );
    }
}
