//! PlaybackInfo side-cache (architecture.md §3.3 "保守兼容模式"): the proxy
//! passes `PlaybackInfo` through untouched and remembers, per media server, how
//! `(item_id, media_source_id)` maps onto a Vane-managed `/p/…` URL. The cache
//! holds **paths only** — it never substitutes for the Layer-2 authorization.

use vane_core::{
    enums::DriverKind,
    ids::{Ext, MediaServerId, PlayKey, TaskId},
    strm::{self, InternalBase},
};

/// Mapping cache key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MappingKey {
    pub server: MediaServerId,
    pub item: String,
    /// `MediaSourceId` (None when the request carried none).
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

/// Pick the media source the client asked for: by `MediaSourceId` when present,
/// else the first managed one.
#[must_use]
pub fn select_source<'a>(
    sources: &'a [crate::auth::MediaSource],
    wanted_id: Option<&str>,
) -> Option<&'a crate::auth::MediaSource> {
    if let Some(id) = wanted_id {
        return sources.iter().find(|s| s.id.as_deref() == Some(id));
    }
    sources
        .iter()
        .find(|s| s.path.as_deref().is_some_and(|p| !p.is_empty()))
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

    #[test]
    fn source_selection_honours_media_source_id() {
        let sources = vec![
            crate::auth::MediaSource {
                id: Some("a".into()),
                path: Some("http://vane.lan:19798/p/115/aaa.mkv".into()),
            },
            crate::auth::MediaSource {
                id: Some("b".into()),
                path: Some("http://vane.lan:19798/p/115/bbb.mp4".into()),
            },
        ];
        assert_eq!(
            select_source(&sources, Some("b")).unwrap().id.as_deref(),
            Some("b")
        );
        assert_eq!(
            select_source(&sources, None).unwrap().id.as_deref(),
            Some("a")
        );
        assert!(select_source(&sources, Some("zzz")).is_none());
    }
}
