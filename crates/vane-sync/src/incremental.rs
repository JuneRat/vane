//! `INCREMENTAL` runs (architecture.md §6.1, P2-1.3): the flat
//! reverse-chronological listing of the task root, newest `user_utime`
//! first, stopped as soon as an entry is older than the watermark minus the
//! safety margin. The run stages new arrivals exactly like a `FULL` scan and
//! hands them to the shared materialisation phase.
//!
//! What it is and is not (P2-0.2 measurements):
//! - the flat listing returns **files only**, every level of the subtree, each
//!   identified by its `pid` alone; a file's relative path is
//!   `<parent rel path>/<name>` where the parent comes from a live chain;
//! - each `pid` is resolved once per run with **one** `path[]`
//!   query (O(1) whatever the depth); the chain is verified to pass through
//!   the task root — otherwise every file under it is skipped (fail-closed,
//!   never materialised) — and the verified part is backfilled into
//!   `cloud_dirs`; the answer is cached for the rest of the run;
//! - `user_utime` is written by uploads, instant uploads and copies only:
//!   renames, moves and deletes are **not** seen here and are left to the
//!   event hints and manual directory reconciliation. Nothing in this module ever advances
//!   `missing_scans` or deletes;
//! - the watermark is advanced, monotonically, only after a zero-error run.
//!
//! A `429` pauses the run with its page offset as the checkpoint; the
//! scheduler resumes it after the cooldown and the listing continues at the
//! same page.

use std::{collections::HashMap, sync::Mutex};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use vane_core::ids::FileId;
use vane_db::{
    repos::cloud_dirs,
    rows::{CloudDirRecord, StagedItem},
};
use vane_drivers::{ListPage, PathNode};
use vane_library::enums::FileCategory;

use crate::{
    error::Result,
    pipeline::{DriverOutcome, ListingResult, PageResult, RunCtx, Stop},
};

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
pub(crate) fn stop_threshold(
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
pub(crate) fn reached_watermark(upt: Option<OffsetDateTime>, threshold: OffsetDateTime) -> bool {
    upt.is_some_and(|t| t < threshold)
}

/// Per-run incremental state.
pub(crate) struct State {
    /// Entries older than this are not listed (early stop).
    pub threshold: OffsetDateTime,
    /// Parent resolution by pid, including the reason for a refusal
    /// (outside the task root, or unresolvable). Both answers are cached so
    /// one directory costs at most one lookup per run however many new files
    /// it holds.
    parents: Mutex<HashMap<String, Parent>>,
}

impl State {
    pub(crate) fn new(threshold: OffsetDateTime) -> Self {
        Self {
            threshold,
            parents: Mutex::new(HashMap::new()),
        }
    }

    fn cached(&self, pid: &str) -> Option<Parent> {
        self.parents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(pid)
            .cloned()
    }

    fn remember(&self, pid: &str, parent: Parent) {
        self.parents
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pid.to_owned(), parent);
    }
}

/// What the wire's `path[]` says about a directory relative to the task root.
#[derive(Debug, PartialEq)]
pub(crate) enum Chain {
    /// The chain passes through the root and ends with the directory itself
    /// (Wave 0 shape): its relative path, plus every node from the root down
    /// as snapshot records.
    Inside {
        rel_path: String,
        records: Vec<CloudDirRecord>,
    },
    /// The chain passes through the root but holds ancestors only — no node
    /// is the directory itself. Everything below the root is known except
    /// the directory's own name, which `parent_id` (the last node) holds.
    ParentOnly {
        parent_id: String,
        records: Vec<CloudDirRecord>,
    },
    /// The root is not an ancestor of the directory: fail closed.
    Outside,
}

/// Interpret an ancestor chain for `dir_id` against the task root. Pure.
pub(crate) fn interpret_chain(chain: &[PathNode], dir_id: &str, root_id: &str) -> Chain {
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
        records.push(CloudDirRecord {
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

#[derive(Clone)]
enum Parent {
    /// The relative path of the directory (`""` = the root itself).
    Known(String),
    CrossRoot,
    Unknown,
}

struct FlatItems {
    items: Vec<StagedItem>,
    /// An entry below the watermark was seen: everything after it is older.
    stop: bool,
}

/// The listing phase of an `INCREMENTAL` run.
pub(crate) async fn run(
    ctx: &RunCtx<'_>,
    resume: Option<OffsetCheckpoint>,
) -> Result<ListingResult> {
    let root = ctx.task.remote_root_id().clone();
    let mut offset = resume.map_or(0, |c| c.next_offset);
    loop {
        if ctx.stats_snapshot().pages >= 20 {
            return Ok(ListingResult::aborted(
                "incremental page limit reached; manually scan a selected directory",
            ));
        }
        let page = match ctx.list_flat(&root, offset).await {
            DriverOutcome::Ok(p) => p,
            DriverOutcome::Paused => return pause(ctx, offset).await,
            DriverOutcome::Aborted(r) => return Ok(ListingResult::aborted(r)),
            DriverOutcome::Failed => return Ok(ListingResult::failed()),
        };
        let FlatItems { items, stop } = match classify(ctx, &page).await {
            Ok(items) => items,
            Err(Stop::Paused) => return pause(ctx, offset).await,
            Err(stop) => return stop.into_listing(),
        };
        let exhausted = page.next_offset.is_none();
        let next = page.next_offset.unwrap_or(offset);
        if !exhausted && next <= offset {
            return Ok(ListingResult::aborted("incremental page did not advance"));
        }
        // Staging rows and the page cursor land in one transaction.
        ctx.commit_page(
            &items,
            &[],
            &serde_json::to_value(OffsetCheckpoint { next_offset: next })?,
        )
        .await?;
        if stop || exhausted {
            return Ok(ListingResult::default());
        }
        offset = next;
    }
}

async fn pause(ctx: &RunCtx<'_>, offset: u64) -> Result<ListingResult> {
    let cp = serde_json::to_value(OffsetCheckpoint {
        next_offset: offset,
    })?;
    ctx.pause_with(&cp).await?;
    Ok(ListingResult::paused())
}

/// Classify one flat page: stop at the watermark, drop non-whitelisted names
/// and samples, resolve every parent, and build the staged rows.
async fn classify(ctx: &RunCtx<'_>, page: &ListPage) -> std::result::Result<FlatItems, Stop> {
    let mut items = Vec::new();
    for e in &page.entries {
        if reached_watermark(e.mtime, ctx.inc.threshold) {
            return Ok(FlatItems { items, stop: true });
        }
        // `show_dir=0` returns files only; a directory row would be a protocol
        // surprise and is never staged.
        if e.is_dir {
            continue;
        }
        let Some(category) = ctx.policy.config.classifier.category(&e.name) else {
            continue;
        };
        if category == FileCategory::Video
            && e.size_bytes < ctx.task.sync_options().params().min_video_bytes
        {
            ctx.stat(|s| s.samples_skipped += 1);
            continue;
        }
        let pid = e.parent_id.as_str();
        let parent = match ctx.inc.cached(pid) {
            Some(parent) => parent,
            None => {
                let parent = resolve_parent(ctx, pid).await?;
                ctx.inc.remember(pid, parent.clone());
                parent
            }
        };
        let parent_rel = match parent {
            Parent::Known(rel) => rel,
            Parent::CrossRoot => {
                ctx.stat(|s| s.cross_root_skipped += 1);
                continue;
            }
            Parent::Unknown => {
                ctx.stat(|s| s.unknown_parent_skipped += 1);
                continue;
            }
        };
        let rel = join_rel(&parent_rel, &e.name);
        if !ctx
            .task
            .sync_options()
            .includes_file(&rel, category, e.size_bytes)
        {
            continue;
        }
        items.push(StagedItem {
            file_id: e.file_id.as_str().to_owned(),
            play_key: e.play_key.as_ref().map(|k| k.as_str().to_owned()),
            file_category: category,
            remote_rel_path: rel,
            size_bytes: e.size_bytes,
            sha1: e.sha1.as_ref().map(|s| s.as_str().to_owned()),
            remote_mtime: e.mtime,
        });
    }
    Ok(FlatItems { items, stop: false })
}

/// Resolve the current parent path with a live chain, cached only for this run.
/// A stored directory snapshot may have an obsolete name or parent.
async fn resolve_parent(ctx: &RunCtx<'_>, pid: &str) -> std::result::Result<Parent, Stop> {
    let root = ctx.task.remote_root_id().as_str();
    if pid == root {
        return Ok(Parent::Known(String::new()));
    }
    let chain = match ctx.ancestors(&FileId::new(pid)?).await {
        DriverOutcome::Ok(c) => c,
        DriverOutcome::Paused => return Err(Stop::Paused),
        DriverOutcome::Aborted(r) => return Err(Stop::Aborted(r)),
        DriverOutcome::Failed => return Err(Stop::Failed),
    };
    match interpret_chain(&chain, pid, root) {
        Chain::Inside { rel_path, records } => {
            backfill(ctx, records).await?;
            Ok(Parent::Known(rel_path))
        }
        Chain::ParentOnly {
            parent_id,
            mut records,
        } => {
            // Ancestors-only shape: the directory's own name is not in the
            // chain; one bounded listing of its parent supplies it.
            let parent_rel = records
                .last()
                .map_or(String::new(), |r| r.remote_rel_path.clone());
            match find_child_name(ctx, &parent_id, pid).await? {
                Some(name) => {
                    let rel = if parent_rel.is_empty() {
                        name
                    } else {
                        format!("{parent_rel}/{name}")
                    };
                    records.push(CloudDirRecord {
                        dir_id: pid.to_owned(),
                        parent_dir_id: Some(parent_id),
                        remote_rel_path: rel.clone(),
                        remote_mtime: None,
                    });
                    backfill(ctx, records).await?;
                    Ok(Parent::Known(rel))
                }
                None => Ok(Parent::Unknown),
            }
        }
        Chain::Outside => {
            tracing::warn!(
                task = %ctx.task.id(),
                dir = pid,
                root = %root,
                "incremental arrival under a directory outside the task root; skipped (fail-closed)"
            );
            Ok(Parent::CrossRoot)
        }
    }
}

/// Page through `parent_id` looking for the sub-directory `child`; `None`
/// when the listing ends without it.
async fn find_child_name(
    ctx: &RunCtx<'_>,
    parent_id: &str,
    child: &str,
) -> std::result::Result<Option<String>, Stop> {
    let parent = FileId::new(parent_id)?;
    let mut offset = 0u64;
    for _ in 0..20 {
        match ctx.list_page(&parent, offset).await {
            PageResult::Page(p) => {
                if let Some(e) = p
                    .entries
                    .iter()
                    .find(|e| e.is_dir && e.file_id.as_str() == child)
                {
                    return Ok(Some(e.name.clone()));
                }
                match p.next_offset {
                    Some(n) if n > offset => offset = n,
                    Some(_) => return Err(Stop::Aborted("parent page did not advance".into())),
                    None => return Ok(None),
                }
            }
            PageResult::Paused => return Err(Stop::Paused),
            PageResult::Aborted(r) => return Err(Stop::Aborted(r)),
            PageResult::Failed => return Err(Stop::Failed),
        }
    }
    Err(Stop::Aborted(
        "incremental parent lookup limit reached; manually scan a selected directory".into(),
    ))
}

/// Batch-upsert a verified chain into `cloud_dirs` so later lookups (and the
/// approval fallback) find it without another query.
async fn backfill(ctx: &RunCtx<'_>, records: Vec<CloudDirRecord>) -> Result<()> {
    let n = records.len() as u64;
    cloud_dirs::upsert_many(ctx.db(), ctx.task.id(), ctx.run_seq, &records).await?;
    ctx.stat(|s| s.backfilled_dirs += n);
    Ok(())
}

/// `<parent>/<name>`, or `<name>` alone for the task root.
pub(crate) fn join_rel(parent: &str, name: &str) -> String {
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

    fn record(cid: &str, parent: Option<&str>, rel: &str) -> CloudDirRecord {
        CloudDirRecord {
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
                ],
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
                ],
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
                ],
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
