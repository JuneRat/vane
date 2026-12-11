//! Local cleanup after qualified observations. Directory requests use fixed
//! parent/known-member evidence, independent grace, dual budgets and fresh
//! original-ID probes. The older subtree path retains FULL-only scan gates.
//! Every effect still requires current row versions and managed content.

use crate::progress::{ActivityKind, IssueCode};
use vane_core::enums::SyncRunMode;
use vane_db::repos::{media_files, pending_deletes, sync_runs};
use vane_library::{
    entity::MediaFile,
    enums::{FileCategory, FileStatus},
};

use crate::{SyncError, error::Result, pipeline::RunCtx};

/// Returns `true` when the delete phase was frozen for approval.
pub(crate) async fn run(ctx: &RunCtx<'_>) -> Result<bool> {
    ctx.check_cancelled().await?;
    if let Some(request) = &ctx.directory_request {
        return directory_run(ctx, request).await;
    }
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

/// Automatic cleanup uses a complete, current observation, time grace and a
/// fresh object recheck. Source classification grants no deletion authority.
async fn directory_run(ctx: &RunCtx<'_>, request: &vane_library::Request) -> Result<bool> {
    use vane_db::repos::library_observations as observations;
    if request.scope() != vane_library::Scope::Directory
        || request.actions() != vane_library::Actions::Reconcile
    {
        return Err(SyncError::Inconsistent(
            "automatic cleanup policy mismatch".into(),
        ));
    }
    let evidence = observations::get(ctx.db(), request.id())
        .await?
        .ok_or_else(|| SyncError::Inconsistent("automatic cleanup evidence missing".into()))?;
    if evidence.state != "complete"
        || !evidence.progress()?.complete()
        || (time::OffsetDateTime::now_utc() - evidence.started_at).whole_seconds()
            > vane_library::observation::MAX_AGE_SECONDS
    {
        return Err(SyncError::Inconsistent(
            "automatic cleanup evidence incomplete or expired".into(),
        ));
    }
    crate::directory::verify(ctx, request).await?;
    let mut live =
        observations::live_directory(ctx.db(), ctx.task.id(), &request.target().relative_path)
            .await?;
    let reviews = vane_db::repos::library_subtrees::ready(ctx.db(), request, ctx.run_seq).await?;
    let mut reviewed = std::collections::HashMap::new();
    for review in reviews {
        for (id, version) in review.files {
            if let Some(row) = media_files::get(ctx.db(), id).await?
                && row.row_version() == version
            {
                reviewed.insert(id, (review.review_id, review.root_id.clone()));
                live.push(row);
            }
        }
    }
    if live.len() > 50_000 {
        return Err(SyncError::Inconsistent(
            "automatic cleanup managed window exceeded".into(),
        ));
    }
    let live: Vec<_> = live
        .into_iter()
        .filter(|r| {
            ctx.task
                .sync_options()
                .includes_file(r.remote_rel_path(), r.category(), r.size_bytes())
        })
        .collect();
    let mut candidates = Vec::new();
    for row in &live {
        ctx.check_cancelled().await?;
        if row.last_seen_run_seq() >= ctx.run_seq
            || row.delete_protected()
            || row.local_rel_path().is_none()
            || !matches!(row.status(), FileStatus::Active | FileStatus::ConflictMove)
        {
            continue;
        }
        let Some((count, first)) =
            observations::missing(ctx.db(), request, row.id(), ctx.run_seq, row.row_version())
                .await?
        else {
            continue;
        };
        if vane_library::subtree::grace_ready(
            count as u32,
            first.unix_timestamp(),
            time::OffsetDateTime::now_utc().unix_timestamp(),
            ctx.task.soft_delete_scans(),
        ) {
            candidates.push((row.clone(), row.row_version()));
        } else {
            ctx.stat(|s| s.missing_advanced += 1);
        }
    }
    let counts = |rows: &[MediaFile]| {
        rows.iter().fold((0u64, 0u64), |(v, m), r| {
            if r.category() == FileCategory::Video {
                (v + 1, m)
            } else {
                (v, m + 1)
            }
        })
    };
    let (baseline_video, baseline_meta) = counts(&live);
    let (videos, meta) = candidates.iter().fold((0u64, 0u64), |(v, m), (r, _)| {
        if r.category() == FileCategory::Video {
            (v + 1, m)
        } else {
            (v, m + 1)
        }
    });
    let budget = ctx.task.delete_budget();
    // A separate bounded recheck window prevents one directory consuming
    // thousands of foreground slots. Larger batches await explicit handling.
    if budget.video.is_exceeded(videos, baseline_video)
        || budget.meta.is_exceeded(meta, baseline_meta)
        || candidates.len() > 100
    {
        ctx.check_cancelled().await?;
        crate::directory::verify(ctx, request).await?;
        let n = pending_deletes::freeze_together(
            ctx.db(),
            ctx.task.id(),
            ctx.run_id.as_uuid(),
            ctx.run_seq,
            ctx.task.local_root().as_str(),
            &candidates,
        )
        .await?;
        ctx.stat(|s| s.frozen = n);
        return Ok(true);
    }
    // Each effect uses an object probe immediately before its version and
    // ownership checks; uncertain probes leave all remaining files untouched.
    let mut deferred_reviews = std::collections::HashSet::new();
    for (row, version) in candidates {
        ctx.check_cancelled().await?;
        crate::directory::verify(ctx, request).await?;
        if let Some((review, root)) = reviewed.get(&row.id()) {
            if deferred_reviews.contains(review) {
                ctx.stat(|s| s.cleanup_deferred += 1);
                continue;
            }
            let current = crate::directory::presence(ctx, root).await?;
            crate::directory::verify(ctx, request).await?;
            if !matches!(current, vane_cloud::driver::ObjectPresence::Missing) {
                vane_db::repos::library_subtrees::defer(ctx.db(), *review).await?;
                deferred_reviews.insert(*review);
                ctx.stat(|s| s.cleanup_deferred += 1);
                continue;
            }
        }
        if !crate::directory::missing(ctx, &row).await? {
            if let Some((review, _)) = reviewed.get(&row.id()) {
                vane_db::repos::library_subtrees::defer(ctx.db(), *review).await?;
                deferred_reviews.insert(*review);
            }
            ctx.stat(|s| s.cleanup_deferred += 1);
            continue;
        }
        let Some(fresh) = media_files::get(ctx.db(), row.id()).await? else {
            continue;
        };
        if fresh.row_version() != version
            || fresh.delete_protected()
            || fresh.last_seen_run_seq() >= ctx.run_seq
            || fresh.local_rel_path() != row.local_rel_path()
        {
            continue;
        }
        ctx.check_cancelled().await?;
        unlink_registered(ctx, &fresh).await?;
        let t = media_files::Transition {
            status: FileStatus::Deleted,
            local_rel_path: fresh.local_rel_path().map(str::to_owned),
            pending_target_path: None,
        };
        media_files::transition(ctx.db(), fresh.id(), version, &t).await?;
        ctx.stat(|s| s.deleted += 1);
    }
    Ok(false)
}

/// Unlink a registered file relative to the verified root and prune the
/// directories it leaves empty. Only paths recorded in `media_files` ever
/// reach this function.
pub(crate) async fn unlink_registered(ctx: &RunCtx<'_>, row: &MediaFile) -> Result<()> {
    let removed =
        crate::materialize::unlink_owned(&ctx.engine.blocking_fs, &ctx.root, &ctx.policy, row)
            .await?;
    if removed > 0 {
        ctx.stat(|s| s.empty_dirs_removed += u64::from(removed));
    }
    Ok(())
}
