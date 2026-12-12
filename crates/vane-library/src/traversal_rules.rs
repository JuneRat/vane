//! Incremental watermarks and fixed-root ancestry interpretation.
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use vane_cloud::driver::PathNode;
#[derive(Debug, Clone, PartialEq)]
pub struct DirectoryRecord {
    pub dir_id: String,
    pub parent_dir_id: Option<String>,
    pub remote_rel_path: String,
    pub remote_mtime: Option<time::OffsetDateTime>,
}
/// Resume cursor of an `INCREMENTAL` run, stored as `sync_runs.bfs_checkpoint`
/// with every staged page (same page-level atomic contract as the BFS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffsetCheckpoint {
    /// Offset of the first page that is not committed yet.
    pub next_offset: u64,
}

/// Earliest `user_utime` an incremental run still lists: the watermark minus
/// the safety margin. Without a watermark (`None`) nothing is cut off — the
/// production caller always supplies the original run start when no watermark exists.
pub fn stop_threshold(
    watermark: Option<OffsetDateTime>,
    margin: std::time::Duration,
) -> OffsetDateTime {
    let margin = time::Duration::try_from(margin).unwrap_or_else(|_| time::Duration::minutes(10));
    watermark.map_or(OffsetDateTime::UNIX_EPOCH, |w| w - margin)
}

/// Whether the listing may stop at an entry stamped `upt`. The flat listing is
/// newest first, so the first entry below the threshold means every later
/// one is too. Entries without a timestamp never stop the run (they cannot
/// be judged) and are simply processed.
pub fn reached_watermark(upt: Option<OffsetDateTime>, threshold: OffsetDateTime) -> bool {
    upt.is_some_and(|t| t < threshold)
}

/// What the wire's `path[]` says about a directory relative to the task root.
#[derive(Debug, PartialEq)]
pub enum Chain {
    /// The chain passes through the root and ends with the directory itself
    /// (Wave 0 shape): its relative path, plus every node from the root down
    /// as snapshot records.
    Inside {
        rel_path: String,
        records: Vec<DirectoryRecord>,
    },
    /// The chain passes through the root but holds ancestors only — no node
    /// is the directory itself. Everything below the root is known except
    /// the directory's own name, which `parent_id` (the last node) holds.
    ParentOnly {
        parent_id: String,
        records: Vec<DirectoryRecord>,
    },
    /// The root is not an ancestor of the directory: fail closed.
    Outside,
}

/// Interpret an ancestor chain for `dir_id` against the task root. Pure.
pub fn interpret_chain(chain: &[PathNode], dir_id: &str, root_id: &str) -> Chain {
    let Some(root_pos) = chain.iter().position(|n| n.cid == root_id) else {
        return Chain::Outside;
    };
    let mut records = Vec::new();
    let mut parent: Option<String> = None;
    let mut rel = String::new();
    for (i, node) in chain.iter().enumerate().skip(root_pos) {
        if i > root_pos {
            rel = if rel.is_empty() {
                node.name.clone()
            } else {
                format!("{rel}/{}", node.name)
            };
        }
        records.push(DirectoryRecord {
            dir_id: node.cid.clone(),
            parent_dir_id: parent.clone(),
            remote_rel_path: rel.clone(),
            remote_mtime: None,
        });
        parent = Some(node.cid.clone());
    }
    if chain.last().is_some_and(|n| n.cid == dir_id) {
        return Chain::Inside {
            rel_path: rel,
            records,
        };
    }
    Chain::ParentOnly {
        parent_id: parent.unwrap_or_default(),
        records,
    }
}

pub fn join_rel(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn node(cid: &str, name: &str) -> PathNode {
        PathNode {
            cid: cid.to_owned(),
            name: name.to_owned(),
        }
    }

    fn record(cid: &str, parent: Option<&str>, rel: &str) -> DirectoryRecord {
        DirectoryRecord {
            dir_id: cid.to_owned(),
            parent_dir_id: parent.map(str::to_owned),
            remote_rel_path: rel.to_owned(),
            remote_mtime: None,
        }
    }

    #[test]
    fn early_stop_is_the_first_entry_below_watermark_minus_margin() {
        let wm = OffsetDateTime::from_unix_timestamp(1_800_000).unwrap();
        let ten = Duration::from_secs(600);
        let threshold = stop_threshold(Some(wm), ten);
        assert_eq!(threshold, wm - time::Duration::minutes(10));
        // Exactly at the threshold: still listed (strictly older stops).
        assert!(!reached_watermark(Some(threshold), threshold));
        assert!(!reached_watermark(Some(wm), threshold));
        assert!(reached_watermark(
            Some(threshold - time::Duration::seconds(1)),
            threshold
        ));
        // No timestamp: cannot be judged, never stops the run.
        assert!(!reached_watermark(None, threshold));
        // Without a watermark nothing is cut off.
        assert_eq!(
            stop_threshold(None, Duration::from_secs(600)),
            OffsetDateTime::UNIX_EPOCH
        );
    }

    #[test]
    fn self_inclusive_chain_yields_rel_path_and_snapshot_records() {
        let chain = [
            node("0", "根目录"),
            node("278520080439585", "媒体库"),
            node("3531545733687674737", "电影"),
        ];
        assert_eq!(
            interpret_chain(&chain, "3531545733687674737", "278520080439585"),
            Chain::Inside {
                rel_path: "电影".to_owned(),
                records: vec![
                    record("278520080439585", None, ""),
                    record("3531545733687674737", Some("278520080439585"), "电影"),
                ]
            },
            "the task root may be any directory: nodes above it are ignored"
        );
        assert_eq!(
            interpret_chain(&chain, "3531545733687674737", "0"),
            Chain::Inside {
                rel_path: "媒体库/电影".to_owned(),
                records: vec![
                    record("0", None, ""),
                    record("278520080439585", Some("0"), "媒体库"),
                    record(
                        "3531545733687674737",
                        Some("278520080439585"),
                        "媒体库/电影"
                    ),
                ]
            }
        );
    }

    #[test]
    fn ancestors_only_chain_asks_for_the_parent_listing() {
        let chain = [node("0", "根目录"), node("278520080439585", "媒体库")];
        assert_eq!(
            interpret_chain(&chain, "3531545733687674737", "0"),
            Chain::ParentOnly {
                parent_id: "278520080439585".to_owned(),
                records: vec![
                    record("0", None, ""),
                    record("278520080439585", Some("0"), "媒体库"),
                ]
            }
        );
    }

    #[test]
    fn chain_without_the_task_root_is_refused() {
        let chain = [node("0", "根目录"), node("999", "别处")];
        assert_eq!(
            interpret_chain(&chain, "999", "278520080439585"),
            Chain::Outside,
            "the root is not an ancestor: never materialise"
        );
        assert_eq!(interpret_chain(&[], "999", "0"), Chain::Outside);
    }

    #[test]
    fn rel_paths_join_without_a_leading_separator_at_the_root() {
        assert_eq!(join_rel("", "Movie.mkv"), "Movie.mkv");
        assert_eq!(
            join_rel("Movies/2024", "Movie.mkv"),
            "Movies/2024/Movie.mkv"
        );
    }
}
