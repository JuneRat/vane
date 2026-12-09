//! Bounded, explicit file repair. Selections survive cooldown in the run
//! checkpoint; each resume discards staged facts and rechecks the remote tree.
use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;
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
    enums::{FileCategory, FileStatus},
};

use crate::{
    Result, SyncError,
    incremental::{Chain, interpret_chain},
    pipeline::{DriverOutcome, ListingResult, PageResult, RunCtx, Stop},
    progress::IssueCode,
};

/// The operation is preserved when a run pauses or the process restarts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RepairAction {
    /// Retry selected files using live remote facts and normal materialisation.
    Retry,
    /// Only recreate missing ACTIVE video STRMs at their registered paths.
    RebuildStrm,
}

/// Snapshot selected by the operator; versions are validated under the task lock.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepairFile {
    pub id: Uuid,
    pub row_version: u64,
}

/// Validated bounded selection; no caller-supplied paths or remote identifiers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepairRequest {
    action: RepairAction,
    files: Vec<RepairFile>,
}

impl RepairRequest {
    pub fn new(action: RepairAction, files: Vec<RepairFile>) -> Result<Self> {
        let request = Self { action, files };
        request.validate()?;
        Ok(request)
    }

    pub fn action(&self) -> RepairAction {
        self.action
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let mut ids = HashSet::new();
        if self.files.is_empty()
            || self.files.len() > 100
            || self
                .files
                .iter()
                .any(|f| !ids.insert(f.id) || f.row_version == 0 || f.row_version > i64::MAX as u64)
        {
            return Err(SyncError::RepairSelection(
                "select 1..=100 distinct files with valid versions".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn matches(&self, row: &MediaFile) -> bool {
        self.files
            .iter()
            .any(|f| f.id == row.id().as_uuid() && f.row_version == row.row_version())
            && eligible(row, self.action)
    }
}

fn eligible(row: &MediaFile, action: RepairAction) -> bool {
    match action {
        RepairAction::Retry => {
            !matches!(row.status(), FileStatus::Deleted | FileStatus::DeleteFrozen)
        }
        RepairAction::RebuildStrm => {
            row.status() == FileStatus::Active && row.category() == FileCategory::Video
        }
    }
}

pub(crate) async fn validate_selection(
    pool: &PgPool,
    task: &SyncTask,
    request: &RepairRequest,
) -> Result<()> {
    request.validate()?;
    for file in &request.files {
        let row = media_files::get(pool, MediaFileId::from_uuid(file.id))
            .await?
            .ok_or_else(|| {
                SyncError::RepairSelection("file no longer exists; refresh the list".into())
            })?;
        if row.task_id() != task.id()
            || row.account_id() != task.account_id()
            || !request.matches(&row)
        {
            return Err(SyncError::RepairSelection(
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
    request.validate()?;
    let cp = serde_json::to_value(request)?;
    sync_runs::restart_listing(ctx.db(), ctx.run_id, &cp).await?;
    let mut groups: BTreeMap<String, Vec<MediaFile>> = BTreeMap::new();
    for selected in &request.files {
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
        let facts = match recheck(ctx, &parent, &rows, &mut remaining_pages).await {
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
            let Some(entry) = facts.iter().find(|e| e.file_id == *row.file_id()) else {
                skip(ctx, &row, IssueCode::RepairRemoteMissing);
                continue;
            };
            let rel = crate::incremental::join_rel(&parent, &entry.name);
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
            if request.action == RepairAction::RebuildStrm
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
) -> std::result::Result<Option<Vec<FileEntry>>, Stop> {
    if !parent.is_empty() {
        validate_relative_path(parent).map_err(SyncError::from)?;
    }
    let components: Vec<_> = parent.split('/').filter(|p| !p.is_empty()).collect();
    if components.len() > ctx.policy.config.max_depth as usize {
        return Err(Stop::Failed);
    }
    let mut dir = ctx.task.remote_root_id().clone();
    for name in components {
        let found = find_entries(ctx, &dir, |e| e.is_dir && e.name == name, 1, budget).await?;
        let Some(child) = found.first() else {
            return Ok(None);
        };
        dir = child.file_id.clone();
    }
    if !verify_parent(ctx, &dir, parent).await? {
        return Ok(None);
    }
    let ids: HashSet<_> = rows.iter().map(|r| r.file_id().as_str()).collect();
    let files = find_entries(
        ctx,
        &dir,
        |e| !e.is_dir && ids.contains(e.file_id.as_str()),
        ids.len(),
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
    wanted: usize,
    budget: &mut usize,
) -> std::result::Result<Vec<FileEntry>, Stop> {
    let mut found = Vec::new();
    let mut offset = 0;
    let mut seen = HashSet::new();
    for _ in 0..100 {
        if *budget == 0 {
            return Err(Stop::Aborted(
                "file repair listing limit reached; narrow the selection or run a full sync".into(),
            ));
        }
        *budget -= 1;
        match ctx.list_page(dir, offset).await {
            PageResult::Page(page) => {
                ctx.stat(|s| s.pages += 1);
                for e in page.entries {
                    // Never trust entries leaked from another parent or unsafe names.
                    if e.parent_id != *dir
                        || e.name.contains('/')
                        || e.name.is_empty()
                        || validate_relative_path(&e.name).is_err()
                    {
                        return Err(Stop::Failed);
                    }
                    if matches(&e) && seen.insert(e.file_id.clone()) {
                        found.push(e);
                    }
                }
                if found.len() >= wanted {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_empty_duplicate_and_invalid_version_selections() {
        let file = RepairFile {
            id: Uuid::now_v7(),
            row_version: 1,
        };
        assert!(RepairRequest::new(RepairAction::Retry, vec![]).is_err());
        assert!(RepairRequest::new(RepairAction::Retry, vec![file.clone(), file.clone()]).is_err());
        assert!(
            RepairRequest::new(
                RepairAction::Retry,
                vec![RepairFile {
                    row_version: 0,
                    ..file.clone()
                }]
            )
            .is_err()
        );
        assert!(RepairRequest::new(RepairAction::Retry, vec![file]).is_ok());
    }
}
