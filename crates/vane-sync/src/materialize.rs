//! Steps 3–5 of the pipeline (architecture.md §6.2, database.md §4.5):
//! converge crash-leftover intents, diff the staged remote tree against
//! `media_files`, perform non-clobbering moves, create/update files under the
//! `WRITING` intent with strong-fingerprint safe adoption, and refresh every
//! seen row.
//!
//! Invariants:
//! - existing `ACTIVE` paths are sticky — only a remote rename moves a file;
//! - a new video takes `{stem}.strm`, then `{stem} - {ext}.strm`, then
//!   `{stem} - {ext}.{hash6}.strm` (see [`crate::names`]);
//! - nothing on disk is ever overwritten except a path Vane already owns for
//!   the same `file_id` (content update via replacing rename);
//! - a foreign file at a target is adopted only on a strong fingerprint,
//!   otherwise the row becomes `CONFLICT_CREATE` and the file is left alone.

use crate::progress::{ActivityKind, IssueCode, Stage};
use std::collections::{HashMap, HashSet};

use sha1::{Digest, Sha1};
use time::OffsetDateTime;
use vane_core::{
    entity::MediaFile as DomainFile,
    enums::{FileCategory, FileStatus},
    ids::{FileId, MediaFileId, PlayKey, Sha1Hex},
    strm::{self, InternalBase, StrmUrl},
};
use vane_db::{
    repos::{
        media_files::{self, RemoteMeta},
        pending_deletes, sync_runs,
    },
    rows::SyncRunItemRow,
};
use vane_drivers::{DriverError, ErrorKind};

use crate::{
    SyncError,
    error::Result,
    fsops::{self, ReadOutcome},
    names,
    pipeline::{RunCtx, Taken, dir_key},
};

/// Phase result consumed by the pipeline's destructive and watermark gates.
pub(crate) enum MaterializeOutcome {
    Completed { watermark_eligible: bool },
    Paused,
    Aborted(String),
}

/// Strong fingerprint deciding whether existing on-disk bytes are Vane's own.
#[derive(Clone)]
enum Fingerprint {
    /// `.strm`: bytes equal the canonical URL (or the same `/p/` tail under a
    /// configured alias base).
    Strm(StrmUrl),
    /// Metadata: remote `sha1` present and `(size, sha1)` equal.
    Meta { size: u64, sha1: Option<Sha1Hex> },
}

impl Fingerprint {
    fn matches(&self, bases: &[InternalBase], bytes: &[u8]) -> bool {
        match self {
            Self::Strm(expected) => {
                let refs: Vec<&InternalBase> = bases.iter().collect();
                strm::is_adoptable_strm_content(bytes, expected, &refs)
            }
            Self::Meta { size, sha1 } => match sha1 {
                Some(want) => bytes.len() as u64 == *size && hex_sha1(bytes) == want.as_str(),
                None => false,
            },
        }
    }

    fn max_bytes(&self) -> u64 {
        match self {
            Self::Strm(_) => 4096,
            Self::Meta { .. } => names::SUBTITLE_NFO_MAX_BYTES,
        }
    }
}

fn hex_sha1(bytes: &[u8]) -> String {
    Sha1::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Steps 3–5.
///
/// `FULL` runs see the whole tree, so a live row missing from the staging
/// table has vanished remotely. `INCREMENTAL` / `PATH_TRIGGER` runs see a
/// slice of it: for them "not staged" means *unknown*, so step 3 (converging
/// leftover intents whose file is gone) and the move-candidate adoption of
/// `sync_item` (a live row that "vanished" this run re-identified by
/// `play_key` / `(sha1, size)`) are both skipped — they would otherwise
/// converge a `WRITING` row in an unlisted directory to `DELETED`, or hand a
/// copied file the identity of its still-existing original.
pub(crate) async fn run(ctx: &RunCtx<'_>) -> Result<MaterializeOutcome> {
    let pool = ctx.db();
    let staged = sync_runs::staged_items(pool, ctx.run_id).await?;
    let staged_ids: HashSet<&str> = staged.iter().map(|i| i.file_id.as_str()).collect();

    // Step 3: crash-leftover WRITING/MOVING intents whose file is gone
    // remotely — a judgement only a full scan can make.
    if !ctx.partial {
        for row in media_files::list_pending_intents(pool, ctx.task.id()).await? {
            ctx.check_cancelled().await?;
            if !ctx.covers(row.remote_rel_path())
                || staged_ids.contains(row.file_id().as_str())
                || !ctx.task.sync_options().includes_file(
                    row.remote_rel_path(),
                    row.category(),
                    row.size_bytes(),
                )
            {
                continue;
            }
            if let Err(e) = converge_orphan_intent(ctx, &row).await {
                tracing::error!(file_id = row.file_id().as_str(), error = %e, "converging orphan intent failed");
                ctx.record_fs_error();
                ctx.progress.issue(
                    IssueCode::FileOperationFailed,
                    row.local_rel_path(),
                    Some(row.file_id().as_str()),
                );
            }
        }
    }

    let live = if ctx.partial {
        media_files::list_staged_live(pool, ctx.task.id(), ctx.run_id).await?
    } else {
        media_files::list_live(pool, ctx.task.id()).await?
    };
    let index = LiveIndex::new(&live, &staged_ids, !ctx.partial);
    let mut taken: Taken = HashMap::new();
    // Names outside a partial scan still reserve their local paths. Fetch only
    // paths for that case, instead of every complete domain entity in the task.
    let mut reserve = |rel: &str| {
        let (dir, name) = split_local(rel);
        taken.entry(dir).or_default().insert(name.to_owned());
    };
    if ctx.partial {
        for rel in media_files::live_local_paths(pool, ctx.task.id()).await? {
            reserve(&rel);
        }
    } else {
        for rel in live.iter().filter_map(|row| row.local_rel_path()) {
            reserve(rel);
        }
    }

    // Every staged file is a remote fact: its row counts as seen whatever the
    // local filesystem does below, so a transient FS error on one file never
    // advances that file's missing counter (step 6).
    let mut seen = Vec::new();
    ctx.progress.stage(Stage::Materializing);
    ctx.progress.total(staged.len());
    for item in &staged {
        ctx.check_cancelled().await?;
        if ctx.materialize_interrupt().is_some() {
            break;
        }
        if ctx.repair.is_some() && !allow_repair(ctx, item).await? {
            ctx.progress.processed();
            continue;
        }
        seen.push(item.file_id.clone());
        let _activity = ctx.progress.activity(
            ActivityKind::File,
            Some(&item.remote_rel_path),
            Some(&item.file_id),
        );
        let before = ctx.stats_snapshot();
        if let Err(e) = sync_item(ctx, item, &index, &mut taken).await {
            match e {
                e @ (SyncError::Db(_) | SyncError::Core(_)) => return Err(e),
                e => {
                    tracing::error!(file_id = %item.file_id, rel = %item.remote_rel_path, error = %e, "materialising file failed");
                    ctx.record_fs_error();
                }
            }
        }
        let after = ctx.stats_snapshot();
        for (increased, code) in [
            (
                after.fs_errors > before.fs_errors,
                IssueCode::FileOperationFailed,
            ),
            (
                after.download_failures > before.download_failures,
                IssueCode::DownloadFailed,
            ),
            (
                after.conflicts_create > before.conflicts_create,
                IssueCode::CreateConflict,
            ),
            (
                after.conflicts_move > before.conflicts_move,
                IssueCode::MoveConflict,
            ),
            (
                after.unsupported_renames > before.unsupported_renames,
                IssueCode::UnsupportedRename,
            ),
            (
                after.skipped_no_play_key > before.skipped_no_play_key,
                IssueCode::MissingPlayKey,
            ),
        ] {
            if increased {
                ctx.progress
                    .issue(code, Some(&item.remote_rel_path), Some(&item.file_id));
            }
        }
        ctx.progress.processed();
    }
    if !seen.is_empty() {
        media_files::touch_seen(
            pool,
            ctx.task.id(),
            ctx.run_seq,
            &seen,
            OffsetDateTime::now_utc(),
        )
        .await?;
    }
    Ok(match ctx.materialize_interrupt() {
        Some(crate::pipeline::MaterializeInterrupt::Paused) => MaterializeOutcome::Paused,
        Some(crate::pipeline::MaterializeInterrupt::Aborted(reason)) => {
            MaterializeOutcome::Aborted(reason)
        }
        None => MaterializeOutcome::Completed {
            watermark_eligible: ctx.watermark_eligible(),
        },
    })
}

/// `("a/b/", "name")` for a local relative path; `("", "name")` at the root,
/// matching [`dir_key`] of an empty component list so root-level files reserve
/// their names too.
fn split_local(rel: &str) -> (String, &str) {
    match rel.rsplit_once('/') {
        Some((dir, name)) => (format!("{dir}/"), name),
        None => (String::new(), rel),
    }
}

fn parse_category(raw: &str) -> Result<FileCategory> {
    raw.parse()
        .map_err(|e| SyncError::Inconsistent(format!("file_category: {e}")))
}

fn item_play_key(item: &SyncRunItemRow) -> Result<Option<PlayKey>> {
    item.play_key
        .as_deref()
        .map(PlayKey::new)
        .transpose()
        .map_err(|e| SyncError::Core(e.into()))
}

fn item_sha1(item: &SyncRunItemRow) -> Result<Option<Sha1Hex>> {
    item.sha1
        .as_deref()
        .map(Sha1Hex::new)
        .transpose()
        .map_err(|e| SyncError::Core(e.into()))
}

fn item_size(item: &SyncRunItemRow) -> u64 {
    u64::try_from(item.size_bytes).unwrap_or(0)
}

fn video_ext(rel_path: &str) -> Result<vane_core::ids::Ext> {
    strm::ext_from_remote_name(names::split_remote(rel_path)?.1)
        .ok_or_else(|| SyncError::Inconsistent(format!("video without extension: {rel_path}")))
}

fn strm_content(ctx: &RunCtx<'_>, item: &SyncRunItemRow) -> Result<StrmUrl> {
    let key = item_play_key(item)?
        .ok_or_else(|| SyncError::Inconsistent("video without play_key".into()))?;
    Ok(strm::build(
        &ctx.policy.internal_base,
        ctx.driver_kind,
        &key,
        &video_ext(&item.remote_rel_path)?,
    ))
}

/// Whether a regular file sits at `rel` (symlinks and directories do not count).
fn exists_regular(ctx: &RunCtx<'_>, rel: &str) -> Result<bool> {
    let (dirs, name) = names::split_remote(rel)?;
    let refs: Vec<&str> = dirs;
    let Ok(dir) = fsops::open_dir_below(ctx.root.file(), &refs, false) else {
        return Ok(false);
    };
    Ok(matches!(
        fsops::entry_kind(&dir, name)?,
        Some(fsops::EntryKind::Regular)
    ))
}

/// The strong fingerprint of the bytes a live row is expected to hold on disk.
fn row_fingerprint(ctx: &RunCtx<'_>, row: &DomainFile) -> Result<Fingerprint> {
    fingerprint_for_row(&ctx.policy, row)
}

fn fingerprint_for_row(policy: &crate::SyncPolicy, row: &DomainFile) -> Result<Fingerprint> {
    if row.category() == FileCategory::Video {
        Ok(Fingerprint::Strm(strm::build(
            &policy.internal_base,
            row.driver_kind(),
            row.play_key()
                .ok_or_else(|| SyncError::Inconsistent("video without play_key".into()))?,
            &video_ext(row.remote_rel_path())?,
        )))
    } else {
        Ok(Fingerprint::Meta {
            size: row.size_bytes(),
            sha1: row.sha1().cloned(),
        })
    }
}

/// Snapshot of the registered local path; never returns file contents or URLs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LocalFileState {
    Untracked,
    Missing,
    Matches,
    PresentUnverified,
    Different,
    NotRegular,
    Unavailable,
}

pub fn inspect_local(
    root: &crate::RootDir,
    row: &DomainFile,
    policy: &crate::SyncPolicy,
) -> LocalFileState {
    if matches!(
        row.status(),
        FileStatus::Deleted | FileStatus::ConflictCreate
    ) {
        return LocalFileState::Untracked;
    }
    let Some(rel) = row.local_rel_path() else {
        return LocalFileState::Untracked;
    };
    let Ok((dirs, name)) = names::split_remote(rel) else {
        return LocalFileState::Unavailable;
    };
    let dir = match fsops::open_dir_below(root.file(), &dirs, false) {
        Ok(dir) => dir,
        Err(e) if fsops::is_not_found(&e) => return LocalFileState::Missing,
        Err(_) => return LocalFileState::Unavailable,
    };
    let Ok(fp) = fingerprint_for_row(policy, row) else {
        return LocalFileState::Unavailable;
    };
    match fsops::read_regular(&dir, name, fp.max_bytes()) {
        Ok(ReadOutcome::Absent) => LocalFileState::Missing,
        Ok(ReadOutcome::NotRegular(_)) => LocalFileState::NotRegular,
        Ok(ReadOutcome::Content(bytes)) if fp.matches(&policy.internal_base_aliases, &bytes) => {
            LocalFileState::Matches
        }
        Ok(ReadOutcome::Content(_))
            if row.category() != FileCategory::Video && row.sha1().is_none() =>
        {
            LocalFileState::PresentUnverified
        }
        Ok(_) => LocalFileState::Different,
        Err(_) => LocalFileState::Unavailable,
    }
}

async fn allow_repair(ctx: &RunCtx<'_>, item: &SyncRunItemRow) -> Result<bool> {
    let Some(request) = &ctx.repair else {
        return Ok(true);
    };
    let Some(row) = media_files::get_by_file_id(ctx.db(), ctx.task.id(), &item.file_id).await?
    else {
        return Ok(false);
    };
    let issue = if !request.matches(&row) {
        Some(IssueCode::RepairStale)
    } else if let Some(rel) = row.local_rel_path() {
        let fp = row_fingerprint(ctx, &row)?;
        match read_target(ctx, rel, fp.max_bytes()) {
            Ok(ReadOutcome::Absent) => None,
            Ok(ReadOutcome::Content(bytes))
                if fp.matches(&ctx.policy.internal_base_aliases, &bytes) =>
            {
                (request.action() == crate::repair::RepairAction::RebuildStrm)
                    .then_some(IssueCode::RepairNotMissing)
            }
            _ => Some(IssueCode::RepairLocalOccupied),
        }
    } else {
        None
    };
    if let Some(code) = issue {
        crate::repair::skip(ctx, &row, code);
        return Ok(false);
    }
    Ok(true)
}

/// Whether the regular file at `rel` carries exactly the row's own bytes.
/// Anything else — absent, non-regular, foreign content — is `false`, so a
/// path is only ever adopted on a strong fingerprint (database.md §4.5).
fn holds_own_bytes(ctx: &RunCtx<'_>, row: &DomainFile, rel: &str) -> Result<bool> {
    let fp = row_fingerprint(ctx, row)?;
    Ok(matches!(
        read_target(ctx, rel, fp.max_bytes())?,
        ReadOutcome::Content(b) if fp.matches(&ctx.policy.internal_base_aliases, &b)
    ))
}

/// Reconcile one leftover intent whose remote file disappeared.
async fn converge_orphan_intent(ctx: &RunCtx<'_>, row: &DomainFile) -> Result<()> {
    let pool = ctx.db();
    let id = row.id();
    let Some(current) = media_files::get(pool, id).await? else {
        return Ok(());
    };
    let t = |status: FileStatus, local: Option<&str>| media_files::Transition {
        status,
        local_rel_path: local.map(str::to_owned),
        pending_target_path: None,
    };
    match current.status() {
        FileStatus::Writing => {
            let target = current.local_rel_path().unwrap_or_default().to_owned();
            let fp = row_fingerprint(ctx, &current)?;
            let outcome = read_target(ctx, &target, fp.max_bytes())?;
            let next = match outcome {
                ReadOutcome::Content(b) if fp.matches(&ctx.policy.internal_base_aliases, &b) => {
                    t(FileStatus::Active, Some(&target))
                }
                ReadOutcome::Absent => t(FileStatus::Deleted, Some(&target)),
                _ => t(FileStatus::ConflictCreate, None),
            };
            media_files::transition(pool, id, current.row_version(), &next).await?;
            ctx.stat(|s| s.intents_converged += 1);
        }
        FileStatus::Moving => {
            let old = current.local_rel_path().unwrap_or_default().to_owned();
            let new = current.pending_target_path().unwrap_or_default().to_owned();
            let next = if exists_regular(ctx, &old)? {
                // The move never happened: the file is still at the old path.
                t(FileStatus::Active, Some(&old))
            } else if holds_own_bytes(ctx, &current, &new)? {
                // The rename completed before the crash.
                t(FileStatus::Active, Some(&new))
            } else {
                // Nothing of ours is verifiable on disk (a foreign file at the
                // target is never adopted, so it is never unlinked either).
                t(FileStatus::Deleted, None)
            };
            media_files::transition(pool, id, current.row_version(), &next).await?;
            ctx.stat(|s| s.intents_converged += 1);
        }
        _ => {}
    }
    Ok(())
}

fn read_target(ctx: &RunCtx<'_>, rel: &str, max: u64) -> Result<ReadOutcome> {
    let (dirs, name) = names::split_remote(rel)?;
    let refs: Vec<&str> = dirs;
    let dir = match fsops::open_dir_below(ctx.root.file(), &refs, false) {
        Ok(d) => d,
        // The parent never got created before the crash: nothing was written.
        Err(e) if fsops::is_not_found(&e) || fsops::is_not_dir(&e) => {
            return Ok(ReadOutcome::Absent);
        }
        Err(e) => return Err(e.into()),
    };
    Ok(fsops::read_regular(&dir, name, max)?)
}

/// Plan the local path for a (new or renamed) remote file and register it.
fn plan_path(
    ctx: &RunCtx<'_>,
    item: &SyncRunItemRow,
    category: FileCategory,
    taken: &mut Taken,
) -> Result<String> {
    let policy = ctx.task.path_policy();
    let (dirs, name) = names::split_remote(&item.remote_rel_path)?;
    let dir = names::local_dir_components(&policy, &dirs)?;
    let entry = taken.entry(dir_key(&dir)).or_default();
    let file_id = FileId::new(&item.file_id)?;
    let file_name = match category {
        FileCategory::Video => names::video_name(
            &policy,
            name,
            &video_ext(&item.remote_rel_path)?,
            &file_id,
            entry,
        )?,
        _ => names::meta_name(&policy, name, &file_id, entry)?,
    };
    entry.insert(file_name.clone());
    Ok(names::join_rel(&dir, &file_name))
}

/// Decide and perform the local effects of one staged remote file.
async fn sync_item(
    ctx: &RunCtx<'_>,
    item: &SyncRunItemRow,
    index: &LiveIndex<'_>,
    taken: &mut Taken,
) -> Result<()> {
    let pool = ctx.db();
    let category = parse_category(&item.file_category)?;
    if !ctx
        .task
        .sync_options()
        .includes_file(&item.remote_rel_path, category, item_size(item))
    {
        return Ok(());
    }
    // Move matching: `file_id`, then the `play_key` / unique `(sha1, size)`
    // fallback for an object that lives on under a new id (architecture.md
    // §6.4). An adoption needs the new id to be free — `UNIQUE (task_id,
    // file_id)` — and the candidate not yet re-identified by an earlier
    // arrival of this run. The fallback reads "vanished" as "not staged this
    // run", which only a full scan is entitled to say.
    let (existing, adopted) = match index.by_id.get(item.file_id.as_str()).copied() {
        Some(r) => (r, false),
        None if ctx.partial => return create_new(ctx, item, category, taken).await,
        None => match index.move_candidate(item).filter(|r| {
            ctx.covers(r.remote_rel_path())
                && ctx.task.sync_options().includes_file(
                    r.remote_rel_path(),
                    r.category(),
                    r.size_bytes(),
                )
        }) {
            Some(c)
                if media_files::get_by_file_id(pool, ctx.task.id(), &item.file_id)
                    .await?
                    .is_none() =>
            {
                (c, true)
            }
            _ => return create_new(ctx, item, category, taken).await,
        },
    };
    let mut row = media_files::get(pool, existing.id())
        .await?
        .ok_or_else(|| SyncError::Inconsistent("row vanished".into()))?;
    if adopted && row.file_id() != existing.file_id() {
        // Re-identified by an earlier arrival of this run: a fresh row after all.
        return create_new(ctx, item, category, taken).await;
    }
    if row.status() == FileStatus::DeleteFrozen {
        row = unfreeze(ctx, &row).await?;
    }
    let play_key = item_play_key(item)?;
    // Remote facts changed in place (content replaced, pick code changed, or
    // the whole identity for an adoption). Content-dependent facts are
    // persisted only after the local copy reflects them (step 5), so a failed
    // download keeps the change signal for the next run.
    let sha1 = item_sha1(item)?;
    // Whether the remote bytes behind this row changed: the `.strm` follows
    // the pick code, metadata follows `(size, sha1, mtime)`.
    let content_changed = match category {
        FileCategory::Video => row.play_key() != play_key.as_ref(),
        _ => {
            row.size_bytes() != item_size(item)
                || row.sha1() != sha1.as_ref()
                || row.remote_mtime() != item.remote_mtime
        }
    };
    let facts_changed = adopted
        || row.play_key() != play_key.as_ref()
        || row.remote_rel_path() != item.remote_rel_path
        || row.size_bytes() != item_size(item)
        || row.sha1() != sha1.as_ref()
        || row.remote_mtime() != item.remote_mtime;
    let meta = RemoteMeta {
        play_key: play_key.as_ref().map(|k| k.as_str().to_owned()),
        remote_rel_path: item.remote_rel_path.clone(),
        size_bytes: item_size(item),
        sha1: item.sha1.clone(),
        remote_mtime: item.remote_mtime,
    };
    let same_remote = row.remote_rel_path() == item.remote_rel_path && row.category() == category;
    let sticky =
        same_remote && row.status() == FileStatus::Active && row.local_rel_path().is_some();
    let desired = match row.local_rel_path() {
        Some(p) if sticky => p.to_owned(),
        _ => {
            // The row's own current name must not count as a collision with itself.
            if let Some(cur) = row.local_rel_path() {
                let (dir, name) = split_local(cur);
                if let Some(set) = taken.get_mut(&dir) {
                    set.remove(name);
                }
            }
            plan_path(ctx, item, category, taken)?
        }
    };
    // Step 4: remote rename → non-clobbering move.
    if let Some(cur) = row.local_rel_path().map(str::to_owned)
        && cur != desired
    {
        row = move_row(ctx, &row, &cur, &desired).await?;
        if row.status() == FileStatus::ConflictMove {
            // The held path stays reserved whichever way this goes.
            let (dir, name) = split_local(&cur);
            taken.entry(dir).or_default().insert(name.to_owned());
            if exists_regular(ctx, &cur)? {
                // Blocked: the file stays at its old path; nothing is created
                // at the target. Its content is brought in line in place first
                // (an adopted object carries a new pick code), and only then
                // are the remote facts recorded — a deferred or failed
                // download leaves them uncommitted so the change signal
                // survives until the content really landed.
                let content_in_line = if adopted || content_changed {
                    refresh_held_content(ctx, &row, item, category).await?
                } else {
                    true
                };
                if facts_changed && content_in_line {
                    commit_remote_meta(
                        ctx,
                        row.id(),
                        adopted.then_some(item.file_id.as_str()),
                        &meta,
                    )
                    .await?;
                }
                return Ok(());
            }
            // The source vanished (crash mid-move): fall through to step 5,
            // which re-creates the file at the target under the `WRITING`
            // intent and refuses a foreign occupant.
        }
    } else if matches!(row.status(), FileStatus::Moving | FileStatus::ConflictMove) {
        // The remote path is back to the held one: the pending move is moot.
        let cur = row.local_rel_path().unwrap_or_default().to_owned();
        settle(
            ctx,
            row.id(),
            row.row_version(),
            FileStatus::Active,
            Some(&cur),
        )
        .await?;
        row = media_files::get(pool, row.id())
            .await?
            .ok_or_else(|| SyncError::Inconsistent("row vanished".into()))?;
    }
    // Step 5: content.
    let owned = row.status() == FileStatus::Active && row.local_rel_path().is_some();
    match category {
        FileCategory::Video => {
            let content = strm_content(ctx, item)?;
            let fp = Fingerprint::Strm(content.clone());
            if ctx
                .repair
                .as_ref()
                .is_some_and(|r| r.action() == crate::repair::RepairAction::RebuildStrm)
            {
                // Missing-only even if an external writer appeared since the
                // precheck: the kernel NOREPLACE operation is authoritative.
                create_at(ctx, &row, &desired, content.as_bytes(), &fp).await?;
            } else if owned {
                ensure_owned_content(ctx, &row, content.as_bytes(), &fp).await?;
            } else {
                create_at(ctx, &row, &desired, content.as_bytes(), &fp).await?;
            }
        }
        _ => {
            // Unchanged only when the row holds the planned path *and* the
            // file is really there with the recorded facts: a vanished local
            // copy is re-created even if the remote did not change.
            let on_disk = owned
                && row.local_rel_path() == Some(desired.as_str())
                && exists_regular(ctx, &desired)?;
            if !on_disk || content_changed {
                if ctx.downloads_halted() {
                    return Ok(());
                }
                let Some(bytes) = download_meta(ctx, item, category).await? else {
                    return Ok(());
                };
                let fp = Fingerprint::Meta {
                    size: item_size(item),
                    sha1: sha1.clone(),
                };
                if on_disk {
                    ensure_owned_content(ctx, &row, &bytes, &fp).await?;
                } else {
                    create_at(ctx, &row, &desired, &bytes, &fp).await?;
                }
            }
        }
    }
    if facts_changed {
        commit_remote_meta(
            ctx,
            row.id(),
            adopted.then_some(item.file_id.as_str()),
            &meta,
        )
        .await?;
    }
    Ok(())
}

/// Persist the remote facts of a row once its local copy is in line (or the
/// move settled as blocked). The content step bumps `row_version`, so the row
/// is re-read first; `new_file_id` re-identifies it with the arrival's id.
async fn commit_remote_meta(
    ctx: &RunCtx<'_>,
    id: MediaFileId,
    new_file_id: Option<&str>,
    meta: &RemoteMeta,
) -> Result<()> {
    let fresh = media_files::get(ctx.db(), id)
        .await?
        .ok_or_else(|| SyncError::Inconsistent("row vanished".into()))?;
    let done = match new_file_id {
        Some(file_id) => {
            media_files::adopt_remote_identity(ctx.db(), id, fresh.row_version(), file_id, meta)
                .await?
        }
        None => media_files::update_remote_meta(ctx.db(), id, fresh.row_version(), meta).await?,
    };
    if done.is_some() {
        ctx.stat(|s| s.updated += 1);
    }
    Ok(())
}

/// Bring the copy at a blocked row's held path in line with the item; never
/// moves it. `false` when the content could not be refreshed this run
/// (downloads halted or failed) and must be retried later.
async fn refresh_held_content(
    ctx: &RunCtx<'_>,
    row: &DomainFile,
    item: &SyncRunItemRow,
    category: FileCategory,
) -> Result<bool> {
    match category {
        FileCategory::Video => {
            let content = strm_content(ctx, item)?;
            let fp = Fingerprint::Strm(content.clone());
            ensure_owned_content(ctx, row, content.as_bytes(), &fp).await?;
            Ok(true)
        }
        _ => {
            if ctx.downloads_halted() {
                return Ok(false);
            }
            let Some(bytes) = download_meta(ctx, item, category).await? else {
                return Ok(false);
            };
            let fp = Fingerprint::Meta {
                size: item_size(item),
                sha1: item_sha1(item)?,
            };
            ensure_owned_content(ctx, row, &bytes, &fp).await?;
            Ok(true)
        }
    }
}

/// A fixed snapshot: every file ID is indexed; only vanished identities are
/// candidates for a full scan. Ambiguous keys stay ambiguous for the entire run,
/// even after an earlier arrival adopts one row. Live DB checks still prevent
/// adopting the same row twice. Partial scans never build fallback indexes.
struct LiveIndex<'a> {
    by_id: HashMap<&'a str, &'a DomainFile>,
    by_play_key: HashMap<&'a str, Option<&'a DomainFile>>,
    by_fingerprint: HashMap<(&'a str, u64), Option<&'a DomainFile>>,
}

impl<'a> LiveIndex<'a> {
    fn new(live: &'a [DomainFile], staged_ids: &HashSet<&str>, full: bool) -> Self {
        let mut index = Self {
            by_id: HashMap::with_capacity(live.len()),
            by_play_key: HashMap::new(),
            by_fingerprint: HashMap::new(),
        };
        for row in live {
            index.by_id.insert(row.file_id().as_str(), row);
            if !full || staged_ids.contains(row.file_id().as_str()) {
                continue;
            }
            if let Some(pk) = row.play_key() {
                index
                    .by_play_key
                    .entry(pk.as_str())
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(row));
            }
            if let Some(sha1) = row.sha1() {
                index
                    .by_fingerprint
                    .entry((sha1.as_str(), row.size_bytes()))
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(row));
            }
        }
        index
    }

    /// Preserve precedence: a unique play key wins; an absent OR ambiguous
    /// play key may fall back to a unique (SHA1, size) fingerprint.
    fn move_candidate(&self, item: &SyncRunItemRow) -> Option<&'a DomainFile> {
        if let Some(pk) = item.play_key.as_deref()
            && let Some(Some(row)) = self.by_play_key.get(pk)
        {
            return Some(row);
        }
        item.sha1.as_deref().and_then(|sha1| {
            self.by_fingerprint
                .get(&(sha1, item_size(item)))
                .copied()
                .flatten()
        })
    }
}

/// A remote file with no live row: open a `WRITING` intent (reusing a `DELETED`
/// row when the file came back) and materialise it.
async fn create_new(
    ctx: &RunCtx<'_>,
    item: &SyncRunItemRow,
    category: FileCategory,
    taken: &mut Taken,
) -> Result<()> {
    let pool = ctx.db();
    if category == FileCategory::Video {
        if item_size(item) < ctx.task.sync_options().params().min_video_bytes {
            ctx.stat(|s| s.samples_skipped += 1);
            return Ok(());
        }
        if item.play_key.is_none() {
            ctx.stat(|s| s.skipped_no_play_key += 1);
            return Ok(());
        }
    }
    let desired = plan_path(ctx, item, category, taken)?;
    let sha1 = item_sha1(item)?;
    let file_id = FileId::new(&item.file_id)?;
    let row = match media_files::get_by_file_id(pool, ctx.task.id(), item.file_id.as_str()).await? {
        // `DELETED` row coming back: WRITING → ACTIVE on the same row
        // (`UNIQUE (task_id, file_id)` forbids a second row).
        Some(dead) => {
            let t = media_files::Transition {
                status: FileStatus::Writing,
                local_rel_path: Some(desired.clone()),
                pending_target_path: None,
            };
            media_files::transition(pool, dead.id(), dead.row_version(), &t).await?;
            media_files::get(pool, dead.id())
                .await?
                .ok_or_else(|| SyncError::Inconsistent("row vanished".into()))?
        }
        None => {
            let f = DomainFile::begin_write(
                ctx.task.id(),
                ctx.account_id,
                ctx.driver_kind,
                file_id,
                item_play_key(item)?,
                category,
                &item.remote_rel_path,
                &desired,
                item_size(item),
                sha1.clone(),
                item.remote_mtime,
                OffsetDateTime::now_utc(),
            )
            .map_err(|e| SyncError::Core(e.into()))?;
            let inserted = media_files::insert(pool, &f).await?;
            DomainFile::try_from(inserted)?
        }
    };
    let (bytes, fp) = match category {
        FileCategory::Video => {
            let content = strm_content(ctx, item)?;
            let fp = Fingerprint::Strm(content.clone());
            (content.as_bytes().to_vec(), fp)
        }
        _ => {
            if ctx.downloads_halted() {
                return Ok(());
            }
            let Some(bytes) = download_meta(ctx, item, category).await? else {
                return Ok(());
            };
            (
                bytes,
                Fingerprint::Meta {
                    size: item_size(item),
                    sha1: sha1.clone(),
                },
            )
        }
    };
    if category == FileCategory::Video
        && matches!(
            ctx.mode,
            vane_core::enums::SyncRunMode::Event
                | vane_core::enums::SyncRunMode::Incremental
                | vane_core::enums::SyncRunMode::PathTrigger
        )
    {
        vane_db::repos::prewarm::enqueue_new(pool, ctx.task.id(), row.id().as_uuid()).await?;
    }
    create_at(ctx, &row, &desired, &bytes, &fp).await
}

/// Create (or retry a blocked create) at `desired` under the `WRITING`
/// intent: temp file → `RENAME_NOREPLACE` → `ACTIVE`, with strong-fingerprint
/// adoption when the target is already there, `CONFLICT_CREATE` otherwise.
async fn create_at(
    ctx: &RunCtx<'_>,
    row: &DomainFile,
    desired: &str,
    bytes: &[u8],
    fp: &Fingerprint,
) -> Result<()> {
    let pool = ctx.db();
    let mut version = row.row_version();
    if row.local_rel_path() != Some(desired) || row.status() != FileStatus::Writing {
        let t = media_files::Transition {
            status: FileStatus::Writing,
            local_rel_path: Some(desired.to_owned()),
            pending_target_path: None,
        };
        let Some(v) = media_files::transition(pool, row.id(), version, &t).await? else {
            return Ok(()); // stale: re-decided next run
        };
        version = v;
    }
    let (dirs, name) = names::split_remote(desired)?;
    let refs: Vec<&str> = dirs;
    let dir = match fsops::open_dir_below(ctx.root.file(), &refs, true) {
        Ok(d) => d,
        Err(e) => {
            tracing::error!(path = desired, error = %e, "cannot open/create parent directory");
            ctx.record_fs_error();
            return Ok(());
        }
    };
    sweep(ctx, &dir);
    let (tmp, tmp_name) = fsops::create_temp(&dir)?;
    if let Err(e) = fsops::write_all(&tmp, bytes, ctx.task.fsync_files()) {
        let _ = fsops::unlink_file(&dir, &tmp_name);
        return Err(e.into());
    }
    drop(tmp);
    match fsops::rename_noreplace(&dir, &tmp_name, name) {
        Ok(()) => {
            settle(ctx, row.id(), version, FileStatus::Active, Some(desired)).await?;
            ctx.stat(|s| s.created += 1);
        }
        Err(e) if fsops::is_already_exists(&e) => {
            let _ = fsops::unlink_file(&dir, &tmp_name);
            match fsops::read_regular(&dir, name, fp.max_bytes())? {
                ReadOutcome::Content(existing)
                    if fp.matches(&ctx.policy.internal_base_aliases, &existing) =>
                {
                    settle(ctx, row.id(), version, FileStatus::Active, Some(desired)).await?;
                    ctx.stat(|s| s.adopted += 1);
                }
                _ => {
                    settle(ctx, row.id(), version, FileStatus::ConflictCreate, None).await?;
                    ctx.stat(|s| s.conflicts_create += 1);
                    tracing::warn!(
                        path = desired,
                        "target occupied by a foreign file; left untouched (CONFLICT_CREATE)"
                    );
                }
            }
        }
        Err(e) if fsops::is_unsupported(&e) => {
            let _ = fsops::unlink_file(&dir, &tmp_name);
            settle(ctx, row.id(), version, FileStatus::ConflictCreate, None).await?;
            ctx.stat(|s| {
                s.unsupported_renames += 1;
                s.conflicts_create += 1;
            });
            tracing::error!(path = desired, error = %e, "filesystem lacks RENAME_NOREPLACE; refusing to fall back to a replacing rename");
        }
        Err(e) => {
            let _ = fsops::unlink_file(&dir, &tmp_name);
            return Err(e.into());
        }
    }
    Ok(())
}

fn sweep(ctx: &RunCtx<'_>, dir: &std::fs::File) {
    match fsops::sweep_temp_files(dir) {
        Ok(n) if n > 0 => ctx.stat(|s| s.temp_files_swept += n),
        Ok(_) => {}
        Err(e) => tracing::debug!(error = %e, "temp sweep failed"),
    }
}

async fn settle(
    ctx: &RunCtx<'_>,
    id: MediaFileId,
    version: u64,
    status: FileStatus,
    local: Option<&str>,
) -> Result<()> {
    let t = media_files::Transition {
        status,
        local_rel_path: local.map(str::to_owned),
        pending_target_path: None,
    };
    media_files::transition(ctx.db(), id, version, &t).await?;
    Ok(())
}

/// Content of a path Vane owns: compare, replace atomically only when the bytes
/// differ (keeps `mtime` when unchanged); re-create when it vanished locally.
async fn ensure_owned_content(
    ctx: &RunCtx<'_>,
    row: &DomainFile,
    bytes: &[u8],
    fp: &Fingerprint,
) -> Result<()> {
    let Some(rel) = row.local_rel_path() else {
        return Ok(());
    };
    let (dirs, name) = names::split_remote(rel)?;
    let refs: Vec<&str> = dirs;
    let dir = match fsops::open_dir_below(ctx.root.file(), &refs, false) {
        Ok(d) => d,
        Err(e) if ctx.repair.is_some() && fsops::is_not_found(&e) => {
            return create_at(ctx, row, rel, bytes, fp).await;
        }
        Err(e) => {
            tracing::warn!(path = rel, error = %e, "owned path's directory is gone; file will be re-created next run");
            ctx.record_fs_error();
            return Ok(());
        }
    };
    match fsops::read_regular(&dir, name, fp.max_bytes()) {
        Ok(ReadOutcome::Content(current)) if current == bytes => Ok(()),
        Ok(ReadOutcome::Absent) => create_at(ctx, row, rel, bytes, fp).await,
        Ok(ReadOutcome::NotRegular(_)) => {
            tracing::error!(
                path = rel,
                "owned path is a symlink/non-regular file; refusing to touch it"
            );
            ctx.record_fs_error();
            Ok(())
        }
        Ok(current) => {
            if ctx.repair.is_some() {
                let original = row_fingerprint(ctx, row)?;
                if !matches!(current, ReadOutcome::Content(ref bytes) if original.matches(&ctx.policy.internal_base_aliases, bytes))
                {
                    crate::repair::skip(ctx, row, IssueCode::RepairLocalOccupied);
                    return Err(SyncError::RepairSelection(
                        "local content changed before repair".into(),
                    ));
                }
            }
            let (tmp, tmp_name) = fsops::create_temp(&dir)?;
            if let Err(e) = fsops::write_all(&tmp, bytes, ctx.task.fsync_files()) {
                let _ = fsops::unlink_file(&dir, &tmp_name);
                return Err(e.into());
            }
            drop(tmp);
            match fsops::rename_replace(&dir, &tmp_name, name) {
                Ok(()) => {
                    ctx.stat(|s| s.rewritten += 1);
                    Ok(())
                }
                Err(e) => {
                    let _ = fsops::unlink_file(&dir, &tmp_name);
                    Err(e.into())
                }
            }
        }
        Err(e) => Err(e.into()),
    }
}

/// Move a managed file to a new path (step 4): `MOVING` intent →
/// `renameat_with(NOREPLACE)` → `ACTIVE`, or `CONFLICT_MOVE` keeping the old
/// path when the target is occupied / the primitive is unsupported.
async fn move_row(ctx: &RunCtx<'_>, row: &DomainFile, from: &str, to: &str) -> Result<DomainFile> {
    let pool = ctx.db();
    let intent = media_files::Transition {
        status: FileStatus::Moving,
        local_rel_path: Some(from.to_owned()),
        pending_target_path: Some(to.to_owned()),
    };
    let Some(version) = media_files::transition(pool, row.id(), row.row_version(), &intent).await?
    else {
        return Ok(row.clone());
    };
    let (from_dirs, from_name) = names::split_remote(from)?;
    let (to_dirs, to_name) = names::split_remote(to)?;
    let from_dir = fsops::open_dir_below(ctx.root.file(), &from_dirs, false);
    let to_dir = fsops::open_dir_below(ctx.root.file(), &to_dirs, true);
    let (Ok(from_dir), Ok(to_dir)) = (from_dir, to_dir) else {
        return conflict_move(
            ctx,
            row.id(),
            version,
            from,
            to,
            "source or target directory unavailable",
        )
        .await;
    };
    sweep(ctx, &to_dir);
    match fsops::rename_noreplace_between(&from_dir, from_name, &to_dir, to_name) {
        Ok(()) => {
            settle(ctx, row.id(), version, FileStatus::Active, Some(to)).await?;
            cleanup_empty_dirs(ctx, &from_dirs).await?;
            ctx.stat(|s| s.moved += 1);
        }
        Err(e) if fsops::is_already_exists(&e) => {
            return conflict_move(ctx, row.id(), version, from, to, "target occupied").await;
        }
        Err(e) if fsops::is_unsupported(&e) => {
            ctx.stat(|s| s.unsupported_renames += 1);
            tracing::error!(from, to, error = %e, "filesystem lacks RENAME_NOREPLACE; move refused, old path kept");
            return conflict_move(
                ctx,
                row.id(),
                version,
                from,
                to,
                "RENAME_NOREPLACE unsupported",
            )
            .await;
        }
        Err(e) => {
            // Unclear state (rename is atomic: it happened or it did not) — look at the disk.
            let old_here = matches!(
                fsops::entry_kind(&from_dir, from_name),
                Ok(Some(fsops::EntryKind::Regular))
            );
            // The source is gone and the target holds a regular file: only a
            // strong fingerprint proves the rename completed — a foreign file
            // that merely sits there is never adopted as ours.
            if !old_here && holds_own_bytes(ctx, row, to)? {
                settle(ctx, row.id(), version, FileStatus::Active, Some(to)).await?;
                cleanup_empty_dirs(ctx, &from_dirs).await?;
                ctx.stat(|s| s.moved += 1);
            } else {
                return conflict_move(
                    ctx,
                    row.id(),
                    version,
                    from,
                    to,
                    &format!("rename failed: {e}"),
                )
                .await;
            }
        }
    }
    media_files::get(pool, row.id())
        .await?
        .ok_or_else(|| SyncError::Inconsistent("row vanished".into()))
}

async fn conflict_move(
    ctx: &RunCtx<'_>,
    id: MediaFileId,
    version: u64,
    from: &str,
    to: &str,
    why: &str,
) -> Result<DomainFile> {
    let t = media_files::Transition {
        status: FileStatus::ConflictMove,
        local_rel_path: Some(from.to_owned()),
        pending_target_path: Some(to.to_owned()),
    };
    media_files::transition(ctx.db(), id, version, &t).await?;
    ctx.stat(|s| s.conflicts_move += 1);
    tracing::warn!(from, to, reason = why, "move blocked; old path kept");
    media_files::get(ctx.db(), id)
        .await?
        .ok_or_else(|| SyncError::Inconsistent("row vanished".into()))
}

/// Remove directories that became empty after a move/deletion, deepest first,
/// stopping at the first non-empty one (never recursive).
pub(crate) async fn cleanup_empty_dirs(ctx: &RunCtx<'_>, dirs: &[&str]) -> Result<()> {
    let removed = prune_empty_dirs(ctx.root.file(), dirs).await?;
    if removed > 0 {
        ctx.stat(|s| s.empty_dirs_removed += u64::from(removed));
    }
    Ok(())
}

/// Root-relative empty-directory pruning; returns directories removed.
pub(crate) async fn prune_empty_dirs(root: &std::fs::File, dirs: &[&str]) -> Result<u32> {
    let mut removed = 0;
    for i in (1..=dirs.len()).rev() {
        let parent = match fsops::open_dir_below(root, &dirs[..i - 1], false) {
            Ok(p) => p,
            Err(_) => break,
        };
        match fsops::remove_dir_if_empty(&parent, dirs[i - 1]) {
            Ok(true) => removed += 1,
            Ok(false) => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(removed)
}

/// A frozen file reappeared remotely (§4.3): cancel the pending delete and
/// restore `ACTIVE` in one transaction; the content checks that follow
/// re-verify the local copy.
async fn unfreeze(ctx: &RunCtx<'_>, row: &DomainFile) -> Result<DomainFile> {
    let local = row.local_rel_path().unwrap_or_default().to_owned();
    match pending_deletes::cancel_reappeared_together(
        ctx.db(),
        row.id(),
        row.row_version(),
        FileStatus::Active,
        Some(&local),
        OffsetDateTime::now_utc(),
    )
    .await?
    {
        Some(_) => ctx.stat(|s| s.unfrozen += 1),
        None => {
            tracing::warn!(file = %row.id(), "row changed while unfreezing; re-deciding from its current state")
        }
    }
    media_files::get(ctx.db(), row.id())
        .await?
        .ok_or_else(|| SyncError::Inconsistent("row vanished".into()))
}

/// Download one metadata object through its UA-bound CDN link.
async fn download_meta(
    ctx: &RunCtx<'_>,
    item: &SyncRunItemRow,
    category: FileCategory,
) -> Result<Option<Vec<u8>>> {
    let _activity = ctx.progress.activity(
        ActivityKind::Download,
        Some(&item.remote_rel_path),
        Some(&item.file_id),
    );
    let Some(key) = item_play_key(item)? else {
        ctx.record_download_failure();
        return Ok(None);
    };
    let ua = ctx.policy.config.download_user_agent.clone();
    let max = ctx.policy.config.classifier.max_bytes(category);
    if item_size(item) > max {
        ctx.record_download_failure();
        return Ok(None);
    }
    let mut refreshed = false;
    let link = loop {
        // P1 slot for a metadata link. An open SyncBreaker defers the
        // remaining downloads to the next run (no new cooldown: the breaker
        // already has one).
        if let Err(e) = ctx.acquire_downurl().await {
            ctx.pause_materialization();
            tracing::warn!(file_id = %item.file_id, error = %e, "metadata download deferred: sync breaker open");
            ctx.record_download_failure();
            return Ok(None);
        }
        let creds = ctx.creds();
        match ctx.driver.download_url(&creds, &key, &ua).await {
            Ok(l) => {
                ctx.sync_succeeded();
                break l;
            }
            // One refresh and one replay per download; no per-run budget.
            Err(DriverError::Upstream {
                kind: ErrorKind::AuthExpired,
                ..
            }) if !refreshed => {
                refreshed = true;
                if ctx.refresh_creds(&creds).await {
                    continue;
                }
                // Every remaining download would fail the same way.
                ctx.abort_materialization("credential refresh after AuthExpired failed");
                tracing::warn!(file_id = %item.file_id, "download link refused and the credential could not be refreshed; remaining downloads deferred");
                ctx.record_download_failure();
                return Ok(None);
            }
            Err(DriverError::Upstream {
                kind: ErrorKind::ReauthRequired,
                ..
            }) => {
                ctx.mark_reauth_required().await;
                ctx.abort_materialization("account requires re-authorization");
                tracing::warn!(file_id = %item.file_id, "download link failed: refresh token dead; remaining downloads deferred");
                ctx.record_download_failure();
                return Ok(None);
            }
            Err(DriverError::Upstream {
                kind: ErrorKind::RateLimited,
                ..
            }) => {
                ctx.pause_materialization();
                ctx.cool_down().await;
                tracing::warn!(
                    "download channel rate limited; remaining downloads deferred to the next run"
                );
                ctx.record_download_failure();
                return Ok(None);
            }
            Err(e) => {
                tracing::warn!(file_id = %item.file_id, error = %e, "download link failed");
                ctx.record_download_failure();
                return Ok(None);
            }
        }
    };
    match ctx.engine.fetcher.fetch(&link.url, &ua, max).await {
        Ok(bytes) if bytes.len() as u64 == item_size(item) => Ok(Some(bytes)),
        Ok(_) => {
            ctx.record_download_failure();
            Ok(None)
        }
        Err(e) => {
            tracing::warn!(file_id = %item.file_id, error = %e, "metadata download failed");
            ctx.record_download_failure();
            Ok(None)
        }
    }
}

#[cfg(test)]
mod index_tests;
