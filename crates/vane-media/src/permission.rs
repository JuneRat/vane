//! Media permission oracle dialects and authenticated item facts.
/// A `MediaSource` reported by upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSource {
    /// Upstream media source id (used by the `MediaSourceId` query parameter).
    id: Option<String>,
    /// Path: filesystem path for local files, the `.strm` URL for managed items.
    path: Option<String>,
}

/// What upstream told us about the item the client asked for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemLookup {
    /// The oracle returned exactly one item (Emby `TotalRecordCount == 1`, or
    /// Jellyfin's single-item object).
    visible: bool,
    /// `Items[0].Path` — the `.strm` filesystem path as the media server sees it.
    path: Option<String>,
    /// `Items[0].MediaSources`.
    sources: Vec<MediaSource>,
}

/// Invalid permission response; transport failures remain owned by the caller.
#[derive(Debug, thiserror::Error)]
#[error("invalid media permission response")]
pub struct LookupUnavailable;

impl MediaSource {
    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }
}
impl ItemLookup {
    pub fn visible(&self) -> bool {
        self.visible
    }
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }
    pub fn sources(&self) -> &[MediaSource] {
        &self.sources
    }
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
    kind: crate::ServerKind,
    item_id: &str,
) -> String {
    let encoded = percent_encode_path(item_id);
    match kind {
        crate::ServerKind::Emby => format!(
            "{}/emby/Items?Ids={encoded}&Fields=Path,MediaSources",
            upstream.as_str()
        ),
        crate::ServerKind::Jellyfin => format!(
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
#[cfg(test)]
fn parse_lookup(kind: crate::ServerKind, body: &[u8]) -> Result<ItemLookup, LookupUnavailable> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| LookupUnavailable)?;
    Ok(parse_value(kind, &value))
}
fn parse_value(kind: crate::ServerKind, v: &serde_json::Value) -> ItemLookup {
    let item: Option<&serde_json::Value> = match kind {
        crate::ServerKind::Emby => {
            let count = v
                .get("TotalRecordCount")
                .and_then(serde_json::Value::as_u64);
            if count != Some(1) {
                return ItemLookup::default();
            }
            v.get("Items")
                .and_then(serde_json::Value::as_array)
                .filter(|items| items.len() == 1)
                .and_then(|items| items.first())
        }
        crate::ServerKind::Jellyfin => {
            let id = v
                .get("Id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|s| !s.is_empty());
            if !id {
                return ItemLookup::default();
            }
            Some(v)
        }
    };
    let Some(item) = item else {
        return ItemLookup::default();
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
    ItemLookup {
        visible: true,
        path,
        sources,
    }
}

/// Authenticate the response shape and the exact requested item identity.
/// Refused or mismatched facts carry no paths into the playback caches.
pub fn lookup_response(
    kind: crate::ServerKind,
    requested: &str,
    body: &[u8],
) -> Result<ItemLookup, LookupUnavailable> {
    let value: serde_json::Value = serde_json::from_slice(body).map_err(|_| LookupUnavailable)?;
    let item = match kind {
        crate::ServerKind::Emby => value
            .get("Items")
            .and_then(serde_json::Value::as_array)
            .filter(|items| items.len() == 1)
            .and_then(|items| items.first()),
        crate::ServerKind::Jellyfin => Some(&value),
    };
    if requested.is_empty()
        || item
            .and_then(|item| item.get("Id"))
            .and_then(serde_json::Value::as_str)
            != Some(requested)
    {
        return Ok(ItemLookup::default());
    }
    Ok(parse_value(kind, &value))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    #[test]
    fn oracle_response_parsing_is_strict_per_dialect() {
        use crate::ServerKind::{Emby, Jellyfin};
        let ok = parse_lookup(Emby, r#"{"TotalRecordCount":1,"Items":[{"Id":"3279","Path":"/media/strm/影视/电影/VaneSpike (2026)/VaneSpike.strm","MediaSources":[{"Id":"mediasource_3277","Path":"http://vane.lan:19798/p/115/42/dtctprlmfkl4exiok.mkv"}]}]}"#.as_bytes()).unwrap();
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
        let jf = parse_lookup(Jellyfin, br#"{"Id":"73b0af66","Path":"/media/strm/vane-e2e/Movie (2024).strm","MediaSources":[{"Id":"73b0af66","Path":"http://vane.lan:19798/p/115/42/evl9ry.mkv"}]}"#).unwrap();
        assert!(
            jf.visible
                && jf.sources.len() == 1
                && jf.sources[0]
                    .path
                    .as_deref()
                    .is_some_and(|p| p.ends_with("/p/115/42/evl9ry.mkv"))
        );
        for body in [
            r#"{"Id":null,"Path":"/x.strm"}"#,
            r#"{"Id":"","Path":"/x.strm"}"#,
            r#"{"Id":42,"Path":"/x.strm"}"#,
            r#"{"Path":"/x.strm","MediaSources":[{"Id":"ms1","Path":"/p/115/42/x.mkv"}]}"#,
            r#"{"error":"not found"}"#,
        ] {
            let lookup = parse_lookup(Jellyfin, body.as_bytes()).unwrap();
            assert!(!lookup.visible, "Jellyfin must refuse {body}");
            assert!(lookup.path.is_none() && lookup.sources.is_empty());
        }
        assert!(parse_lookup(Jellyfin, b"<html>").is_err());
        let up = vane_core::entity::UpstreamUrl::new("http://emby:8096").unwrap();
        assert_eq!(
            lookup_url(&up, crate::ServerKind::Emby, "42"),
            "http://emby:8096/emby/Items?Ids=42&Fields=Path,MediaSources"
        );
        assert_eq!(
            lookup_url(&up, crate::ServerKind::Jellyfin, "42"),
            "http://emby:8096/Items/42?Fields=Path,MediaSources",
            "Jellyfin: permission-checked single item, no /emby prefix"
        );
    }
    #[test]
    fn mismatched_items_never_authorize_or_supply_paths() {
        for (kind, body) in [
            (
                crate::ServerKind::Emby,
                br#"{"TotalRecordCount":1,"Items":[{"Id":"other","Path":"/secret"}]}"#.as_slice(),
            ),
            (
                crate::ServerKind::Jellyfin,
                br#"{"Id":"other","Path":"/secret"}"#.as_slice(),
            ),
        ] {
            let answer = lookup_response(kind, "requested", body).unwrap();
            assert!(!answer.visible());
            assert!(answer.path().is_none());
            assert!(answer.sources().is_empty());
        }
        assert!(
            !lookup_response(
                crate::ServerKind::Emby,
                "expected",
                br#"{"TotalRecordCount":1,"Items":[{"Id":"expected"},{"Id":"other"}]}"#
            )
            .unwrap()
            .visible()
        );
        assert!(
            !lookup_response(crate::ServerKind::Jellyfin, "", br#"{"Id":""}"#)
                .unwrap()
                .visible()
        );
    }
}
