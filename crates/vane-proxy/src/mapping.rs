//! PlaybackInfo side-cache (architecture.md §3.3 "保守兼容模式"): the proxy
//! passes `PlaybackInfo` through untouched and remembers, per media server, how
//! `(item_id, media_source_id)` maps onto a Vane-managed `/p/…` URL. The cache
//! holds **paths only** — it never substitutes for the Layer-2 authorization.
//!
//! Entries are `Option<ManagedSource>`: a `None` value is a negative entry
//! ("this source is a local file / foreign URL"), written by the oracle so such
//! items pass through without re-querying it on every Range request.

use vane_core::{
    enums::DriverKind,
    ids::{Ext, MediaServerId, PlayKey, TaskId},
    strm::{self, InternalBase},
};

/// Mapping cache key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MappingKey {
    pub routing: [u8; 32],
    pub server: MediaServerId,
    pub item: String,
    /// `MediaSourceId` (None when the request carried none — the item's default).
    pub source: Option<String>,
}

/// A managed source extracted from upstream `MediaSources[].Path`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedSource {
    pub driver: DriverKind,
    pub play_key: PlayKey,
    pub ext: Option<Ext>,
    /// Task inferred from `Item.Path` through `path_prefix_map` and task roots.
    pub task: Option<TaskId>,
    /// The original `/p/` URL as upstream reported it.
    pub raw_url: String,
}

/// Recognise a Vane-managed URL under any configured base and parse its
/// `/p/{driver}/{play_key}.{ext}` tail.
#[must_use]
pub fn extract_managed(
    bases: &[InternalBase],
    path: &str,
) -> Option<(DriverKind, PlayKey, Option<Ext>)> {
    let refs: Vec<&InternalBase> = bases.iter().collect();
    if !strm::looks_like_managed_url(path, &refs) {
        return None;
    }
    let (_, tail) = path.rsplit_once("/p/")?;
    strm::parse_p_path(&format!("/p/{tail}"))
        .ok()
        .map(|r| (r.driver, r.play_key, r.ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_urls_are_recognised_under_every_base() {
        let bases = [
            InternalBase::new("http://vane.lan:19798").unwrap(),
            InternalBase::new("http://192.168.1.10:19798").unwrap(),
        ];
        let (d, k, e) = extract_managed(
            &bases,
            "http://192.168.1.10:19798/p/115/dtctprlmfkl4exiok.mkv",
        )
        .unwrap();
        assert_eq!(d, DriverKind::Open115);
        assert_eq!(k.as_str(), "dtctprlmfkl4exiok");
        assert_eq!(e.map(|x| x.as_str().to_owned()).as_deref(), Some("mkv"));
        assert!(extract_managed(&bases, "http://vane.lan:19798/api/115/x.mkv").is_none());
        assert!(
            extract_managed(&bases, "/media/movies/Movie.mkv").is_none(),
            "local files are never managed"
        );
        assert!(
            extract_managed(&bases, "http://other:19798/p/115/x.mkv").is_none(),
            "unknown base"
        );
    }
}
