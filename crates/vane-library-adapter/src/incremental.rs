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
use vane_library::traversal_rules::{
    Chain, DirectoryRecord, OffsetCheckpoint, interpret_chain, join_rel, reached_watermark,
};

use time::OffsetDateTime;
use vane_core::ids::FileId;
use vane_db::{
    repos::cloud_dirs,
    rows::{CloudDirRecord, StagedItem},
};
use vane_drivers::ListPage;
use vane_library::enums::FileCategory;

use crate::{
    error::Result,
    pipeline::{DriverOutcome, ListingResult, PageResult, RunCtx, Stop},
};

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
                    records.push(DirectoryRecord {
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
async fn backfill(ctx: &RunCtx<'_>, records: Vec<DirectoryRecord>) -> Result<()> {
    let n = records.len() as u64;
    let records: Vec<CloudDirRecord> = records.into_iter().map(Into::into).collect();
    cloud_dirs::upsert_many(ctx.db(), ctx.task.id(), ctx.run_seq, &records).await?;
    ctx.stat(|s| s.backfilled_dirs += n);
    Ok(())
}
