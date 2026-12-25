//! Bounded, explicit file repair. Selections survive cooldown in the run
//! checkpoint; each resume discards staged facts and rechecks the remote tree.
use std::collections::{BTreeMap, HashSet};

use sqlx::PgPool;
use vane_core::{
    ids::{FileId, MediaFileId},
    path::validate_relative_path,
};
use vane_db::{
    repos::{media_files, sync_runs},
    rows::StagedItem,
};
use vane_drivers::FileEntry;
use vane_library::{
    entity::{MediaFile, SyncTask},
    enums::FileCategory,
};

use crate::{
    AdapterError, Result,
    pipeline::{DriverOutcome, ListingResult, PageResult, RunCtx, Stop},
    progress::IssueCode,
};
use vane_library::traversal_rules::{Chain, interpret_chain};

pub use vane_library::repair::{RepairAction, RepairFile, RepairRequest};

pub(crate) async fn validate_selection(
    pool: &PgPool,
    task: &SyncTask,
    request: &RepairRequest,
) -> Result<()> {
    request
        .validate()
        .map_err(|e| AdapterError::RepairSelection(e.to_string()))?;
    for file in request.files() {
        let row = media_files::get(pool, MediaFileId::from_uuid(file.id))
            .await?
            .ok_or_else(|| {
                AdapterError::RepairSelection("file no longer exists; refresh the list".into())
            })?;
        if row.task_id() != task.id()
            || row.account_id() != task.account_id()
            || !request.matches(&row)
        {
            return Err(AdapterError::RepairSelection(
                "selection changed, belongs to another task or is ineligible; refresh the list"
                    .into(),
            ));
        }
    }
    Ok(())
}

pub(crate) fn skip(ctx: &RunCtx<'_>, row: &MediaFile, code: IssueCode) {
    ctx.stat(|s| s.repair_skipped += 1);
    ctx.progress.issue(
        code,
        Some(row.remote_rel_path()),
        Some(row.file_id().as_str()),
    );
}

/// No staged fact is trusted across a pause. Nothing mutates managed files
/// until all remote calls finish, so listing can be safely cancelled/replayed.
pub(crate) async fn list(ctx: &RunCtx<'_>, request: &RepairRequest) -> Result<ListingResult> {
    request
        .validate()
        .map_err(|e| AdapterError::RepairSelection(e.to_string()))?;
    let cp = serde_json::to_value(request)?;
    sync_runs::restart_listing(ctx.db(), ctx.run_id, &cp).await?;
    let mut groups: BTreeMap<String, Vec<MediaFile>> = BTreeMap::new();
    for selected in request.files() {
        ctx.check_cancelled().await?;
        let Some(row) = media_files::get(ctx.db(), MediaFileId::from_uuid(selected.id)).await?
        else {
            ctx.stat(|s| s.repair_skipped += 1);
            ctx.progress.issue(IssueCode::RepairStale, None, None);
            continue;
        };
        if row.task_id() != ctx.task.id()
            || row.account_id() != ctx.account_id
            || !request.matches(&row)
        {
            skip(ctx, &row, IssueCode::RepairStale);
            continue;
        }
        let parent = row
            .remote_rel_path()
            .rsplit_once('/')
            .map_or("", |(p, _)| p)
            .to_owned();
        groups.entry(parent).or_default().push(row);
    }
    // Hard bound in addition to per-request timeouts and cooperative stopping.
    let mut remaining_pages = 1000usize;
    for (parent, rows) in groups {
        let facts = match recheck(
            ctx,
            &parent,
            &rows,
            &mut remaining_pages,
            request.action() == RepairAction::CleanStrm,
        )
        .await
        {
            Ok(Some(facts)) => facts,
            Ok(None) => {
                for row in rows {
                    skip(ctx, &row, IssueCode::RepairRemoteMissing);
                }
                continue;
            }
            Err(Stop::Paused) => {
                ctx.pause_with(&cp).await?;
                return Ok(ListingResult::paused());
            }
            Err(stop) => return stop.into_listing(),
        };
        let mut staged = Vec::new();
        for row in rows {
            if request.action() == RepairAction::CleanStrm {
                if !facts.is_empty()
                    || matches!(
                        crate::directory::presence(ctx, row.file_id().as_str()).await?,
                        vane_drivers::ObjectPresence::Present(_)
                    )
                {
                    skip(ctx, &row, IssueCode::RepairRemoteChanged);
                    continue;
                }
                ctx.check_cancelled().await?;
                ctx.root()?.recheck(&ctx.engine.blocking_fs).await?;
                if !media_files::get(ctx.db(), row.id())
                    .await?
                    .is_some_and(|r| {
                        request.matches(&r)
                            && r.task_id() == ctx.task.id()
                            && r.account_id() == ctx.account_id
                    })
                {
                    skip(ctx, &row, IssueCode::RepairStale);
                    continue;
                }
                match crate::deletes::retire(ctx, &row).await {
                    Err(AdapterError::LocalOwnershipConflict(_)) => {
                        skip(ctx, &row, IssueCode::RepairLocalOccupied)
                    }
                    result => result?,
                }
                continue;
            }
            let Some(entry) = facts.iter().find(|e| e.file_id == *row.file_id()) else {
                skip(ctx, &row, IssueCode::RepairRemoteMissing);
                continue;
            };
            let rel = vane_library::traversal_rules::join_rel(&parent, &entry.name);
            if validate_relative_path(&rel).is_err()
                || ctx.policy.config.classifier.category(&entry.name) != Some(row.category())
                || !ctx
                    .task
                    .sync_options()
                    .includes_file(&rel, row.category(), entry.size_bytes)
                || (row.category() == FileCategory::Video && entry.play_key.is_none())
            {
                skip(ctx, &row, IssueCode::RepairRemoteChanged);
                continue;
            }
            if request.action() == RepairAction::RebuildStrm
                && (rel != row.remote_rel_path() || entry.play_key.as_ref() != row.play_key())
            {
                skip(ctx, &row, IssueCode::RepairRemoteChanged);
                continue;
            }
            staged.push(StagedItem {
                file_id: entry.file_id.as_str().to_owned(),
                play_key: entry.play_key.as_ref().map(|p| p.as_str().to_owned()),
                file_category: row.category(),
                remote_rel_path: rel,
                size_bytes: entry.size_bytes,
                sha1: entry.sha1.as_ref().map(|s| s.as_str().to_owned()),
                remote_mtime: entry.mtime,
            });
        }
        sync_runs::commit_page(ctx.db(), ctx.run_id, &staged, &cp).await?;
        ctx.stat(|s| s.remote_files += staged.len() as u64);
    }
    Ok(ListingResult::default())
}

/// Resolve the recorded parent from the task root, then verify its live
/// ancestor chain before and after listing. An object moved elsewhere is
/// left for a full scan; repairs never guess across roots or identities.
async fn recheck(
    ctx: &RunCtx<'_>,
    parent: &str,
    rows: &[MediaFile],
    budget: &mut usize,
    strict: bool,
) -> std::result::Result<Option<Vec<FileEntry>>, Stop> {
    if !parent.is_empty() {
        validate_relative_path(parent).map_err(AdapterError::from)?;
    }
    let Some(dir) = resolve_parent(ctx, parent, budget, strict).await? else {
        return Ok(None);
    };
    let ids: HashSet<_> = rows.iter().map(|r| r.file_id().as_str()).collect();
    let files = find_entries(
        ctx,
        &dir,
        |e| (strict || !e.is_dir) && ids.contains(e.file_id.as_str()),
        (!strict).then_some(ids.len()),
        budget,
    )
    .await?;
    if !verify_parent(ctx, &dir, parent).await? {
        return Ok(None);
    }
    Ok(Some(files))
}

async fn verify_parent(
    ctx: &RunCtx<'_>,
    dir: &FileId,
    rel: &str,
) -> std::result::Result<bool, Stop> {
    if rel.is_empty() {
        return Ok(dir == ctx.task.remote_root_id());
    }
    match ctx.ancestors(dir).await {
        DriverOutcome::Ok(nodes) => Ok(
            matches!(interpret_chain(&nodes, dir.as_str(), ctx.task.remote_root_id().as_str()),
            Chain::Inside { rel_path, .. } if rel_path == rel),
        ),
        DriverOutcome::Paused => Err(Stop::Paused),
        DriverOutcome::Aborted(r) => Err(Stop::Aborted(r)),
        DriverOutcome::Failed => Err(Stop::Failed),
    }
}

async fn find_entries(
    ctx: &RunCtx<'_>,
    dir: &FileId,
    matches: impl Fn(&FileEntry) -> bool,
    wanted: Option<usize>,
    budget: &mut usize,
) -> std::result::Result<Vec<FileEntry>, Stop> {
    let mut found = Vec::new();
    let mut offset = 0u64;
    let mut total = None;
    let mut seen = HashSet::new();
    for _ in 0..100 {
        if *budget == 0 {
            return Err(Stop::Aborted(
                "file repair listing limit reached; narrow the selection or run a full sync".into(),
            ));
        }
        *budget -= 1;
        match ctx.live_page(dir, offset).await {
            PageResult::Page(page) => {
                ctx.stat(|s| s.pages += 1);
                if wanted.is_none() {
                    let count = page.total_count.ok_or(Stop::Failed)?;
                    let end = offset
                        .checked_add(page.entries.len() as u64)
                        .ok_or(Stop::Failed)?;
                    if total.replace(count).is_some_and(|n| n != count)
                        || end > count
                        || page.next_offset != (end < count).then_some(end)
                    {
                        return Err(Stop::Failed);
                    }
                }
                for e in page.entries {
                    // Never trust entries leaked from another parent or unsafe names.
                    if e.parent_id != *dir
                        || e.name.contains('/')
                        || e.name.is_empty()
                        || validate_relative_path(&e.name).is_err()
                    {
                        return Err(Stop::Failed);
                    }
                    if !seen.insert(e.file_id.clone()) {
                        if wanted.is_none() {
                            return Err(Stop::Failed);
                        }
                        continue;
                    }
                    if matches(&e) {
                        found.push(e);
                    }
                }
                if wanted.is_some_and(|n| found.len() >= n) {
                    return Ok(found);
                }
                match page.next_offset {
                    None => return Ok(found),
                    Some(next) if next > offset => offset = next,
                    _ => return Err(Stop::Failed),
                }
            }
            PageResult::Paused => return Err(Stop::Paused),
            PageResult::Aborted(reason) => return Err(Stop::Aborted(reason)),
            PageResult::Failed => return Err(Stop::Failed),
        }
    }
    Err(Stop::Aborted(
        "file repair directory exceeds 100 pages; run a full sync".into(),
    ))
}

async fn resolve_parent(
    ctx: &RunCtx<'_>,
    parent: &str,
    budget: &mut usize,
    strict: bool,
) -> std::result::Result<Option<FileId>, Stop> {
    let components: Vec<_> = parent.split('/').filter(|p| !p.is_empty()).collect();
    if components.len() > ctx.policy.config.max_depth as usize {
        return Err(Stop::Failed);
    }
    let mut dir = ctx.task.remote_root_id().clone();
    for name in components {
        let found = find_entries(
            ctx,
            &dir,
            |e| e.is_dir && e.name == name,
            (!strict).then_some(1),
            budget,
        )
        .await?;
        let [child] = found.as_slice() else {
            return Ok(None);
        };
        dir = child.file_id.clone();
    }
    if !verify_parent(ctx, &dir, parent).await? {
        return Ok(None);
    }
    Ok(Some(dir))
}

/// A staged name collision only selects a candidate. Re-read the complete
/// parent and verify both identities before changing the registered URL.
pub(crate) async fn replacement(
    ctx: &RunCtx<'_>,
    old: &MediaFile,
    new: &vane_library::materialize::StagedFile,
) -> Result<bool> {
    if ctx.stats_snapshot().truncated_dirs != 0 {
        return Ok(false);
    }
    let (parent, name) = old
        .remote_rel_path()
        .rsplit_once('/')
        .unwrap_or(("", old.remote_rel_path()));
    let old_id = old.file_id().as_str();
    let evidence = || {
        vane_db::repos::events::current_file_deletion(
            ctx.db(),
            ctx.task.id(),
            old_id,
            old.last_seen_at(),
        )
    };
    let proof = match crate::directory::presence(ctx, old_id).await? {
        vane_drivers::ObjectPresence::Present(_) => return Ok(false),
        vane_drivers::ObjectPresence::Missing => None,
        vane_drivers::ObjectPresence::Unknown => {
            let Some(proof) = evidence().await? else {
                return Ok(false);
            };
            let hint = &proof.2;
            if hint["name"] != name
                || hint["size"].as_str().and_then(|s| s.parse::<u64>().ok())
                    != Some(old.size_bytes())
                || !old.sha1().is_some_and(|sha| {
                    hint["sha1"]
                        .as_str()
                        .is_some_and(|v| v.eq_ignore_ascii_case(sha.as_str()))
                })
            {
                return Ok(false);
            }
            Some(proof)
        }
    };
    let checked = async {
        let mut budget = 100;
        let Some(dir) = resolve_parent(ctx, parent, &mut budget, true).await? else {
            return Ok(false);
        };
        if proof
            .as_ref()
            .is_some_and(|p| p.2["parent_id"] != dir.as_str())
        {
            return Ok(false);
        }
        let entries = find_entries(
            ctx,
            &dir,
            |e| e.name == name || e.file_id == *old.file_id(),
            None,
            &mut budget,
        )
        .await?;
        let [entry] = entries.as_slice() else {
            return Ok(false);
        };
        Ok(!entry.is_dir
            && entry.name == name
            && entry.file_id == *new.file_id()
            && entry.sha1.as_ref() == new.sha1()
            && entry.size_bytes == new.size_bytes()
            && entry.play_key.as_ref() == new.play_key()
            && verify_parent(ctx, &dir, parent).await?)
    }
    .await;
    match checked {
        Ok(true) => {}
        Ok(false) => return Ok(false),
        Err(Stop::Error(e)) => return Err(*e),
        Err(_) => {
            return Err(AdapterError::RecheckAborted(
                "replacement directory could not be verified".into(),
            ));
        }
    }
    ctx.check_cancelled().await?;
    ctx.root()?.recheck(&ctx.engine.blocking_fs).await?;
    Ok(proof.is_none() || evidence().await? == proof)
}
