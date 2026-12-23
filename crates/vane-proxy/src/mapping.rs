//! Only the requesting user's permission response selects direct-play sources.
//! Shared playback hints are used solely to prioritise transcodes.

use std::collections::HashMap;

use vane_core::{
    enums::DriverKind,
    ids::{Ext, MediaServerId, PlayKey, TaskId},
    strm::{self, InternalBase},
};

/// One immutable oracle result. Missing IDs are unknown, while listed
/// local / foreign paths are known origins and may be passed through.
pub(crate) struct AuthorizedItem {
    pub task: Option<TaskId>,
    pub sources: HashMap<Option<String>, Option<ManagedSource>>,
}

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
    pub user_id: vane_core::ids::UserIdentity,
    pub ext: Ext,
    /// Task inferred from `Item.Path` through `path_prefix_map` and task roots.
    pub task: Option<TaskId>,
}

/// Match an exact configured base and parse its entire raw path.
#[must_use]
pub fn extract_managed(bases: &[InternalBase], path: &str) -> Option<strm::PlayRef> {
    bases
        .iter()
        .find_map(|base| strm::parse_p_path(path.strip_prefix(base.as_str())?).ok())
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
        let r = extract_managed(
            &bases,
            "http://192.168.1.10:19798/p/115/42/dtctprlmfkl4exiok.mkv",
        )
        .unwrap();
        assert_eq!(r.user_id.as_str(), "42");
        assert_eq!(r.driver, DriverKind::Open115);
        assert_eq!(r.play_key.as_str(), "dtctprlmfkl4exiok");
        assert_eq!(r.ext.as_str(), "mkv");
        assert!(extract_managed(&bases, "http://vane.lan:19798/api/115/x.mkv").is_none());
        assert!(
            extract_managed(&bases, "/media/movies/Movie.mkv").is_none(),
            "local files are never managed"
        );
        assert!(
            extract_managed(&bases, "http://other:19798/p/115/42/x.mkv").is_none(),
            "unknown base"
        );
    }
}
