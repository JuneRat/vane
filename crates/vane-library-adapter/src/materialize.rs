//! Database, shared cloud/CDN and dirfd effects for library materialization.
//! The library service owns coverage, adoption, planning and content-before-facts.
use crate::progress::{ActivityKind, IssueCode, Stage};
use crate::{
    AdapterError,
    error::Result,
    fsops::{self, ReadOutcome},
    pipeline::RunCtx,
};
use time::OffsetDateTime;
use vane_core::ids::{FileId, MediaFileId, SyncRunId, TaskId};
use vane_db::{
    repos::{
        media_files::{self, RemoteMeta},
        pending_deletes, sync_runs,
    },
    rows::SyncRunItemRow,
};
use vane_drivers::{DriverError, ErrorKind};
use vane_library::enums::SyncRunMode;
pub(crate) use vane_library::materialize::MaterializationOutcome as MaterializeOutcome;
use vane_library::{
    entity::MediaFile as DomainFile,
    enums::{FileCategory, FileStatus},
    materialize::{
        ContentOutcome, FileTransition, Fingerprint, LocalContent, ManagedFiles,
        MaterializationError, MaterializationObserver, MaterializationPolicy, MaterializationRun,
        MaterializationRunParams, MaterializationService, MaterializationState,
        MaterializationStore, Metadata, Port, StagedFile, fingerprint_for_row,
    },
    names,
    run_stats::RunStats,
};

fn materialization_policy(policy: &crate::SyncPolicy) -> MaterializationPolicy {
    MaterializationPolicy {
        internal_base: policy.internal_base.clone(),
        internal_base_aliases: policy.internal_base_aliases.clone(),
    }
}
fn row_fingerprint(ctx: &RunCtx<'_>, row: &DomainFile) -> Result<Fingerprint> {
    fingerprint_for_row(&materialization_policy(&ctx.policy), row).map_err(map_error)
}
fn map_error(error: MaterializationError<AdapterError>) -> AdapterError {
    match error {
        MaterializationError::Port(e) => e,
        MaterializationError::LibraryInvariant(e) => e.into(),
        MaterializationError::Core(e) => e.into(),
        MaterializationError::Path(e) => e.into(),
        MaterializationError::Id(e) => e.into(),
        MaterializationError::LocalOwnershipConflict(path) => {
            AdapterError::LocalOwnershipConflict(path)
        }
        MaterializationError::Inconsistent(reason) => AdapterError::Inconsistent(reason),
    }
}
fn staged(row: SyncRunItemRow) -> Result<StagedFile> {
    let size = u64::try_from(row.size_bytes)
        .map_err(|_| vane_library::entity::LibraryInvariantError("negative staged size".into()))?;
    let category = row.file_category.parse().map_err(|_| {
        vane_library::entity::LibraryInvariantError("invalid staged file category".into())
    })?;
    Ok(StagedFile::new(
        &row.file_id,
        row.play_key.as_deref(),
        category,
        &row.remote_rel_path,
        size,
        row.sha1.as_deref(),
        row.remote_mtime,
    )?)
}
fn remote_meta(item: &StagedFile) -> RemoteMeta {
    RemoteMeta {
        play_key: item.play_key().map(|k| k.as_str().to_owned()),
        remote_rel_path: item.remote_rel_path().into(),
        size_bytes: item.size_bytes(),
        sha1: item.sha1().map(|s| s.as_str().to_owned()),
        remote_mtime: item.remote_mtime(),
    }
}
pub(crate) async fn run(ctx: &RunCtx<'_>) -> Result<MaterializeOutcome> {
    let coverage = if let Some(q) = &ctx.directory_request {
        Some((q.scope(), q.target().relative_path.clone()))
    } else if ctx.mode == SyncRunMode::Full {
        ctx.path_target
            .clone()
            .map(|rel| (vane_library::Scope::Subtree, rel))
    } else {
        None
    };
    let run = MaterializationRun::new(MaterializationRunParams {
        task: ctx.task.clone(),
        run_id: ctx.run_id,
        run_seq: ctx.run_seq,
        driver_kind: ctx.driver_kind,
        partial: ctx.partial,
        coverage,
        policy: materialization_policy(&ctx.policy),
        repair: ctx.repair.clone(),
        prewarm_new_videos: matches!(
            ctx.mode,
            SyncRunMode::Event | SyncRunMode::Incremental | SyncRunMode::PathTrigger
        ),
    })?;
    MaterializationService::new(&run, &Adapter(ctx))
        .run()
        .await
        .map_err(map_error)
}
struct Adapter<'a, 'ctx>(&'a RunCtx<'ctx>);
impl Port for Adapter<'_, '_> {
    type Error = AdapterError;
    fn fatal(&self, e: &AdapterError) -> bool {
        matches!(
            e,
            AdapterError::Db(_)
                | AdapterError::Core(_)
                | AdapterError::AccountInvariant(_)
                | AdapterError::LibraryInvariant(_)
        )
    }
}
#[async_trait::async_trait]
impl MaterializationStore for Adapter<'_, '_> {
    async fn staged_items(&self, run: SyncRunId) -> Result<Vec<StagedFile>> {
        let rows = sync_runs::materialization_items(self.0.db(), run, self.0.task.id()).await?;
        let started = std::time::Instant::now();
        let items = rows.len();
        let mut result = Vec::with_capacity(items);
        for (processed, row) in rows.into_iter().enumerate() {
            if processed != 0 && processed.is_multiple_of(512) {
                tokio::task::yield_now().await;
            }
            result.push(staged(row)?);
        }
        tracing::debug!(
            phase = "staged_decode",
            elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
            items,
            "materialization preparation"
        );
        Ok(result)
    }
    async fn list_pending_intents(&self, task: TaskId) -> Result<Vec<DomainFile>> {
        Ok(media_files::list_pending_intents(self.0.db(), task).await?)
    }
    async fn list_staged_live(&self, task: TaskId, run: SyncRunId) -> Result<Vec<DomainFile>> {
        Ok(media_files::list_staged_live(self.0.db(), task, run).await?)
    }
    async fn list_live(&self, task: TaskId) -> Result<Vec<DomainFile>> {
        Ok(media_files::list_live(self.0.db(), task).await?)
    }
    async fn live_local_paths(&self, task: TaskId) -> Result<Vec<String>> {
        Ok(media_files::live_local_paths(self.0.db(), task).await?)
    }
    async fn get(&self, id: MediaFileId) -> Result<Option<DomainFile>> {
        Ok(media_files::get(self.0.db(), id).await?)
    }
    async fn get_by_file_id(&self, task: TaskId, id: &FileId) -> Result<Option<DomainFile>> {
        Ok(media_files::get_by_file_id(self.0.db(), task, id.as_str()).await?)
    }
    async fn insert(&self, file: &DomainFile) -> Result<DomainFile> {
        Ok(DomainFile::try_from(
            media_files::insert(self.0.db(), file).await?,
        )?)
    }
    async fn transition(
        &self,
        id: MediaFileId,
        version: u64,
        next: &FileTransition,
    ) -> Result<Option<u64>> {
        Ok(media_files::transition(self.0.db(), id, version, next).await?)
    }
    async fn cancel_reappeared(&self, row: &DomainFile) -> Result<Option<u64>> {
        Ok(pending_deletes::cancel_reappeared_together(
            self.0.db(),
            row.id(),
            row.row_version(),
            FileStatus::Active,
            row.local_rel_path(),
            OffsetDateTime::now_utc(),
        )
        .await?)
    }
    async fn update_remote_meta(
        &self,
        id: MediaFileId,
        version: u64,
        item: &StagedFile,
    ) -> Result<Option<u64>> {
        Ok(media_files::update_remote_meta(self.0.db(), id, version, &remote_meta(item)).await?)
    }
    async fn adopt_remote_identity(
        &self,
        id: MediaFileId,
        version: u64,
        file_id: &FileId,
        item: &StagedFile,
    ) -> Result<Option<u64>> {
        Ok(media_files::adopt_remote_identity(
            self.0.db(),
            id,
            version,
            file_id.as_str(),
            &remote_meta(item),
        )
        .await?)
    }
    async fn touch_seen(
        &self,
        task: TaskId,
        seq: u64,
        ids: &[FileId],
        at: OffsetDateTime,
    ) -> Result<()> {
        let ids: Vec<_> = ids.iter().map(|id| id.as_str().to_owned()).collect();
        media_files::touch_seen(self.0.db(), task, seq, &ids, at).await?;
        Ok(())
    }
    async fn enqueue_new(&self, task: TaskId, file: MediaFileId) -> Result<()> {
        Ok(vane_db::repos::prewarm::enqueue_new(self.0.db(), task, file.as_uuid()).await?)
    }
}
#[async_trait::async_trait]
impl ManagedFiles for Adapter<'_, '_> {
    async fn exists_entry(&self, rel: &str) -> Result<bool> {
        exists_entry(self.0, rel).await
    }
    async fn read_target(&self, rel: &str, max: u64) -> Result<LocalContent> {
        Ok(match read_target(self.0, rel, max).await? {
            ReadOutcome::Absent => LocalContent::Absent,
            ReadOutcome::Content(bytes) => LocalContent::Content(bytes),
            _ => LocalContent::Unverified,
        })
    }
    async fn create_at(
        &self,
        row: &DomainFile,
        desired: &str,
        bytes: &[u8],
        fp: &Fingerprint,
    ) -> Result<ContentOutcome> {
        create_at(self.0, row, desired, bytes, fp).await
    }
    async fn ensure_owned_content(
        &self,
        row: &DomainFile,
        bytes: &[u8],
        fp: &Fingerprint,
    ) -> Result<ContentOutcome> {
        ensure_owned_content(self.0, row, bytes, fp).await
    }
    async fn move_row(&self, row: &DomainFile, from: &str, to: &str) -> Result<DomainFile> {
        move_row(self.0, row, from, to).await
    }
}
#[async_trait::async_trait]
impl Metadata for Adapter<'_, '_> {
    async fn download_meta(&self, item: &StagedFile) -> Result<Option<Vec<u8>>> {
        download_meta(self.0, item).await
    }
}
#[async_trait::async_trait]
impl MaterializationObserver for Adapter<'_, '_> {
    async fn check_cancelled(&self) -> Result<()> {
        self.0.check_cancelled().await
    }
    async fn preparation_checkpoint(&self) -> Result<()> {
        tokio::task::yield_now().await;
        self.0.check_cancelled().await
    }
    fn stage(&self, stage: Stage) {
        self.0.progress.stage(stage);
    }
    fn total(&self, total: usize) {
        self.0.progress.total(total);
    }
    fn processed(&self) {
        self.0.progress.processed();
    }
    fn issue(&self, code: IssueCode, path: Option<&str>, file_id: Option<&str>) {
        self.0.progress.issue(code, path, file_id);
    }
    fn activity(&self, item: &StagedFile) -> Box<dyn Send + '_> {
        Box::new(self.0.progress.activity(
            ActivityKind::File,
            Some(item.remote_rel_path()),
            Some(item.file_id().as_str()),
        ))
    }
    fn stat(&self, f: impl FnOnce(&mut RunStats)) {
        self.0.stat(f);
    }
    fn stats_snapshot(&self) -> RunStats {
        self.0.stats_snapshot()
    }
    fn materialize_state(&self) -> MaterializationState {
        self.0.materialize_state_snapshot()
    }
    fn record_fs_error(&self) {
        self.0.record_fs_error();
    }
    fn mark_incomplete(&self) {
        self.0.mark_materialize_incomplete();
    }
}

/// Whether any object occupies `rel`; this is not proof of ownership.
async fn exists_entry(ctx: &RunCtx<'_>, rel: &str) -> Result<bool> {
    let (dirs, name) = names::split_remote(rel)?;
    let dirs: Vec<String> = dirs.into_iter().map(str::to_owned).collect();
    let name = name.to_owned();
    let root = ctx.root()?.file().try_clone()?;
    Ok(ctx
        .engine
        .blocking_fs
        .run(move || {
            let refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            let dir = match fsops::open_dir_below(&root, &refs, false) {
                Ok(dir) => dir,
                Err(error) if fsops::is_not_found(&error) => return Ok(false),
                Err(error) => return Err(error),
            };
            Ok(fsops::entry_kind(&dir, &name)?.is_some())
        })
        .await?)
}

/// Both automatic and approved deletion use the same current-content proof.
/// Missing objects are idempotent success; unknown objects remain untouched.
/// The task lock excludes Vane writers, not external writers between syscalls.
pub(crate) async fn unlink_owned(
    worker: &crate::BlockingFs,
    root: &crate::RootDir,
    policy: &crate::SyncPolicy,
    row: &DomainFile,
) -> Result<u32> {
    let Some(rel) = row.local_rel_path() else {
        return Ok(0);
    };
    let (dirs, name) = names::split_remote(rel)?;
    let dirs: Vec<String> = dirs.into_iter().map(str::to_owned).collect();
    let name = name.to_owned();
    let root = root.file().try_clone()?;
    let expected = fingerprint_for_row::<AdapterError>(&materialization_policy(policy), row)
        .map_err(map_error)?;
    let aliases = policy.internal_base_aliases.clone();
    let removed = worker
        .run(move || {
            let refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            match fsops::open_dir_below(&root, &refs, false) {
                Ok(dir) => match fsops::read_regular(&dir, &name, expected.max_bytes())? {
                    ReadOutcome::Absent => {}
                    ReadOutcome::Content(bytes) if expected.matches(&aliases, &bytes) => {
                        fsops::unlink_file(&dir, &name)?;
                    }
                    _ => return Ok(None),
                },
                Err(error) if fsops::is_not_found(&error) => {}
                Err(error) => return Err(error),
            }
            prune_empty_dirs_sync(&root, &refs).map(Some)
        })
        .await?;
    removed.ok_or_else(|| AdapterError::LocalOwnershipConflict(rel.to_owned()))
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
    let Ok(fp) = fingerprint_for_row::<AdapterError>(&materialization_policy(policy), row) else {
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

async fn read_target(ctx: &RunCtx<'_>, rel: &str, max: u64) -> Result<ReadOutcome> {
    let (dirs, name) = names::split_remote(rel)?;
    let dirs: Vec<String> = dirs.into_iter().map(str::to_owned).collect();
    let name = name.to_owned();
    let root = ctx.root()?.file().try_clone()?;
    Ok(ctx
        .engine
        .blocking_fs
        .run(move || {
            let refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            let dir = match fsops::open_dir_below(&root, &refs, false) {
                Ok(d) => d,
                // The parent never got created before the crash: nothing was written.
                Err(e) if fsops::is_not_found(&e) => {
                    return Ok(ReadOutcome::Absent);
                }
                Err(e) => return Err(e),
            };
            fsops::read_regular(&dir, &name, max)
        })
        .await?)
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
) -> Result<ContentOutcome> {
    let pool = ctx.db();
    let mut version = row.row_version();
    if row.local_rel_path() != Some(desired) || row.status() != FileStatus::Writing {
        let t = media_files::Transition {
            status: FileStatus::Writing,
            local_rel_path: Some(desired.to_owned()),
            pending_target_path: None,
        };
        let Some(v) = media_files::transition(pool, row.id(), version, &t).await? else {
            return Ok(ContentOutcome::Deferred); // stale: re-decided next run
        };
        version = v;
    }
    let (dirs, name) = names::split_remote(desired)?;
    let dirs: Vec<String> = dirs.into_iter().map(str::to_owned).collect();
    let name = name.to_owned();
    let root = ctx.root()?.file().try_clone()?;
    let bytes = bytes.to_vec();
    let fp = fp.clone();
    let aliases = ctx.policy.internal_base_aliases.clone();
    let fsync = ctx.task.fsync_files();
    let result = ctx
        .engine
        .blocking_fs
        .run(move || {
            let refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            let dir = match fsops::open_dir_below(&root, &refs, true) {
                Ok(dir) => dir,
                Err(error) => {
                    return Ok((CreateFsOutcome::ParentUnavailable(error.to_string()), 0));
                }
            };
            let swept = fsops::sweep_temp_files(&dir).unwrap_or(0);
            let (tmp, tmp_name) = fsops::create_temp(&dir)?;
            if let Err(error) = fsops::write_all(&tmp, &bytes, fsync) {
                let _ = fsops::unlink_file(&dir, &tmp_name);
                return Err(error);
            }
            drop(tmp);
            let outcome = match fsops::rename_noreplace(&dir, &tmp_name, &name) {
                Ok(()) => CreateFsOutcome::Created,
                Err(error) if fsops::is_already_exists(&error) => {
                    let _ = fsops::unlink_file(&dir, &tmp_name);
                    match fsops::read_regular(&dir, &name, fp.max_bytes())? {
                        ReadOutcome::Content(existing) if fp.matches(&aliases, &existing) => {
                            CreateFsOutcome::Adopted
                        }
                        _ => CreateFsOutcome::Conflict,
                    }
                }
                Err(error) if fsops::is_unsupported(&error) => {
                    let _ = fsops::unlink_file(&dir, &tmp_name);
                    CreateFsOutcome::Unsupported(error.to_string())
                }
                Err(error) => {
                    let _ = fsops::unlink_file(&dir, &tmp_name);
                    return Err(error);
                }
            };
            Ok((outcome, swept))
        })
        .await;
    let (outcome, swept) = result?;
    if swept > 0 {
        ctx.stat(|s| s.temp_files_swept += swept);
    }
    let receipt = if matches!(&outcome, CreateFsOutcome::ParentUnavailable(_)) {
        ContentOutcome::Deferred
    } else {
        ContentOutcome::Blocked
    };
    match outcome {
        CreateFsOutcome::Created => {
            if !settle(ctx, row.id(), version, FileStatus::Active, Some(desired)).await? {
                return Ok(ContentOutcome::Deferred);
            }
            ctx.stat(|s| s.created += 1);
            return Ok(ContentOutcome::Aligned);
        }
        CreateFsOutcome::Adopted => {
            if !settle(ctx, row.id(), version, FileStatus::Active, Some(desired)).await? {
                return Ok(ContentOutcome::Deferred);
            }
            ctx.stat(|s| s.adopted += 1);
            return Ok(ContentOutcome::Aligned);
        }
        CreateFsOutcome::Conflict => {
            if !settle(ctx, row.id(), version, FileStatus::ConflictCreate, None).await? {
                return Ok(ContentOutcome::Deferred);
            }
            ctx.stat(|s| s.conflicts_create += 1);
            tracing::warn!(
                path = desired,
                "target occupied by a foreign file; left untouched (CONFLICT_CREATE)"
            );
        }
        CreateFsOutcome::Unsupported(error) => {
            if !settle(ctx, row.id(), version, FileStatus::ConflictCreate, None).await? {
                return Ok(ContentOutcome::Deferred);
            }
            ctx.stat(|s| {
                s.unsupported_renames += 1;
                s.conflicts_create += 1;
            });
            tracing::error!(
                path = desired,
                error,
                "filesystem lacks RENAME_NOREPLACE; refusing to fall back to a replacing rename"
            );
        }
        CreateFsOutcome::ParentUnavailable(error) => {
            tracing::error!(path = desired, error, "cannot open/create parent directory");
        }
    }
    Ok(receipt)
}

enum CreateFsOutcome {
    Created,
    Adopted,
    Conflict,
    Unsupported(String),
    ParentUnavailable(String),
}

async fn settle(
    ctx: &RunCtx<'_>,
    id: MediaFileId,
    version: u64,
    status: FileStatus,
    local: Option<&str>,
) -> Result<bool> {
    let t = media_files::Transition {
        status,
        local_rel_path: local.map(str::to_owned),
        pending_target_path: None,
    };
    Ok(media_files::transition(ctx.db(), id, version, &t)
        .await?
        .is_some())
}

/// Content of a path Vane owns: compare, replace atomically only when the bytes
/// differ (keeps `mtime` when unchanged); re-create when it vanished locally.
async fn ensure_owned_content(
    ctx: &RunCtx<'_>,
    row: &DomainFile,
    bytes: &[u8],
    fp: &Fingerprint,
) -> Result<ContentOutcome> {
    let Some(rel) = row.local_rel_path() else {
        return Ok(ContentOutcome::Deferred);
    };
    let (dirs, name) = names::split_remote(rel)?;
    let dirs: Vec<String> = dirs.into_iter().map(str::to_owned).collect();
    let name = name.to_owned();
    let root = ctx.root()?.file().try_clone()?;
    let bytes_for_fs = bytes.to_vec();
    let fp_for_fs = fp.clone();
    let aliases = ctx.policy.internal_base_aliases.clone();
    let expected = row_fingerprint(ctx, row)?;
    let fsync = ctx.task.fsync_files();
    let outcome = ctx
        .engine
        .blocking_fs
        .run(move || {
            let refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            let dir = match fsops::open_dir_below(&root, &refs, false) {
                Ok(dir) => dir,
                Err(error) if fsops::is_not_found(&error) => {
                    return Ok(EnsureFsOutcome::Absent);
                }
                Err(error) => return Err(error)};
            let current = fsops::read_regular(&dir, &name, fp_for_fs.max_bytes())?;
            match current {
                ReadOutcome::Content(current) if current == bytes_for_fs => {
                    return Ok(EnsureFsOutcome::Unchanged);
                }
                ReadOutcome::Absent => return Ok(EnsureFsOutcome::Absent),
                ReadOutcome::NotRegular(_) => return Ok(EnsureFsOutcome::NotRegular),
                current => {
                    if !matches!(current, ReadOutcome::Content(ref content) if expected.matches(&aliases, content)) {
                        return Ok(EnsureFsOutcome::Occupied);
                    }
                }
            }
            let (tmp, tmp_name) = fsops::create_temp(&dir)?;
            if let Err(error) = fsops::write_all(&tmp, &bytes_for_fs, fsync) {
                let _ = fsops::unlink_file(&dir, &tmp_name);
                return Err(error);
            }
            drop(tmp);
            if let Err(error) = fsops::rename_replace(&dir, &tmp_name, &name) {
                let _ = fsops::unlink_file(&dir, &tmp_name);
                return Err(error);
            }
            Ok(EnsureFsOutcome::Rewritten)
        })
        .await?;
    match outcome {
        EnsureFsOutcome::Unchanged => Ok(ContentOutcome::Aligned),
        EnsureFsOutcome::Absent => create_at(ctx, row, rel, bytes, fp).await,
        EnsureFsOutcome::NotRegular | EnsureFsOutcome::Occupied => {
            if ctx.repair.is_some() {
                crate::repair::skip(ctx, row, IssueCode::RepairLocalOccupied);
            }
            Err(AdapterError::LocalOwnershipConflict(rel.to_owned()))
        }
        EnsureFsOutcome::Rewritten => {
            ctx.stat(|s| s.rewritten += 1);
            Ok(ContentOutcome::Aligned)
        }
    }
}

enum EnsureFsOutcome {
    Unchanged,
    Absent,
    NotRegular,
    Occupied,
    Rewritten,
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
        return Err(AdapterError::FileChanged(row.id()));
    };
    let (from_dirs, from_name) = names::split_remote(from)?;
    let (to_dirs, to_name) = names::split_remote(to)?;
    let from_dirs: Vec<String> = from_dirs.into_iter().map(str::to_owned).collect();
    let cleanup_dirs = from_dirs.clone();
    let to_dirs: Vec<String> = to_dirs.into_iter().map(str::to_owned).collect();
    let from_name = from_name.to_owned();
    let to_name = to_name.to_owned();
    let root = ctx.root()?.file().try_clone()?;
    let expected = row_fingerprint(ctx, row)?;
    let aliases = ctx.policy.internal_base_aliases.clone();
    let outcome = ctx
        .engine
        .blocking_fs
        .run(move || {
            let from_refs: Vec<&str> = from_dirs.iter().map(String::as_str).collect();
            let to_refs: Vec<&str> = to_dirs.iter().map(String::as_str).collect();
            let from_dir = match fsops::open_dir_below(&root, &from_refs, false) {
                Ok(dir) => dir,
                Err(_) => return Ok(MoveFsOutcome::Unavailable),
            };
            match fsops::read_regular(&from_dir, &from_name, expected.max_bytes())? {
                ReadOutcome::Absent => {}
                ReadOutcome::Content(bytes) if expected.matches(&aliases, &bytes) => {}
                _ => return Ok(MoveFsOutcome::SourceConflict),
            }
            let to_dir = match fsops::open_dir_below(&root, &to_refs, true) {
                Ok(dir) => dir,
                Err(_) => return Ok(MoveFsOutcome::Unavailable),
            };
            let swept = fsops::sweep_temp_files(&to_dir).unwrap_or(0);
            match fsops::rename_noreplace_between(&from_dir, &from_name, &to_dir, &to_name) {
                Ok(()) => Ok(MoveFsOutcome::Moved { swept }),
                Err(error) if fsops::is_already_exists(&error) => {
                    Ok(MoveFsOutcome::Occupied { swept })
                }
                Err(error) if fsops::is_unsupported(&error) => Ok(MoveFsOutcome::Unsupported {
                    swept,
                    error: error.to_string(),
                }),
                Err(error) => {
                    let old_here = matches!(
                        fsops::entry_kind(&from_dir, &from_name),
                        Ok(Some(fsops::EntryKind::Regular))
                    );
                    let target_owned = if old_here {
                        false
                    } else {
                        matches!(
                            fsops::read_regular(&to_dir, &to_name, expected.max_bytes())?,
                            ReadOutcome::Content(ref bytes)
                                if expected.matches(&aliases, bytes)
                        )
                    };
                    Ok(MoveFsOutcome::Unclear {
                        swept,
                        error: error.to_string(),
                        old_here,
                        target_owned,
                    })
                }
            }
        })
        .await?;
    let swept = match &outcome {
        MoveFsOutcome::Moved { swept }
        | MoveFsOutcome::Occupied { swept }
        | MoveFsOutcome::Unsupported { swept, .. }
        | MoveFsOutcome::Unclear { swept, .. } => *swept,
        MoveFsOutcome::Unavailable | MoveFsOutcome::SourceConflict => 0,
    };
    if swept > 0 {
        ctx.stat(|s| s.temp_files_swept += swept);
    }
    match outcome {
        MoveFsOutcome::SourceConflict => {
            conflict_move(ctx, row.id(), version, from, to, "source ownership changed").await?;
            return Err(AdapterError::LocalOwnershipConflict(from.to_owned()));
        }
        MoveFsOutcome::Moved { .. } => {
            if !settle(ctx, row.id(), version, FileStatus::Active, Some(to)).await? {
                return Err(AdapterError::FileChanged(row.id()));
            }
            let refs: Vec<&str> = cleanup_dirs.iter().map(String::as_str).collect();
            cleanup_empty_dirs(ctx, &refs).await?;
            ctx.stat(|s| s.moved += 1);
        }
        MoveFsOutcome::Occupied { .. } => {
            return conflict_move(ctx, row.id(), version, from, to, "target occupied").await;
        }
        MoveFsOutcome::Unsupported { error, .. } => {
            ctx.stat(|s| s.unsupported_renames += 1);
            tracing::error!(
                from,
                to,
                error,
                "filesystem lacks RENAME_NOREPLACE; move refused, old path kept"
            );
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
        MoveFsOutcome::Unclear {
            error,
            old_here,
            target_owned,
            ..
        } => {
            if !old_here && target_owned {
                if !settle(ctx, row.id(), version, FileStatus::Active, Some(to)).await? {
                    return Err(AdapterError::FileChanged(row.id()));
                }
                let refs: Vec<&str> = cleanup_dirs.iter().map(String::as_str).collect();
                cleanup_empty_dirs(ctx, &refs).await?;
                ctx.stat(|s| s.moved += 1);
            } else {
                return conflict_move(
                    ctx,
                    row.id(),
                    version,
                    from,
                    to,
                    &format!("rename failed: {error}"),
                )
                .await;
            }
        }
        MoveFsOutcome::Unavailable => {
            return conflict_move(
                ctx,
                row.id(),
                version,
                from,
                to,
                "source or target directory unavailable",
            )
            .await;
        }
    }
    media_files::get(pool, row.id())
        .await?
        .ok_or_else(|| AdapterError::Inconsistent("row vanished".into()))
}

enum MoveFsOutcome {
    SourceConflict,
    Moved {
        swept: u64,
    },
    Occupied {
        swept: u64,
    },
    Unsupported {
        swept: u64,
        error: String,
    },
    Unclear {
        swept: u64,
        error: String,
        old_here: bool,
        target_owned: bool,
    },
    Unavailable,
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
    if media_files::transition(ctx.db(), id, version, &t)
        .await?
        .is_none()
    {
        return Err(AdapterError::FileChanged(id));
    }
    ctx.stat(|s| s.conflicts_move += 1);
    tracing::warn!(from, to, reason = why, "move blocked; old path kept");
    media_files::get(ctx.db(), id)
        .await?
        .ok_or_else(|| AdapterError::Inconsistent("row vanished".into()))
}

/// Remove directories that became empty after a move/deletion, deepest first,
/// stopping at the first non-empty one (never recursive).
pub(crate) async fn cleanup_empty_dirs(ctx: &RunCtx<'_>, dirs: &[&str]) -> Result<()> {
    let root = ctx.root()?.file().try_clone()?;
    let dirs: Vec<String> = dirs.iter().map(|dir| (*dir).to_owned()).collect();
    let removed = ctx
        .engine
        .blocking_fs
        .run(move || {
            let refs: Vec<&str> = dirs.iter().map(String::as_str).collect();
            prune_empty_dirs_sync(&root, &refs)
        })
        .await?;
    if removed > 0 {
        ctx.stat(|s| s.empty_dirs_removed += u64::from(removed));
    }
    Ok(())
}

/// Root-relative empty-directory pruning; returns directories removed.
pub(crate) fn prune_empty_dirs_sync(root: &std::fs::File, dirs: &[&str]) -> std::io::Result<u32> {
    let mut removed = 0;
    for i in (1..=dirs.len()).rev() {
        let parent = match fsops::open_dir_below(root, &dirs[..i - 1], false) {
            Ok(p) => p,
            Err(_) => break,
        };
        match fsops::remove_dir_if_empty(&parent, dirs[i - 1]) {
            Ok(true) => removed += 1,
            Ok(false) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(removed)
}

/// Download one metadata object through its UA-bound CDN link.
async fn download_meta(ctx: &RunCtx<'_>, item: &StagedFile) -> Result<Option<Vec<u8>>> {
    let category = item.category();
    let _activity = ctx.progress.activity(
        ActivityKind::Download,
        Some(item.remote_rel_path()),
        Some(item.file_id().as_str()),
    );
    let Some(key) = item.play_key().cloned() else {
        ctx.record_download_failure();
        return Ok(None);
    };
    let ua = ctx.policy.config.download_user_agent.clone();
    let max = ctx.policy.config.classifier.max_bytes(category);
    if item.size_bytes() > max {
        ctx.record_download_failure();
        return Ok(None);
    }
    let mut refreshed = false;
    let link = loop {
        // P1 slot for a metadata link. An open SyncBreaker defers the
        // remaining downloads to the next run (no new cooldown: the breaker
        // already has one).
        let permit = match ctx.acquire_downurl().await {
            Ok(permit) => permit,
            Err(e) => {
                ctx.pause_materialization();
                tracing::warn!(file_id = %item.file_id(), error = %e, "metadata download deferred: sync breaker open");
                ctx.record_download_failure();
                return Ok(None);
            }
        };
        let creds = match ctx.current_creds().await {
            Ok(creds) => creds,
            Err(error) => {
                ctx.abort_materialization(error.to_string());
                ctx.record_download_failure();
                return Ok(None);
            }
        };
        match ctx.driver.download_url(&creds, &key, &ua).await {
            Ok(l) => {
                permit.success();
                break l;
            }
            // One refresh and one replay per download; no per-run budget.
            Err(DriverError::Upstream {
                kind: ErrorKind::AuthExpired,
                ..
            }) if !refreshed => {
                drop(permit);
                refreshed = true;
                if ctx.refresh_creds(&creds).await {
                    continue;
                }
                // Every remaining download would fail the same way.
                ctx.abort_materialization("credential refresh after AuthExpired failed");
                tracing::warn!(file_id = %item.file_id(), "download link refused and the credential could not be refreshed; remaining downloads deferred");
                ctx.record_download_failure();
                return Ok(None);
            }
            Err(DriverError::Upstream {
                kind: ErrorKind::ReauthRequired,
                ..
            }) => {
                ctx.mark_reauth_required().await;
                ctx.abort_materialization("account requires re-authorization");
                tracing::warn!(file_id = %item.file_id(), "download link failed: refresh token dead; remaining downloads deferred");
                ctx.record_download_failure();
                return Ok(None);
            }
            Err(DriverError::Upstream {
                kind: ErrorKind::RateLimited,
                ..
            }) => {
                ctx.pause_materialization();
                ctx.engine
                    .governor
                    .on_rate_limited(ctx.account_id, crate::Domain::Sync);
                ctx.cool_down().await;
                tracing::warn!(
                    "download channel rate limited; remaining downloads deferred to the next run"
                );
                ctx.record_download_failure();
                return Ok(None);
            }
            Err(e) => {
                tracing::warn!(file_id = %item.file_id(), error = %e, "download link failed");
                ctx.record_download_failure();
                return Ok(None);
            }
        }
    };
    match ctx.engine.fetcher.fetch(&link.url, &ua, max).await {
        Ok(bytes) if bytes.len() as u64 == item.size_bytes() => Ok(Some(bytes)),
        Ok(_) => {
            ctx.record_download_failure();
            Ok(None)
        }
        Err(e) => {
            tracing::warn!(file_id = %item.file_id(), error = %e, "metadata download failed");
            ctx.record_download_failure();
            Ok(None)
        }
    }
}
