//! Steps 6–7 of the pipeline (architecture.md §6.4, database.md §4.2): the
//! four-gate delete safety. Only reached after a complete, zero-error scan.
//!
//! Gate 1 — zero-error assertion: enforced by the caller (`failed_dirs == 0`,
//! no auth/rate-limit abort).
//! Gate 2 — moves never count: files matched to a new remote path were moved
//! in step 4 and are "seen".
//! Gate 3 — grace period: `missing_scans` advances at most once per `run_seq`
//! (`last_missing_run_seq < run_seq`); only rows at `soft_delete_scans` become
//! candidates. `CONFLICT_CREATE` rows never touched disk and simply expire.
//! Gate 4 — dual budget: too many video *or* metadata deletions freeze the
//! whole batch into `pending_deletes` (`DELETE_FROZEN`) for approval.
//!
//! Only a `FULL` run may enter this phase (architecture.md §6.1 red line):
//! `INCREMENTAL` and `PATH_TRIGGER` runs never advance `missing_scans` and
//! never delete, and the guard below refuses them even if a caller forgets.

use crate::progress::{ActivityKind, IssueCode};
use vane_core::{
    entity::MediaFile,
    enums::{FileCategory, FileStatus, SyncRunMode},
};
use vane_db::repos::{media_files, pending_deletes, sync_runs};

use crate::{SyncError, error::Result, fsops, names, pipeline::RunCtx};

/// Returns `true` when the delete phase was frozen for approval.
pub(crate) async fn run(ctx: &RunCtx<'_>) -> Result<bool> {
    ctx.check_cancelled().await?;
    if ctx.mode != SyncRunMode::Full {
        return Err(SyncError::Inconsistent(format!(
            "the delete phase only follows a FULL scan; a {} run must never advance missing_scans or delete",
            ctx.mode
        )));
    }
    let pool = ctx.db();
    let task = ctx.task.id();
    let run_seq = ctx.run_seq;
    let live: Vec<_> = media_files::list_live(pool, task)
        .await?
        .into_iter()
        .filter(|r| {
            ctx.covers(r.remote_rel_path())
                && ctx.task.sync_options().includes_file(
                    r.remote_rel_path(),
                    r.category(),
                    r.size_bytes(),
                )
        })
        .collect();
    let soft = ctx.task.soft_delete_scans();

    // Remote vanished, never materialised: no disk effect, straight to DELETED.
    for row in live
        .iter()
        .filter(|r| r.status() == FileStatus::ConflictCreate && r.last_seen_run_seq() < run_seq)
    {
        ctx.check_cancelled().await?;
        let t = media_files::Transition {
            status: FileStatus::Deleted,
            local_rel_path: None,
            pending_target_path: None,
        };
        media_files::transition(pool, row.id(), row.row_version(), &t).await?;
        ctx.stat(|s| s.conflict_create_expired += 1);
    }

    // Advance missing counters (idempotent per run_seq) and collect candidates.
    let mut candidates: Vec<(MediaFile, u64)> = Vec::new();
    for row in live.iter().filter(|r| {
        r.local_rel_path().is_some()
            && matches!(r.status(), FileStatus::Active | FileStatus::ConflictMove)
            && r.last_seen_run_seq() < run_seq
            && !r.delete_protected()
    }) {
        ctx.check_cancelled().await?;
        match media_files::advance_missing(pool, row.id(), run_seq, row.row_version()).await? {
            Some(v) => {
                if row.missing_scans() + 1 >= soft {
                    candidates.push((row.clone(), v));
                } else {
                    ctx.stat(|s| s.missing_advanced += 1);
                }
            }
            None if row.missing_scans() >= soft => {
                candidates.push((row.clone(), row.row_version()))
            }
            None => {}
        }
    }

    // Dual budget (database.md §4.2).
    let (d_video, d_meta) = candidates.iter().fold((0u64, 0u64), |(v, m), (r, _)| {
        if r.category() == FileCategory::Video {
            (v + 1, m)
        } else {
            (v, m + 1)
        }
    });
    let run = sync_runs::get(pool, ctx.run_id)
        .await?
        .ok_or_else(|| SyncError::Inconsistent("sync run vanished".into()))?;
    let (n_video, n_meta) = (
        u64::try_from(run.baseline_video_count).unwrap_or(0),
        u64::try_from(run.baseline_meta_count).unwrap_or(0),
    );
    let budget = ctx.task.delete_budget();
    let frozen =
        budget.video.is_exceeded(d_video, n_video) || budget.meta.is_exceeded(d_meta, n_meta);

    ctx.check_cancelled().await?;
    if frozen {
        // One transaction: every candidate flips to DELETE_FROZEN under its
        // version guard and the survivors get their PENDING entry carrying
        // the frozen version — no frozen row can be left without an entry.
        let n = pending_deletes::freeze_together(
            pool,
            task,
            ctx.run_id.as_uuid(),
            run_seq,
            ctx.task.local_root().as_str(),
            &candidates,
        )
        .await?;
        ctx.stat(|s| s.frozen = n);
        tracing::error!(
            d_video,
            d_meta,
            n_video,
            n_meta,
            frozen = n,
            "delete budget exceeded; deletions frozen for approval"
        );
        return Ok(true);
    }

    for (row, version) in candidates {
        ctx.check_cancelled().await?;
        let _activity = ctx.progress.activity(
            ActivityKind::Delete,
            row.local_rel_path(),
            Some(row.file_id().as_str()),
        );
        if let Err(error) = unlink_registered(ctx, &row).await {
            ctx.progress.issue(
                IssueCode::FileOperationFailed,
                row.local_rel_path(),
                Some(row.file_id().as_str()),
            );
            return Err(error);
        }
        let held = row.local_rel_path().map(str::to_owned);
        let t = media_files::Transition {
            status: FileStatus::Deleted,
            local_rel_path: held,
            pending_target_path: None,
        };
        media_files::transition(pool, row.id(), version, &t).await?;
        ctx.stat(|s| s.deleted += 1);
    }
    Ok(false)
}

/// Unlink a registered file relative to the verified root and prune the
/// directories it leaves empty. Only paths recorded in `media_files` ever
/// reach this function.
pub(crate) async fn unlink_registered(ctx: &RunCtx<'_>, row: &MediaFile) -> Result<()> {
    let Some(rel) = row.local_rel_path() else {
        return Ok(());
    };
    let (dirs, name) = names::split_remote(rel)?;
    let dirs: Vec<String> = dirs.into_iter().map(str::to_owned).collect();
    let name = name.to_owned();
    let root = ctx.root.file().try_clone()?;
    let removed = ctx
        .engine
        .blocking_fs
        .run(move || {
            let refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            match fsops::open_dir_below(&root, &refs, false) {
                Ok(dir) => fsops::unlink_file(&dir, &name)?,
                Err(error) if fsops::is_not_found(&error) || fsops::is_not_dir(&error) => {}
                Err(error) => return Err(error),
            }
            crate::materialize::prune_empty_dirs_sync(&root, &refs)
        })
        .await?;
    if removed > 0 {
        ctx.stat(|s| s.empty_dirs_removed += u64::from(removed));
    }
    Ok(())
}
