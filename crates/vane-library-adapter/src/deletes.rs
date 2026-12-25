//! Local cleanup after qualified observations. FULL and directory adapters use
//! the same independent grace, dual budgets and fresh original-ID probes.
//! Every effect still requires current row versions and managed content.

use vane_db::repos::{media_files, pending_deletes};
use vane_library::enums::SyncRunMode;
use vane_library::{entity::MediaFile, enums::FileStatus};

use crate::{AdapterError, error::Result, pipeline::RunCtx};

/// Returns true when the qualified batch awaits budget approval.
pub(crate) async fn run(ctx: &RunCtx<'_>) -> Result<bool> {
    ctx.check_cancelled().await?;
    if let Some(request) = &ctx.directory_request {
        directory_run(ctx, request).await
    } else {
        full_run(ctx).await
    }
}

/// Freeze the run's original binding before the first FULL listing. A resumed
/// current run must retain its own qualified cleanup evidence.
pub(crate) async fn begin_full(ctx: &RunCtx<'_>) -> Result<()> {
    if !ctx.full_cleanup {
        return Ok(());
    }
    use vane_db::repos::{library_cleanup as repo, library_requests};
    let (binding, _) = library_requests::binding(
        ctx.db(),
        ctx.task.id().as_uuid(),
        ctx.engine.library_revision(),
    )
    .await
    .map_err(|_| AdapterError::Inconsistent("cleanup binding unavailable".into()))?;
    let snapshot = vane_library::cleanup::Snapshot::new(
        binding,
        vane_library::Scope::Subtree,
        ctx.path_target
            .clone()
            .ok_or_else(|| AdapterError::Inconsistent("FULL scope missing".into()))?,
    )
    .map_err(|_| AdapterError::Inconsistent("invalid cleanup snapshot".into()))?;
    repo::begin(ctx.db(), ctx.run_id.as_uuid(), &snapshot).await?;
    verify(ctx).await
}

pub(crate) async fn verify(ctx: &RunCtx<'_>) -> Result<()> {
    if let Some(request) = &ctx.directory_request {
        return crate::directory::verify(ctx, request).await;
    }
    use vane_db::repos::{library_cleanup as repo, library_requests, sync_tasks};
    ctx.check_cancelled().await?;
    let saved = repo::get(ctx.db(), ctx.run_id.as_uuid())
        .await?
        .ok_or_else(|| AdapterError::Inconsistent("cleanup snapshot missing".into()))?;
    let snapshot = saved.snapshot()?;
    let binding = snapshot.binding();
    crate::directory::verify_identity(
        ctx,
        binding,
        saved.directory_id.as_deref().unwrap_or(&binding.root_id),
        if saved.directory_id.is_some() {
            snapshot.path()
        } else {
            ""
        },
    )
    .await?;
    let (current, enabled) =
        library_requests::binding(ctx.db(), binding.task_id, ctx.engine.library_revision())
            .await
            .map_err(|_| AdapterError::Inconsistent("cleanup binding unavailable".into()))?;
    let task = sync_tasks::get(ctx.db(), ctx.task.id()).await?;
    if !enabled
        || current != *binding
        || task.as_ref() != Some(&ctx.task)
        || !std::sync::Arc::ptr_eq(&ctx.policy, &ctx.engine.policy())
        || vane_db::repos::accounts::get(ctx.db(), ctx.account_id)
            .await?
            .is_none_or(|a| a.status != "ACTIVE")
        || !vane_db::repos::recovery::allowed(ctx.db()).await?
        || vane_db::repos::organizer_executions::blocks_task(ctx.db(), binding.task_id).await?
    {
        return Err(AdapterError::Inconsistent(
            "cleanup binding or write admission changed".into(),
        ));
    }
    ctx.check_cancelled().await
}

async fn full_run(ctx: &RunCtx<'_>) -> Result<bool> {
    if ctx.mode != SyncRunMode::Full || ctx.partial || !ctx.full_cleanup {
        return Err(AdapterError::Inconsistent(
            "cleanup requires a complete observation".into(),
        ));
    }
    use vane_db::repos::library_cleanup as repo;
    verify(ctx).await?;
    let saved = repo::get(ctx.db(), ctx.run_id.as_uuid())
        .await?
        .ok_or_else(|| AdapterError::Inconsistent("cleanup snapshot missing".into()))?;
    let snapshot = saved.snapshot()?;
    let directory = if snapshot.path().is_empty() {
        snapshot.binding().root_id.clone()
    } else {
        vane_db::repos::cloud_dirs::by_rel_path(ctx.db(), ctx.task.id(), snapshot.path())
            .await?
            .filter(|d| u64::try_from(d.last_seen_run_seq).ok() == Some(ctx.run_seq))
            .ok_or_else(|| AdapterError::Inconsistent("FULL target observation missing".into()))?
            .dir_id
    };
    if (time::OffsetDateTime::now_utc() - ctx.started_at).whole_seconds()
        > vane_library::observation::MAX_AGE_SECONDS
    {
        return Err(AdapterError::Inconsistent(
            "FULL cleanup observation expired".into(),
        ));
    }
    repo::complete(
        ctx.db(),
        ctx.run_id.as_uuid(),
        &directory,
        time::OffsetDateTime::now_utc(),
    )
    .await?;
    verify(ctx).await?;
    let live: Vec<_> = media_files::list_live(ctx.db(), ctx.task.id())
        .await?
        .into_iter()
        .filter(|r| {
            snapshot.contains(r.remote_rel_path())
                && ctx.task.sync_options().includes_file(
                    r.remote_rel_path(),
                    r.category(),
                    r.size_bytes(),
                )
        })
        .collect();
    cleanup(ctx, None, live, std::collections::HashMap::new()).await
}

/// Automatic cleanup uses a complete, current observation, time grace and a
/// fresh object recheck. Source classification grants no deletion authority.
async fn directory_run(ctx: &RunCtx<'_>, request: &vane_library::Request) -> Result<bool> {
    use vane_db::repos::library_observations as observations;
    if request.scope() != vane_library::Scope::Directory
        || request.actions() != vane_library::Actions::Reconcile
    {
        return Err(AdapterError::Inconsistent(
            "automatic cleanup policy mismatch".into(),
        ));
    }
    let evidence = observations::get(ctx.db(), request.id())
        .await?
        .ok_or_else(|| AdapterError::Inconsistent("automatic cleanup evidence missing".into()))?;
    if evidence.state != "complete"
        || !evidence.progress()?.complete()
        || (time::OffsetDateTime::now_utc() - evidence.started_at).whole_seconds()
            > vane_library::observation::MAX_AGE_SECONDS
    {
        return Err(AdapterError::Inconsistent(
            "automatic cleanup evidence incomplete or expired".into(),
        ));
    }
    verify(ctx).await?;
    let snapshot = vane_library::cleanup::Snapshot::new(
        request.target().binding.clone(),
        request.scope(),
        request.target().relative_path.clone(),
    )
    .map_err(|_| AdapterError::Inconsistent("invalid cleanup snapshot".into()))?;
    vane_db::repos::library_cleanup::begin(ctx.db(), request.id(), &snapshot).await?;
    vane_db::repos::library_cleanup::complete(
        ctx.db(),
        request.id(),
        &request.target().directory_id,
        evidence
            .completed_at
            .ok_or_else(|| AdapterError::Inconsistent("directory completion missing".into()))?,
    )
    .await?;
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
    cleanup(ctx, Some(request), live, reviewed).await
}

async fn cleanup(
    ctx: &RunCtx<'_>,
    request: Option<&vane_library::Request>,
    live: Vec<MediaFile>,
    reviewed: std::collections::HashMap<vane_core::ids::MediaFileId, (uuid::Uuid, String)>,
) -> Result<bool> {
    use vane_db::repos::library_observations as observations;
    if live.len() > vane_library::cleanup::MAX_MANAGED {
        return Err(AdapterError::Inconsistent(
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
        if !vane_library::cleanup::eligible(row, ctx.run_seq) {
            continue;
        }
        // Every counted observation needs the original ID; Unknown is never a
        // clock tick and Present resets this object's previous grace.
        if !reviewed.contains_key(&row.id()) && !crate::directory::missing(ctx, row).await? {
            ctx.stat(|s| s.cleanup_deferred += 1);
            continue;
        }
        let progress = if let Some(request) = request {
            observations::missing(ctx.db(), request, row.id(), ctx.run_seq, row.row_version())
                .await?
        } else {
            vane_db::repos::library_cleanup::missing(
                ctx.db(),
                ctx.run_id.as_uuid(),
                row.id(),
                ctx.run_seq,
                row.row_version(),
            )
            .await?
        };
        let Some((count, first)) = progress else {
            continue;
        };
        if vane_library::cleanup::grace_ready(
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
    let baseline = vane_library::cleanup::counts(&live);
    let counts = vane_library::cleanup::counts(candidates.iter().map(|(row, _)| row));
    if vane_library::cleanup::frozen(&ctx.task.delete_budget(), counts, baseline) {
        ctx.check_cancelled().await?;
        verify(ctx).await?;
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
        verify(ctx).await?;
        if let Some((review, root)) = reviewed.get(&row.id()) {
            if deferred_reviews.contains(review) {
                ctx.stat(|s| s.cleanup_deferred += 1);
                continue;
            }
            let current = crate::directory::presence(ctx, root).await?;
            verify(ctx).await?;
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
        retire(ctx, &fresh).await?;
    }
    Ok(false)
}

pub(crate) async fn retire(ctx: &RunCtx<'_>, fresh: &MediaFile) -> Result<()> {
    unlink_registered(ctx, fresh).await?;
    media_files::transition(
        ctx.db(),
        fresh.id(),
        fresh.row_version(),
        &media_files::Transition {
            status: FileStatus::Deleted,
            local_rel_path: fresh.local_rel_path().map(str::to_owned),
            pending_target_path: None,
        },
    )
    .await?
    .ok_or(AdapterError::FileChanged(fresh.id()))?;
    ctx.stat(|s| s.deleted += 1);
    Ok(())
}

/// Unlink a registered file relative to the verified root and prune the
/// directories it leaves empty. Only paths recorded in `media_files` ever
/// reach this function.
pub(crate) async fn unlink_registered(ctx: &RunCtx<'_>, row: &MediaFile) -> Result<()> {
    let removed = crate::materialize::unlink_owned(
        &ctx.engine.blocking_fs,
        ctx.root()?,
        &ctx.policy,
        &ctx.user_id,
        row,
    )
    .await?;
    if removed > 0 {
        ctx.stat(|s| s.empty_dirs_removed += u64::from(removed));
    }
    Ok(())
}
