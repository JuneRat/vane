//! Library file categories and lifecycle wire values.
vane_core::str_enum! {
    /// `media_files.file_category`.
    pub enum FileCategory {
        /// Video (materialised as `.strm`).
        Video => "VIDEO",
        /// Subtitle sidecar.
        Subtitle => "SUBTITLE",
        /// NFO metadata.
        Nfo => "NFO",
        /// Poster / fanart / still.
        Image => "IMAGE",
    }
}

vane_core::str_enum! {
    /// `media_files.status` — write-ahead intent states included
    /// (database.md §4.1 state table).
    pub enum FileStatus {
        /// Write-ahead intent: about to be created on disk at `local_rel_path`.
        Writing => "WRITING",
        /// On disk and tracked.
        Active => "ACTIVE",
        /// Write-ahead intent: a non-clobbering move is in flight.
        Moving => "MOVING",
        /// Delete frozen by the budget; awaiting manual approval.
        DeleteFrozen => "DELETE_FROZEN",
        /// Deleted from disk; kept as history.
        Deleted => "DELETED",
        /// Never written: target path is occupied by an unmanaged file.
        ConflictCreate => "CONFLICT_CREATE",
        /// Move blocked: target path occupied; still holds the old path.
        ConflictMove => "CONFLICT_MOVE",
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_status_matches_database_state_table() {
        assert_eq!(
            FileStatus::ALL
                .iter()
                .map(|v| v.as_str())
                .collect::<Vec<_>>(),
            [
                "WRITING",
                "ACTIVE",
                "MOVING",
                "DELETE_FROZEN",
                "DELETED",
                "CONFLICT_CREATE",
                "CONFLICT_MOVE"
            ]
        );
    }
    #[test]
    fn library_enums_roundtrip_and_reject_unknown_values() {
        macro_rules! check {
            ($ty:ty) => {
                for value in <$ty>::ALL {
                    assert_eq!(value.as_str().parse::<$ty>().unwrap(), *value);
                    assert_eq!(value.to_string(), value.as_str());
                }
                assert!("unknown".parse::<$ty>().is_err());
            };
        }
        check!(FileCategory);
        check!(FileStatus);
    }
}
