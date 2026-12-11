//! Checkpointed subtree listing for fixed library requests and historical runs.
//!
//! The execution adapter uses this helper for scoped FULL and PATH_TRIGGER
//! modes. Production requests carry the fixed directory ID and relative path;
//! current ancestor evidence must still match before scanning or resuming.
//! The old `POST /api/v1/sync/trigger-path` endpoint is retired (HTTP 410),
//! and this module does not provide a separate admission path. See
//! `docs/library-requests.md` for the current request contract.
//!
//! Historical runs without a fixed ID resolve their task-relative target
//! through the `cloud_dirs` snapshot where possible, or walk down from the
//! root one component at a time. Each step performs a bounded parent listing;
//! every directory found on the way is
//! written to the snapshot and the walk is checkpointed after each step, so a
//! `429` resumes exactly where it stopped. The scan is checkpointed BFS
//! seeded at the target (depth 0). PATH_TRIGGER also applies
//! `path_trigger_max_dirs`; whatever it stages goes through the shared
//! library materialization service. Listing this subtree alone does not grant
//! missing counters or deletion eligibility.

use vane_core::ids::FileId;
use vane_db::{
    repos::{cloud_dirs, sync_runs},
    rows::CloudDirRecord,
};
use vane_drivers::ListPage;

use crate::{
    SyncError,
    bfs::{Checkpoint, QueueEntry},
    error::Result,
    incremental::{Chain, interpret_chain},
    pipeline::{DriverOutcome, ListingResult, PageResult, RunCtx, Stop},
};

/// List a scoped FULL or `PATH_TRIGGER` run. `checkpoint` captures a historical
/// target-locating walk or the subtree scan. Fresh fixed-ID requests verify
/// the target and seed BFS there.
pub(crate) async fn run(ctx: &RunCtx<'_>, checkpoint: Option<Checkpoint>) -> Result<ListingResult> {
    let target = ctx
        .path_target
        .clone()
        .or_else(|| checkpoint.as_ref().and_then(|c| c.target.clone()))
        .ok_or_else(|| SyncError::Inconsistent("PATH_TRIGGER run without a target path".into()))?;
    let workers = usize::from(ctx.policy.config.max_concurrent_dir_fetches);
    let root = QueueEntry {
        dir_id: ctx.task.remote_root_id().as_str().to_owned(),
        rel_path: String::new(),
        depth: 0,
    };
    let start = Checkpoint::locating(root.clone(), workers, &target);
    if let Some(id) = &ctx.path_requested_id {
        if checkpoint.as_ref().is_some_and(|cp| {
            cp.target.as_deref() != Some(target.as_str())
                || (!cp.locating && cp.target_dir_id.as_deref() != Some(id.as_str()))
        }) {
            return Ok(ListingResult::aborted(
                "fixed path request checkpoint identity changed",
            ));
        }
        let saved = checkpoint.as_ref().unwrap_or(&start);
        match verify(ctx, id.as_str(), &target, saved).await {
            Ok(true) => {}
            Ok(false) => {
                return Ok(ListingResult::aborted(
                    "fixed path request directory identity or location changed",
                ));
            }
            Err(stop) => return stop.into_listing(),
        }
        if let Some(cp) = checkpoint.filter(|cp| !cp.locating) {
            return ctx.bfs(Some(cp)).await;
        }
        return seed(
            ctx,
            QueueEntry {
                dir_id: id.as_str().into(),
                rel_path: target.clone(),
                depth: 0,
            },
            &target,
            workers,
        )
        .await;
    }
    if let Some(cp) = checkpoint {
        let candidate = if cp.locating {
            cp.queue
                .first()
                .map(|e| (e.dir_id.as_str(), e.rel_path.as_str()))
        } else {
            cp.target_dir_id.as_deref().map(|id| (id, target.as_str()))
        };
        if let Some((id, rel)) = candidate {
            match verify(ctx, id, rel, &cp).await {
                Ok(true) if !cp.locating => return ctx.bfs(Some(cp)).await,
                Ok(true) => return locate(ctx, cp.queue[0].clone(), &target, workers).await,
                Ok(false) => {}
                Err(stop) => return stop.into_listing(),
            }
        }
        // The target moved, or this pre-upgrade checkpoint has no target ID.
        // Its staged files must not be mixed with a replacement subtree.
        sync_runs::restart_listing(ctx.db(), ctx.run_id, &serde_json::to_value(&start)?).await?;
    } else if let Some(row) = cloud_dirs::by_rel_path(ctx.db(), ctx.task.id(), &target).await? {
        match verify(ctx, &row.dir_id, &target, &start).await {
            Ok(true) => {
                let entry = QueueEntry {
                    dir_id: row.dir_id,
                    rel_path: target.clone(),
                    depth: 0,
                };
                return seed(ctx, entry, &target, workers).await;
            }
            Ok(false) => {}
            Err(stop) => return stop.into_listing(),
        }
    }
    locate(ctx, root, &target, workers).await
}

/// A cached ID is usable only while the live chain still names this exact
/// path below the task root. An incomplete answer falls back to a root walk.
async fn verify(
    ctx: &RunCtx<'_>,
    id: &str,
    rel: &str,
    cp: &Checkpoint,
) -> std::result::Result<bool, Stop> {
    let root = ctx.task.remote_root_id().as_str();
    if rel.is_empty() {
        return Ok(id == root);
    }
    match ctx.ancestors(&FileId::new(id)?).await {
        DriverOutcome::Ok(nodes) => Ok(matches!(interpret_chain(&nodes, id, root),
            Chain::Inside { rel_path, .. } if rel_path == rel)),
        DriverOutcome::Failed => Ok(false),
        DriverOutcome::Aborted(reason) => Err(Stop::Aborted(reason)),
        DriverOutcome::Paused => {
            ctx.pause_with(&serde_json::to_value(cp)?).await?;
            Err(Stop::Paused)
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
            // Every component of the requested path has been verified.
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
        let found = match find_child_dir(ctx, &cur, name, target, workers).await {
            Ok(found) => found,
            Err(stop) => return stop.into_listing(),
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
    if ctx
        .path_requested_id
        .as_ref()
        .is_some_and(|id| id.as_str() != target.dir_id)
    {
        return Ok(ListingResult::aborted(
            "fixed path request seed identity changed",
        ));
    }
    let cp = Checkpoint::seeded(target, workers, path);
    sync_runs_commit(ctx, &serde_json::to_value(&cp)?).await?;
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
