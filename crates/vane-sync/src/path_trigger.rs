//! `PATH_TRIGGER` runs (architecture.md §6.1, P2-1.3): targeted ingestion of
//! one remote subtree named by the caller (`POST /api/v1/sync/trigger-path`).
//!
//! The target is a path relative to the task's remote root. It is resolved
//! to a directory id through the `cloud_dirs` snapshot where possible and
//! otherwise by walking down from the root one component at a time, each
//! step a bounded listing of the parent; every directory found on the way is
//! written to the snapshot and the walk is checkpointed after each step, so a
//! `429` resumes exactly where it stopped. The scan itself is the ordinary
//! bounded BFS seeded at the target (depth 0), capped at
//! `path_trigger_max_dirs`; whatever it stages goes through the shared
//! materialisation phase. Like every partial run it never advances
//! `missing_scans` and never deletes.

use vane_core::ids::FileId;
use vane_db::{repos::cloud_dirs, rows::CloudDirRecord};
use vane_drivers::ListPage;

use crate::{
    SyncError,
    bfs::{Checkpoint, QueueEntry},
    error::Result,
    pipeline::{ListingResult, PageResult, RunCtx, Stop},
};

/// The listing phase of a `PATH_TRIGGER` run. `checkpoint` is the resumed
/// cursor (`locating` walk or scan in progress); a fresh run has none and
/// starts walking from the root towards `ctx.path_target`.
pub(crate) async fn run(ctx: &RunCtx<'_>, checkpoint: Option<Checkpoint>) -> Result<ListingResult> {
    let target = ctx
        .path_target
        .clone()
        .or_else(|| checkpoint.as_ref().and_then(|c| c.target.clone()))
        .ok_or_else(|| SyncError::Inconsistent("PATH_TRIGGER run without a target path".into()))?;
    let workers = usize::from(ctx.policy.config.max_concurrent_dir_fetches);
    match checkpoint {
        // A scan in progress: continue it where it paused.
        Some(cp) if !cp.locating => return ctx.bfs(Some(cp)).await,
        // A walk in progress: continue from the last resolved directory.
        Some(cp) => {
            let resolved = cp.queue.into_iter().next().ok_or_else(|| {
                SyncError::Inconsistent("locating checkpoint without a directory".into())
            })?;
            locate(ctx, resolved, &target, workers).await
        }
        None => {
            let root = QueueEntry {
                dir_id: ctx.task.remote_root_id().as_str().to_owned(),
                rel_path: String::new(),
                depth: 0,
            };
            locate(ctx, root, &target, workers).await
        }
    }
}

/// Walk from `resolved` (a directory known to lie on the way, `rel_path`
/// relative to the task root) down to `target`, then seed the BFS there.
async fn locate(
    ctx: &RunCtx<'_>,
    resolved: QueueEntry,
    target: &str,
    workers: usize,
) -> Result<ListingResult> {
    let mut cur = resolved;
    loop {
        if cur.rel_path == target {
            // The snapshot already knew the way: scan the target.
            return seed(ctx, cur, target, workers).await;
        }
        let rest = if cur.rel_path.is_empty() {
            target
        } else {
            target
                .strip_prefix(&format!("{}/", cur.rel_path))
                .ok_or_else(|| {
                    SyncError::Inconsistent("target is not below the resolved directory".into())
                })?
        };
        let name = rest.split('/').next().unwrap_or(rest);
        let next_rel = super::incremental::join_rel(&cur.rel_path, name);
        // The snapshot first (a directory an earlier scan or walk recorded),
        // otherwise one bounded listing of the parent.
        let found = match cloud_dirs::by_rel_path(ctx.db(), ctx.task.id(), &next_rel).await? {
            Some(row) => Some(row.dir_id),
            None => match find_child_dir(ctx, &cur, name, target, workers).await {
                Ok(found) => found,
                Err(stop) => return stop.into_listing(),
            },
        };
        let dir_id = found.ok_or_else(|| SyncError::PathNotFound(target.to_owned()))?;
        let prev = cur.dir_id.clone();
        cur = QueueEntry {
            dir_id,
            rel_path: next_rel,
            depth: 0,
        };
        // The located directory joins the snapshot (the approval fallback and
        // later triggers find it without a walk) and the walk is checkpointed.
        cloud_dirs::upsert_many(
            ctx.db(),
            ctx.task.id(),
            ctx.run_seq,
            &[CloudDirRecord {
                dir_id: cur.dir_id.clone(),
                parent_dir_id: Some(prev),
                remote_rel_path: cur.rel_path.clone(),
                remote_mtime: None,
            }],
        )
        .await?;
        ctx.stat(|s| s.backfilled_dirs += 1);
        let cp = Checkpoint::locating(cur.clone(), workers, target);
        sync_runs_commit(ctx, &serde_json::to_value(cp)?).await?;
    }
}

async fn seed(
    ctx: &RunCtx<'_>,
    target: QueueEntry,
    path: &str,
    workers: usize,
) -> Result<ListingResult> {
    let cp = Checkpoint::seeded(target, workers, path);
    ctx.bfs(Some(cp)).await
}

async fn sync_runs_commit(ctx: &RunCtx<'_>, checkpoint: &serde_json::Value) -> Result<()> {
    vane_db::repos::sync_runs::commit_page(ctx.db(), ctx.run_id, &[], checkpoint).await?;
    Ok(())
}

/// Page through the listing of `from` (the last resolved directory) looking
/// for the sub-directory called `name`. `Ok(None)` when the listing ends
/// without it; a pause persists the walk checkpoint (still at `from`) before
/// returning.
async fn find_child_dir(
    ctx: &RunCtx<'_>,
    from: &QueueEntry,
    name: &str,
    target: &str,
    workers: usize,
) -> std::result::Result<Option<String>, Stop> {
    let parent_id = FileId::new(&from.dir_id)?;
    let mut offset = 0u64;
    loop {
        match ctx.list_page(&parent_id, offset).await {
            PageResult::Page(ListPage {
                entries,
                next_offset,
                ..
            }) => {
                if let Some(e) = entries.iter().find(|e| e.is_dir && e.name == name) {
                    return Ok(Some(e.file_id.as_str().to_owned()));
                }
                match next_offset {
                    Some(n) => offset = n,
                    None => return Ok(None),
                }
            }
            PageResult::Paused => {
                let cp = Checkpoint::locating(from.clone(), workers, target);
                ctx.pause_with(&serde_json::to_value(cp)?).await?;
                return Err(Stop::Paused);
            }
            PageResult::Aborted(r) => return Err(Stop::Aborted(r)),
            PageResult::Failed => return Err(Stop::Failed),
        }
    }
}
