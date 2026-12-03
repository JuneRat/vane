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

use http::request::Parts;
use vane_core::{ids::MediaServerId, secret::SecretString};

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

/// A `MediaSource` reported by upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSource {
    /// Upstream media source id (used by the `MediaSourceId` query parameter).
    pub id: Option<String>,
    /// Path: filesystem path for local files, the `.strm` URL for managed items.
    pub path: Option<String>,
}

/// What upstream told us about the item the client asked for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemLookup {
    /// The oracle returned exactly one item (Emby `TotalRecordCount == 1`, or
    /// Jellyfin's single-item object).
    pub visible: bool,
    /// `Items[0].Path` — the `.strm` filesystem path as the media server sees it.
    pub path: Option<String>,
    /// `Items[0].MediaSources`.
    pub sources: Vec<MediaSource>,
}

/// Failure of the authorization lookup itself (upstream unreachable / non-2xx).
#[derive(Debug, thiserror::Error)]
#[error("authorization lookup failed: {0}")]
pub struct LookupUnavailable(pub String);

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

/// Build the upstream lookup request for one item: the oracle endpoint with the
/// fields needed to infer the task and extract the managed `/p/` source.
///
/// The endpoint follows the server dialect because that is where the two
/// servers differ in *what they enforce* (see the module notes): Emby answers
/// the permission-checked collection query `/emby/Items?Ids=`, Jellyfin the
/// permission-checked single-item `GET /Items/{id}`. A hard-coded shape would
/// either 404 on Jellyfin (turning playback into NAS relay) or — worse —
/// trust a leaking `Items?Ids=` on Jellyfin and 302 users who must be refused.
#[must_use]
pub fn lookup_url(
    upstream: &vane_core::entity::UpstreamUrl,
    kind: vane_core::enums::ServerKind,
    item_id: &str,
) -> String {
    let encoded = percent_encode_path(item_id);
    match kind {
        vane_core::enums::ServerKind::Emby => format!(
            "{}/emby/Items?Ids={encoded}&Fields=Path,MediaSources",
            upstream.as_str()
        ),
        vane_core::enums::ServerKind::Jellyfin => format!(
            "{}/Items/{encoded}?Fields=Path,MediaSources",
            upstream.as_str()
        ),
    }
}

fn percent_encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Parse the oracle response into an [`ItemLookup`], strictly by dialect.
///
/// The shape is *not* guessed from the body: a Jellyfin 10.10 half-error body
/// such as `{"Id": null}` or `{"Id": ""}` must never be mistaken for a
/// visible item, and an Emby collection must never be read as a bare item.
/// - **Emby** (`/emby/Items?Ids=`): visible iff `TotalRecordCount == 1` *and*
///   `Items[0]` exists; `0` (or anything else) means forbidden.
/// - **Jellyfin** (`/Items/{id}`): the bare item object is visible iff `Id` is
///   a non-empty string (the server already refused invisible items with 404).
///
/// Every refusal yields the default (not visible, no paths) lookup.
pub fn parse_lookup(
    kind: vane_core::enums::ServerKind,
    body: &[u8],
) -> Result<ItemLookup, LookupUnavailable> {
    let v: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| LookupUnavailable(format!("non-JSON body: {e}")))?;
    let item: Option<&serde_json::Value> = match kind {
        vane_core::enums::ServerKind::Emby => {
            let count = v
                .get("TotalRecordCount")
                .and_then(serde_json::Value::as_u64);
            if count != Some(1) {
                return Ok(ItemLookup::default());
            }
            v.get("Items")
                .and_then(serde_json::Value::as_array)
                .and_then(|items| items.first())
        }
        vane_core::enums::ServerKind::Jellyfin => {
            let id = v
                .get("Id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|s| !s.is_empty());
            if !id {
                return Ok(ItemLookup::default());
            }
            Some(&v)
        }
    };
    let Some(item) = item else {
        return Ok(ItemLookup::default());
    };
    let path = item
        .get("Path")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let sources = item
        .get("MediaSources")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .map(|s| MediaSource {
                    id: s
                        .get("Id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    path: s
                        .get("Path")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                })
                .collect()
        })
        .unwrap_or_default();
    // Only a dialect-validated item reaches this point: it is visible by
    // construction (every refusal returned the default above).
    Ok(ItemLookup {
        visible: true,
        path,
        sources,
    })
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

    #[test]
    fn oracle_response_parsing_is_strict_per_dialect() {
        use vane_core::enums::ServerKind::{Emby, Jellyfin};
        let ok = parse_lookup(Emby, r#"{"TotalRecordCount":1,"Items":[{"Id":"3279","Path":"/media/strm/影视/电影/VaneSpike (2026)/VaneSpike.strm","MediaSources":[{"Id":"mediasource_3277","Path":"http://vane.lan:19798/p/115/dtctprlmfkl4exiok.mkv"}]}]}"#.as_bytes()).unwrap();
        assert!(ok.visible);
        assert_eq!(ok.sources.len(), 1);
        assert_eq!(ok.sources[0].id.as_deref(), Some("mediasource_3277"));
        let denied = parse_lookup(Emby, br#"{"TotalRecordCount":0,"Items":[]}"#).unwrap();
        assert!(!denied.visible && denied.sources.is_empty());
        assert!(parse_lookup(Emby, b"<html>").is_err());
        // Emby is strict about the count: a body without `TotalRecordCount`
        // (even with Items), a count of 2, or a non-numeric count is not a
        // visibility proof, nor is a count of 1 without an item to back it.
        for body in [
            r#"{"Items":[{"Id":"3279"}]}"#,
            r#"{"TotalRecordCount":2,"Items":[{"Id":"1"},{"Id":"2"}]}"#,
            r#"{"TotalRecordCount":"1","Items":[{"Id":"3279"}]}"#,
            r#"{"TotalRecordCount":1,"Items":[]}"#,
            r#"{"TotalRecordCount":1}"#,
        ] {
            let lookup = parse_lookup(Emby, body.as_bytes()).unwrap();
            assert!(!lookup.visible, "Emby must refuse {body}");
            assert!(lookup.path.is_none() && lookup.sources.is_empty());
        }
        // An Emby collection is never read as a bare Jellyfin item and vice
        // versa: the dialect decides the shape, not the body.
        assert!(
            !parse_lookup(
                Jellyfin,
                br#"{"TotalRecordCount":1,"Items":[{"Id":"3279","Path":"/x.strm"}]}"#
            )
            .unwrap()
            .visible
        );
        assert!(
            !parse_lookup(Emby, br#"{"Id":"3279","Path":"/x.strm"}"#)
                .unwrap()
                .visible
        );
        // Jellyfin's single-item oracle: the bare object is the visible answer,
        // and only a non-empty string `Id` counts — `{"Id": null}` / `{"Id": ""}`
        // (a half-error body that still parses) and error bodies are not.
        let jf = parse_lookup(Jellyfin, br#"{"Id":"73b0af66","Path":"/media/strm/vane-e2e/Movie (2024).strm","MediaSources":[{"Id":"73b0af66","Path":"http://vane.lan:19798/p/115/evl9ry.mkv"}]}"#).unwrap();
        assert!(
            jf.visible
                && jf.sources.len() == 1
                && jf.sources[0]
                    .path
                    .as_deref()
                    .is_some_and(|p| p.ends_with("/p/115/evl9ry.mkv"))
        );
        for body in [
            r#"{"Id":null,"Path":"/x.strm"}"#,
            r#"{"Id":"","Path":"/x.strm"}"#,
            r#"{"Id":42,"Path":"/x.strm"}"#,
            r#"{"Path":"/x.strm","MediaSources":[{"Id":"ms1","Path":"/p/115/x.mkv"}]}"#,
            r#"{"error":"not found"}"#,
        ] {
            let lookup = parse_lookup(Jellyfin, body.as_bytes()).unwrap();
            assert!(!lookup.visible, "Jellyfin must refuse {body}");
            assert!(lookup.path.is_none() && lookup.sources.is_empty());
        }
        assert!(parse_lookup(Jellyfin, b"<html>").is_err());
        let up = vane_core::entity::UpstreamUrl::new("http://emby:8096").unwrap();
        assert_eq!(
            lookup_url(&up, vane_core::enums::ServerKind::Emby, "42"),
            "http://emby:8096/emby/Items?Ids=42&Fields=Path,MediaSources"
        );
        assert_eq!(
            lookup_url(&up, vane_core::enums::ServerKind::Jellyfin, "42"),
            "http://emby:8096/Items/42?Fields=Path,MediaSources",
            "Jellyfin: permission-checked single item, no /emby prefix"
        );
    }
}
