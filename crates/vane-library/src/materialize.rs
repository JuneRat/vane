//! Library materialization decisions. Adapters implement storage, protected local
//! effects and bounded metadata transfer; they cannot choose adoption or scope.
use crate::{
    Scope,
    entity::{LibraryInvariantError, MediaFile as DomainFile, SyncTask},
    enums::{FileCategory, FileStatus},
    names,
    progress::{IssueCode, Stage},
    repair::RepairRequest,
    run_stats::RunStats,
};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use time::OffsetDateTime;
use vane_core::{
    CoreError,
    enums::DriverKind,
    ids::{FileId, MediaFileId, PlayKey, Sha1Hex, SyncRunId, TaskId},
    path::{PathError, validate_relative_path},
    strm::{self, InternalBase, StrmUrl},
};

/// Validated remote fact. No SQL row or unvalidated external identifier enters
/// the service, including persisted staging restored after interruption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFile {
    file_id: FileId,
    play_key: Option<PlayKey>,
    category: FileCategory,
    remote_rel_path: String,
    size_bytes: u64,
    sha1: Option<Sha1Hex>,
    remote_mtime: Option<OffsetDateTime>,
}
impl StagedFile {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        file_id: &str,
        play_key: Option<&str>,
        category: FileCategory,
        path: &str,
        size_bytes: u64,
        sha1: Option<&str>,
        remote_mtime: Option<OffsetDateTime>,
    ) -> std::result::Result<Self, LibraryInvariantError> {
        let fail = |message: String| LibraryInvariantError(message);
        let file_id = FileId::new(file_id).map_err(|e| fail(e.to_string()))?;
        let play_key = play_key
            .map(PlayKey::new)
            .transpose()
            .map_err(|e| fail(e.to_string()))?;
        let sha1 = sha1
            .map(Sha1Hex::new)
            .transpose()
            .map_err(|e| fail(e.to_string()))?;
        names::split_remote(path).map_err(|e| fail(e.to_string()))?;
        if size_bytes > i64::MAX as u64 {
            return Err(fail("staged size exceeds the storage range".into()));
        }
        if category == FileCategory::Video && strm::ext_from_remote_name(path).is_none() {
            return Err(fail("staged video needs an extension".into()));
        }
        Ok(Self {
            file_id,
            play_key,
            category,
            remote_rel_path: path.into(),
            size_bytes,
            sha1,
            remote_mtime,
        })
    }
    pub fn file_id(&self) -> &FileId {
        &self.file_id
    }
    pub fn play_key(&self) -> Option<&PlayKey> {
        self.play_key.as_ref()
    }
    pub fn category(&self) -> FileCategory {
        self.category
    }
    pub fn remote_rel_path(&self) -> &str {
        &self.remote_rel_path
    }
    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }
    pub fn sha1(&self) -> Option<&Sha1Hex> {
        self.sha1.as_ref()
    }
    pub fn remote_mtime(&self) -> Option<OffsetDateTime> {
        self.remote_mtime
    }
}

#[derive(Debug, Clone)]
pub struct MaterializationPolicy {
    pub user_id: vane_core::ids::UserIdentity,
    pub internal_base: InternalBase,
    pub internal_base_aliases: Vec<InternalBase>,
}

/// Construction input contains only domain values; the run checks its identity
/// and coverage before requesting any staged fact or local effect.
pub struct MaterializationRunParams {
    pub task: SyncTask,
    pub run_id: SyncRunId,
    pub run_seq: u64,
    pub driver_kind: DriverKind,
    pub partial: bool,
    pub coverage: Option<(Scope, String)>,
    pub policy: MaterializationPolicy,
    pub repair: Option<RepairRequest>,
    pub prewarm_new_videos: bool,
}
#[derive(Debug, Clone)]
pub struct MaterializationRun {
    task: SyncTask,
    run_id: SyncRunId,
    run_seq: u64,
    driver_kind: DriverKind,
    partial: bool,
    coverage: Option<(Scope, String)>,
    policy: MaterializationPolicy,
    repair: Option<RepairRequest>,
    prewarm_new_videos: bool,
}
impl MaterializationRun {
    pub fn new(p: MaterializationRunParams) -> std::result::Result<Self, LibraryInvariantError> {
        if p.run_id.as_uuid().is_nil()
            || p.run_seq == 0
            || p.run_seq > i64::MAX as u64
            || (!p.partial && !matches!(p.coverage, Some((Scope::Subtree, _))))
            || (p.repair.is_some() && !p.partial)
        {
            return Err(LibraryInvariantError(
                "invalid materialization identity or coverage".into(),
            ));
        }
        if let Some((_, rel)) = &p.coverage
            && !rel.is_empty()
        {
            validate_relative_path(rel).map_err(|e| LibraryInvariantError(e.to_string()))?;
        }
        if let Some(repair) = &p.repair {
            repair
                .validate()
                .map_err(|e| LibraryInvariantError(e.to_string()))?;
        }
        Ok(Self {
            task: p.task,
            run_id: p.run_id,
            run_seq: p.run_seq,
            driver_kind: p.driver_kind,
            partial: p.partial,
            coverage: p.coverage,
            policy: p.policy,
            repair: p.repair,
            prewarm_new_videos: p.prewarm_new_videos,
        })
    }
    fn covers(&self, path: &str) -> bool {
        self.coverage
            .as_ref()
            .is_some_and(|(scope, rel)| crate::observation::contains(*scope, rel, path))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaterializationInterrupt {
    Paused,
    Aborted(String),
}
#[derive(Debug, Clone)]
pub struct MaterializationState {
    interrupt: Option<MaterializationInterrupt>,
    watermark_eligible: bool,
}
impl Default for MaterializationState {
    fn default() -> Self {
        Self {
            interrupt: None,
            watermark_eligible: true,
        }
    }
}
impl MaterializationState {
    pub fn pause(&mut self) {
        if self.interrupt.is_none() {
            self.interrupt = Some(MaterializationInterrupt::Paused);
        }
    }
    pub fn abort(&mut self, reason: impl Into<String>) {
        self.interrupt = Some(MaterializationInterrupt::Aborted(reason.into()));
    }
    pub fn mark_incomplete(&mut self) {
        self.watermark_eligible = false;
    }
    pub fn interrupt(&self) -> Option<MaterializationInterrupt> {
        self.interrupt.clone()
    }
    pub fn watermark_eligible(&self) -> bool {
        self.watermark_eligible
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaterializationOutcome {
    Completed { watermark_eligible: bool },
    Paused,
    Aborted(String),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentOutcome {
    /// Expected bytes landed and the intent settlement was persisted.
    Aligned,
    /// A foreign occupant or unavailable non-clobbering primitive blocked it.
    Blocked,
    /// Parent access or a CAS/settlement failed; facts must remain unchanged.
    Deferred,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalContent {
    Absent,
    Content(Vec<u8>),
    Unverified,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTransition {
    pub status: FileStatus,
    pub local_rel_path: Option<String>,
    pub pending_target_path: Option<String>,
}
#[derive(Debug, thiserror::Error)]
pub enum MaterializationError<E> {
    #[error("materialization port: {0}")]
    Port(E),
    #[error("library invariant: {0}")]
    LibraryInvariant(#[from] LibraryInvariantError),
    #[error("domain: {0}")]
    Core(#[from] CoreError),
    #[error("path: {0}")]
    Path(#[from] PathError),
    #[error("id: {0}")]
    Id(#[from] vane_core::ids::IdError),
    #[error("local ownership cannot be verified: {0}")]
    LocalOwnershipConflict(String),
    #[error("inconsistent materialization: {0}")]
    Inconsistent(String),
}
pub type Result<T, E> = std::result::Result<T, MaterializationError<E>>;
pub trait Port: Send + Sync {
    type Error: std::error::Error + Send + Sync + 'static;
    fn fatal(&self, error: &Self::Error) -> bool;
}
impl<E> MaterializationError<E> {
    fn is_fatal<P: Port<Error = E>>(&self, p: &P) -> bool {
        match self {
            Self::Port(e) => p.fatal(e),
            Self::LibraryInvariant(_) | Self::Core(_) => true,
            _ => false,
        }
    }
}

#[async_trait::async_trait]
pub trait MaterializationStore: Port {
    async fn staged_items(
        &self,
        run: SyncRunId,
    ) -> std::result::Result<Vec<StagedFile>, Self::Error>;
    async fn list_pending_intents(
        &self,
        task: TaskId,
    ) -> std::result::Result<Vec<DomainFile>, Self::Error>;
    /// Require fresh, independent evidence for a same-path identity change.
    async fn verify_replacement(
        &self,
        old: &DomainFile,
        new: &StagedFile,
    ) -> std::result::Result<bool, Self::Error>;
    async fn list_staged_live(
        &self,
        task: TaskId,
        run: SyncRunId,
    ) -> std::result::Result<Vec<DomainFile>, Self::Error>;
    async fn list_live(&self, task: TaskId) -> std::result::Result<Vec<DomainFile>, Self::Error>;
    async fn live_local_paths(&self, task: TaskId)
    -> std::result::Result<Vec<String>, Self::Error>;
    async fn get(&self, id: MediaFileId) -> std::result::Result<Option<DomainFile>, Self::Error>;
    async fn get_by_file_id(
        &self,
        task: TaskId,
        id: &FileId,
    ) -> std::result::Result<Option<DomainFile>, Self::Error>;
    async fn insert(&self, file: &DomainFile) -> std::result::Result<DomainFile, Self::Error>;
    async fn transition(
        &self,
        id: MediaFileId,
        version: u64,
        next: &FileTransition,
    ) -> std::result::Result<Option<u64>, Self::Error>;
    async fn cancel_reappeared(
        &self,
        file: &DomainFile,
    ) -> std::result::Result<Option<u64>, Self::Error>;
    async fn update_remote_meta(
        &self,
        id: MediaFileId,
        version: u64,
        item: &StagedFile,
    ) -> std::result::Result<Option<u64>, Self::Error>;
    async fn adopt_remote_identity(
        &self,
        id: MediaFileId,
        version: u64,
        file_id: &FileId,
        item: &StagedFile,
    ) -> std::result::Result<Option<u64>, Self::Error>;
    async fn touch_seen(
        &self,
        task: TaskId,
        seq: u64,
        ids: &[FileId],
        at: OffsetDateTime,
    ) -> std::result::Result<(), Self::Error>;
    async fn enqueue_new(
        &self,
        task: TaskId,
        file: MediaFileId,
    ) -> std::result::Result<(), Self::Error>;
}
#[async_trait::async_trait]
pub trait ManagedFiles: Port {
    async fn exists_entry(&self, rel: &str) -> std::result::Result<bool, Self::Error>;
    async fn read_target(
        &self,
        rel: &str,
        max: u64,
    ) -> std::result::Result<LocalContent, Self::Error>;
    async fn create_at(
        &self,
        row: &DomainFile,
        desired: &str,
        bytes: &[u8],
        fp: &Fingerprint,
    ) -> std::result::Result<ContentOutcome, Self::Error>;
    async fn ensure_owned_content(
        &self,
        row: &DomainFile,
        bytes: &[u8],
        fp: &Fingerprint,
    ) -> std::result::Result<ContentOutcome, Self::Error>;
    async fn move_row(
        &self,
        row: &DomainFile,
        from: &str,
        to: &str,
    ) -> std::result::Result<DomainFile, Self::Error>;
}
#[async_trait::async_trait]
pub trait Metadata: Port {
    /// Bounded by category and staged size, including quota/cancel/credential checks.
    async fn download_meta(
        &self,
        item: &StagedFile,
    ) -> std::result::Result<Option<Vec<u8>>, Self::Error>;
}
#[async_trait::async_trait]
pub trait MaterializationObserver: Port {
    async fn check_cancelled(&self) -> std::result::Result<(), Self::Error>;
    /// Let other work run and check cancellation between bounded preparation batches.
    async fn preparation_checkpoint(&self) -> std::result::Result<(), Self::Error>;
    fn stage(&self, stage: Stage);
    fn total(&self, total: usize);
    fn processed(&self);
    fn issue(&self, code: IssueCode, path: Option<&str>, file_id: Option<&str>);
    fn activity(&self, item: &StagedFile) -> Box<dyn Send + '_>;
    fn stat(&self, f: impl FnOnce(&mut RunStats));
    fn stats_snapshot(&self) -> RunStats;
    fn materialize_state(&self) -> MaterializationState;
    fn record_fs_error(&self);
    fn mark_incomplete(&self);
}
pub trait Ports: MaterializationStore + ManagedFiles + Metadata + MaterializationObserver {}
impl<T: MaterializationStore + ManagedFiles + Metadata + MaterializationObserver> Ports for T {}

pub struct MaterializationService<'a, P> {
    run: &'a MaterializationRun,
    ports: &'a P,
}
impl<P> std::ops::Deref for MaterializationService<'_, P> {
    type Target = MaterializationRun;
    fn deref(&self) -> &Self::Target {
        self.run
    }
}
impl<'a, P: Ports> MaterializationService<'a, P> {
    pub fn new(run: &'a MaterializationRun, ports: &'a P) -> Self {
        Self { run, ports }
    }
    pub async fn run(&self) -> Result<MaterializationOutcome, P::Error> {
        run(self).await
    }
    async fn check_cancelled(&self) -> Result<(), P::Error> {
        self.ports
            .check_cancelled()
            .await
            .map_err(MaterializationError::Port)
    }
    async fn preparation_checkpoint(&self, processed: usize) -> Result<(), P::Error> {
        if processed != 0 && processed.is_multiple_of(512) {
            self.ports
                .preparation_checkpoint()
                .await
                .map_err(MaterializationError::Port)?;
        }
        Ok(())
    }
    fn validate_row(&self, row: &DomainFile) -> Result<(), P::Error> {
        if row.task_id() != self.task.id()
            || row.account_id() != self.task.account_id()
            || row.driver_kind() != self.driver_kind
        {
            return Err(
                LibraryInvariantError("managed row belongs to a different binding".into()).into(),
            );
        }
        Ok(())
    }
    fn skip_repair(&self, row: &DomainFile, code: IssueCode) {
        self.ports.stat(|s| s.repair_skipped += 1);
        self.ports.issue(
            code,
            Some(row.remote_rel_path()),
            Some(row.file_id().as_str()),
        );
    }
    async fn settle(
        &self,
        id: MediaFileId,
        version: u64,
        status: FileStatus,
        local: Option<&str>,
    ) -> Result<bool, P::Error> {
        let next = FileTransition {
            status,
            local_rel_path: local.map(str::to_owned),
            pending_target_path: None,
        };
        Ok(self
            .ports
            .transition(id, version, &next)
            .await
            .map_err(MaterializationError::Port)?
            .is_some())
    }
    async fn conflict_move(
        &self,
        id: MediaFileId,
        version: u64,
        from: &str,
        to: &str,
        why: &str,
    ) -> Result<DomainFile, P::Error> {
        let next = FileTransition {
            status: FileStatus::ConflictMove,
            local_rel_path: Some(from.into()),
            pending_target_path: Some(to.into()),
        };
        self.ports
            .transition(id, version, &next)
            .await
            .map_err(MaterializationError::Port)?;
        self.ports.stat(|s| s.conflicts_move += 1);
        tracing::warn!(from, to, reason = why, "move blocked; old path kept");
        self.ports
            .get(id)
            .await
            .map_err(MaterializationError::Port)?
            .ok_or_else(|| MaterializationError::Inconsistent("row vanished".into()))
    }
    async fn unfreeze(&self, row: &DomainFile) -> Result<DomainFile, P::Error> {
        if self
            .ports
            .cancel_reappeared(row)
            .await
            .map_err(MaterializationError::Port)?
            .is_some()
        {
            self.ports.stat(|s| s.unfrozen += 1);
        }
        self.ports
            .get(row.id())
            .await
            .map_err(MaterializationError::Port)?
            .ok_or_else(|| MaterializationError::Inconsistent("row vanished".into()))
    }
    fn content_receipt(&self, outcome: ContentOutcome) -> ContentOutcome {
        match outcome {
            ContentOutcome::Deferred => self.ports.record_fs_error(),
            ContentOutcome::Blocked => self.ports.mark_incomplete(),
            ContentOutcome::Aligned => {}
        }
        outcome
    }
    fn category_matches(&self, row: &DomainFile, item: &StagedFile) -> bool {
        if row.category() == item.category {
            return true;
        }
        // An identity's representation cannot be changed by renaming its old
        // bytes and then retaining its old category in the registry.
        self.ports.record_fs_error();
        self.ports.issue(
            IssueCode::FileCategoryChanged,
            Some(item.remote_rel_path()),
            Some(item.file_id().as_str()),
        );
        false
    }
    async fn download_meta(&self, item: &StagedFile) -> Result<Option<Vec<u8>>, P::Error> {
        let bytes = self
            .ports
            .download_meta(item)
            .await
            .map_err(MaterializationError::Port)?;
        let Some(bytes) = bytes else {
            self.ports.mark_incomplete();
            return Ok(None);
        };
        if bytes.len() as u64 != item.size_bytes
            || item
                .sha1
                .as_ref()
                .is_some_and(|hash| hex_sha1(&bytes) != hash.as_str())
        {
            self.ports.stat(|s| s.download_failures += 1);
            self.ports.mark_incomplete();
            return Ok(None);
        }
        Ok(Some(bytes))
    }
    async fn create_at(
        &self,
        row: &DomainFile,
        path: &str,
        bytes: &[u8],
        fp: &Fingerprint,
    ) -> Result<ContentOutcome, P::Error> {
        let outcome = self
            .ports
            .create_at(row, path, bytes, fp)
            .await
            .map_err(MaterializationError::Port)?;
        Ok(self.content_receipt(outcome))
    }
    async fn ensure_owned_content(
        &self,
        row: &DomainFile,
        bytes: &[u8],
        fp: &Fingerprint,
    ) -> Result<ContentOutcome, P::Error> {
        let outcome = self
            .ports
            .ensure_owned_content(row, bytes, fp)
            .await
            .map_err(MaterializationError::Port)?;
        Ok(self.content_receipt(outcome))
    }
}
/// Names managed rows hold per local directory (`"a/b/"`), used to plan
/// collision-free names for new arrivals.
pub type Taken = HashMap<String, HashSet<String>>;

/// Registry key of a local directory.
pub fn dir_key(dir: &[vane_core::path::Component]) -> String {
    let mut s = String::new();
    for c in dir {
        s.push_str(c.as_str());
        s.push('/');
    }
    s
}

/// Strong fingerprint deciding whether existing on-disk bytes are Vane's own.
#[derive(Clone)]
pub enum Fingerprint {
    /// `.strm`: bytes equal the canonical URL (or the same `/p/` tail under a
    /// configured alias base).
    Strm(StrmUrl),
    /// Metadata: remote `sha1` present and `(size, sha1)` equal.
    Meta { size: u64, sha1: Option<Sha1Hex> },
}

impl Fingerprint {
    pub fn matches(&self, bases: &[InternalBase], bytes: &[u8]) -> bool {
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

    pub fn max_bytes(&self) -> u64 {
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
/// copied file the identity of its still-existing original. The single-path
/// replacement check requires independent live evidence in either mode.
async fn run<P: Ports>(
    ctx: &MaterializationService<'_, P>,
) -> Result<MaterializationOutcome, P::Error> {
    let pool = ctx.ports;
    let started = std::time::Instant::now();
    let staged = pool
        .staged_items(ctx.run_id)
        .await
        .map_err(MaterializationError::Port)?;
    preparation("staged_load", started, staged.len());
    let started = std::time::Instant::now();
    let mut staged_ids = HashSet::with_capacity(staged.len());
    for (processed, item) in staged.iter().enumerate() {
        ctx.preparation_checkpoint(processed).await?;
        if !staged_ids.insert(item.file_id.as_str())
            || (ctx.coverage.as_ref().is_some_and(|(scope, rel)| {
                !crate::observation::contains(
                    if *scope == Scope::Selection {
                        Scope::Subtree
                    } else {
                        *scope
                    },
                    rel,
                    &item.remote_rel_path,
                )
            }))
        {
            return Err(LibraryInvariantError(
                "staged facts exceed the fixed scope or repeat an identity".into(),
            )
            .into());
        }
    }
    preparation("staged_validation", started, staged.len());

    // Step 3: crash-leftover WRITING/MOVING intents whose file is gone
    // remotely — a judgement only a full scan can make.
    if !ctx.partial {
        for row in pool
            .list_pending_intents(ctx.task.id())
            .await
            .map_err(MaterializationError::Port)?
        {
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
                if e.is_fatal(ctx.ports) {
                    return Err(e);
                }
                tracing::error!(file_id = row.file_id().as_str(), error = %e, "converging orphan intent failed");
                ctx.ports.record_fs_error();
                ctx.ports.issue(
                    IssueCode::FileOperationFailed,
                    row.local_rel_path(),
                    Some(row.file_id().as_str()),
                );
            }
        }
    }

    let started = std::time::Instant::now();
    let live = if ctx.partial {
        pool.list_staged_live(ctx.task.id(), ctx.run_id)
            .await
            .map_err(MaterializationError::Port)?
    } else {
        pool.list_live(ctx.task.id())
            .await
            .map_err(MaterializationError::Port)?
    };
    preparation("live_load", started, live.len());
    let started = std::time::Instant::now();
    let mut index = LiveIndex::with_capacity(live.len());
    for (processed, row) in live.iter().enumerate() {
        ctx.preparation_checkpoint(processed).await?;
        ctx.validate_row(row)?;
        index.insert(row, &staged_ids, !ctx.partial);
    }
    for item in &staged {
        if let Some(slot) = index.by_path.get_mut(item.remote_rel_path()) {
            if slot.1 {
                slot.0 = None;
            }
            slot.1 = true;
        }
    }
    preparation("live_index", started, live.len());
    let started = std::time::Instant::now();
    let mut taken: Taken = HashMap::new();
    // Names outside a partial scan still reserve their local paths. Fetch only
    // paths for that case, instead of every complete domain entity in the task.
    let mut reserve = |rel: &str| {
        let (dir, name) = split_local(rel);
        taken.entry(dir).or_default().insert(name.to_owned());
    };
    let started = if ctx.partial {
        let paths = pool
            .live_local_paths(ctx.task.id())
            .await
            .map_err(MaterializationError::Port)?;
        preparation("path_load", started, paths.len());
        let started = std::time::Instant::now();
        for (processed, rel) in paths.iter().enumerate() {
            ctx.preparation_checkpoint(processed).await?;
            reserve(rel);
        }
        started
    } else {
        let started = std::time::Instant::now();
        for (processed, row) in live.iter().enumerate() {
            ctx.preparation_checkpoint(processed).await?;
            if let Some(rel) = row.local_rel_path() {
                reserve(rel);
            }
        }
        started
    };
    preparation(
        "path_reservations",
        started,
        taken.values().map(HashSet::len).sum(),
    );

    // Every staged file is a remote fact: its row counts as seen whatever the
    // local filesystem does below, so a transient FS error on one file never
    // advances that file's missing counter (step 6).
    let mut seen = Vec::new();
    ctx.ports.stage(Stage::Materializing);
    ctx.ports.total(staged.len());
    for item in &staged {
        ctx.check_cancelled().await?;
        if ctx.ports.materialize_state().interrupt().is_some() {
            break;
        }
        if ctx.repair.is_some() && !allow_repair(ctx, item).await? {
            ctx.ports.processed();
            continue;
        }
        seen.push(item.file_id.clone());
        let _activity = ctx.ports.activity(item);
        let before = ctx.ports.stats_snapshot();
        if let Err(e) = sync_item(ctx, item, &index, &mut taken).await {
            if e.is_fatal(ctx.ports) {
                return Err(e);
            }
            tracing::error!(file_id = %item.file_id, rel = %item.remote_rel_path, error = %e, "materialising file failed");
            ctx.ports.record_fs_error();
        }

        let after = ctx.ports.stats_snapshot();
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
                ctx.ports.issue(
                    code,
                    Some(&item.remote_rel_path),
                    Some(item.file_id.as_str()),
                );
            }
        }
        ctx.ports.processed();
    }
    if !seen.is_empty() {
        pool.touch_seen(ctx.task.id(), ctx.run_seq, &seen, OffsetDateTime::now_utc())
            .await
            .map_err(MaterializationError::Port)?;
    }
    Ok(match ctx.ports.materialize_state().interrupt() {
        Some(MaterializationInterrupt::Paused) => MaterializationOutcome::Paused,
        Some(MaterializationInterrupt::Aborted(reason)) => MaterializationOutcome::Aborted(reason),
        None => MaterializationOutcome::Completed {
            watermark_eligible: ctx.ports.materialize_state().watermark_eligible(),
        },
    })
}

fn preparation(phase: &'static str, started: std::time::Instant, items: usize) {
    tracing::debug!(
        phase,
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        items,
        "materialization preparation"
    );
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

fn item_size(item: &StagedFile) -> u64 {
    item.size_bytes
}

fn video_ext<E>(rel_path: &str) -> Result<vane_core::ids::Ext, E> {
    strm::ext_from_remote_name(names::split_remote(rel_path)?.1).ok_or_else(|| {
        MaterializationError::Inconsistent(format!("video without extension: {rel_path}"))
    })
}

fn strm_content<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    item: &StagedFile,
) -> Result<StrmUrl, P::Error> {
    let key = item
        .play_key
        .clone()
        .ok_or_else(|| MaterializationError::Inconsistent("video without play_key".into()))?;
    Ok(strm::build(
        &ctx.policy.internal_base,
        ctx.driver_kind,
        &ctx.policy.user_id,
        &key,
        &video_ext(&item.remote_rel_path)?,
    ))
}

/// The strong fingerprint of the bytes a live row is expected to hold on disk.
fn row_fingerprint<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    row: &DomainFile,
) -> Result<Fingerprint, P::Error> {
    fingerprint_for_row(&ctx.policy, row)
}

pub fn fingerprint_for_row<E>(
    policy: &MaterializationPolicy,
    row: &DomainFile,
) -> Result<Fingerprint, E> {
    if row.category() == FileCategory::Video {
        Ok(Fingerprint::Strm(strm::build(
            &policy.internal_base,
            row.driver_kind(),
            &policy.user_id,
            row.play_key().ok_or_else(|| {
                MaterializationError::Inconsistent("video without play_key".into())
            })?,
            &video_ext(row.remote_rel_path())?,
        )))
    } else {
        Ok(Fingerprint::Meta {
            size: row.size_bytes(),
            sha1: row.sha1().cloned(),
        })
    }
}

async fn allow_repair<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    item: &StagedFile,
) -> Result<bool, P::Error> {
    let Some(request) = &ctx.repair else {
        return Ok(true);
    };
    let Some(row) = ctx
        .ports
        .get_by_file_id(ctx.task.id(), &item.file_id)
        .await
        .map_err(MaterializationError::Port)?
    else {
        return Ok(false);
    };
    let issue = if !request.matches(&row) {
        Some(IssueCode::RepairStale)
    } else if let Some(rel) = row.local_rel_path() {
        let fp = row_fingerprint(ctx, &row)?;
        match ctx.ports.read_target(rel, fp.max_bytes()).await {
            Ok(LocalContent::Absent) => None,
            Ok(LocalContent::Content(bytes))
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
        ctx.skip_repair(&row, code);
        return Ok(false);
    }
    Ok(true)
}

/// Whether the regular file at `rel` carries exactly the row's own bytes.
/// Anything else — absent, non-regular, foreign content — is `false`, so a
/// path is only ever adopted on a strong fingerprint (database.md §4.5).
async fn holds_own_bytes<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    row: &DomainFile,
    rel: &str,
) -> Result<bool, P::Error> {
    let fp = row_fingerprint(ctx, row)?;
    Ok(matches!(
        ctx.ports.read_target(rel, fp.max_bytes()).await.map_err(MaterializationError::Port)?,
        LocalContent::Content(b) if fp.matches(&ctx.policy.internal_base_aliases, &b)
    ))
}

/// Reconcile one leftover intent whose remote file disappeared.
async fn converge_orphan_intent<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    row: &DomainFile,
) -> Result<(), P::Error> {
    let pool = ctx.ports;
    let id = row.id();
    let Some(current) = pool.get(id).await.map_err(MaterializationError::Port)? else {
        return Ok(());
    };
    let t = |status: FileStatus, local: Option<&str>| FileTransition {
        status,
        local_rel_path: local.map(str::to_owned),
        pending_target_path: None,
    };
    ctx.validate_row(&current)?;
    if current.file_id() != row.file_id()
        || !ctx.covers(current.remote_rel_path())
        || !ctx.task.sync_options().includes_file(
            current.remote_rel_path(),
            current.category(),
            current.size_bytes(),
        )
    {
        return Ok(());
    }
    match current.status() {
        FileStatus::Writing => {
            let target = current.local_rel_path().unwrap_or_default().to_owned();
            let fp = row_fingerprint(ctx, &current)?;
            let outcome = ctx
                .ports
                .read_target(&target, fp.max_bytes())
                .await
                .map_err(MaterializationError::Port)?;
            let next = match outcome {
                LocalContent::Content(b) if fp.matches(&ctx.policy.internal_base_aliases, &b) => {
                    t(FileStatus::Active, Some(&target))
                }
                LocalContent::Absent => t(FileStatus::Deleted, Some(&target)),
                _ => t(FileStatus::ConflictCreate, None),
            };
            if pool
                .transition(id, current.row_version(), &next)
                .await
                .map_err(MaterializationError::Port)?
                .is_some()
            {
                ctx.ports.stat(|s| s.intents_converged += 1);
            } else {
                ctx.ports.record_fs_error();
            }
        }
        FileStatus::Moving => {
            let old = current.local_rel_path().unwrap_or_default().to_owned();
            let new = current.pending_target_path().unwrap_or_default().to_owned();
            let fp = row_fingerprint(ctx, &current)?;
            let old_content = ctx
                .ports
                .read_target(&old, fp.max_bytes())
                .await
                .map_err(MaterializationError::Port)?;
            let next = if matches!(&old_content, LocalContent::Content(b) if fp.matches(&ctx.policy.internal_base_aliases, b))
            {
                // The move never happened: the file is still at the old path.
                t(FileStatus::Active, Some(&old))
            } else if !matches!(old_content, LocalContent::Absent) {
                ctx.conflict_move(
                    id,
                    current.row_version(),
                    &old,
                    &new,
                    "source ownership changed",
                )
                .await?;
                return Err(MaterializationError::LocalOwnershipConflict(old));
            } else if holds_own_bytes(ctx, &current, &new).await? {
                // The rename completed before the crash.
                t(FileStatus::Active, Some(&new))
            } else {
                // Nothing of ours is verifiable on disk (a foreign file at the
                // target is never adopted, so it is never unlinked either).
                t(FileStatus::Deleted, None)
            };
            if pool
                .transition(id, current.row_version(), &next)
                .await
                .map_err(MaterializationError::Port)?
                .is_some()
            {
                ctx.ports.stat(|s| s.intents_converged += 1);
            } else {
                ctx.ports.record_fs_error();
            }
        }
        _ => {}
    }
    Ok(())
}

/// Plan the local path for a (new or renamed) remote file and register it.
fn plan_path<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    item: &StagedFile,
    category: FileCategory,
    taken: &mut Taken,
) -> Result<String, P::Error> {
    let policy = ctx.task.path_policy();
    let (dirs, name) = names::split_remote(&item.remote_rel_path)?;
    let dir = names::local_dir_components(&policy, &dirs)?;
    let entry = taken.entry(dir_key(&dir)).or_default();
    let file_id = item.file_id.clone();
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
async fn sync_item<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    item: &StagedFile,
    index: &LiveIndex<'_>,
    taken: &mut Taken,
) -> Result<(), P::Error> {
    let pool = ctx.ports;
    let category = item.category;
    if !ctx
        .task
        .sync_options()
        .includes_file(&item.remote_rel_path, category, item_size(item))
    {
        return Ok(());
    }
    // Exact path collisions require separate verification, even on full runs.
    // Other moves can still use the play key / unique (SHA1, size)
    // fallback for an object that lives on under a new id (architecture.md
    // §6.4). An adoption needs the new id to be free — `UNIQUE (task_id,
    // file_id)` — and the candidate not yet re-identified by an earlier
    // arrival of this run. The fallback reads "vanished" as "not staged this
    // run", which only a full scan is entitled to say.
    let (existing, adopted) = match index.by_id.get(item.file_id.as_str()).copied() {
        Some(r) => (r, false),
        None => {
            let exact = index
                .by_path
                .get(item.remote_rel_path())
                .filter(|_| category == FileCategory::Video);
            let candidate = match exact {
                Some((row, _)) => *row,
                None if !ctx.partial => index.move_candidate(item).filter(|r| {
                    ctx.covers(r.remote_rel_path())
                        && !index
                            .by_path
                            .get(r.remote_rel_path())
                            .is_some_and(|(_, arriving)| *arriving)
                }),
                None => None,
            };
            let Some(c) = candidate.filter(|r| {
                ctx.task.sync_options().includes_file(
                    r.remote_rel_path(),
                    r.category(),
                    r.size_bytes(),
                )
            }) else {
                return create_new(ctx, item, category, taken).await;
            };
            if pool
                .get_by_file_id(ctx.task.id(), &item.file_id)
                .await
                .map_err(MaterializationError::Port)?
                .is_some()
                || (exact.is_some()
                    && (ctx.repair.is_some()
                        || item.play_key().is_none()
                        || item.sha1().is_none()
                        || c.sha1().is_none()
                        || (c.play_key() == item.play_key()
                            && (c.sha1() != item.sha1() || c.size_bytes() != item.size_bytes()))
                        || !pool
                            .verify_replacement(c, item)
                            .await
                            .map_err(MaterializationError::Port)?))
            {
                return create_new(ctx, item, category, taken).await;
            }
            (c, true)
        }
    };
    let mut row = pool
        .get(existing.id())
        .await
        .map_err(MaterializationError::Port)?
        .ok_or_else(|| MaterializationError::Inconsistent("row vanished".into()))?;
    ctx.validate_row(&row)?;
    if adopted
        && (row.file_id() != existing.file_id() || row.row_version() != existing.row_version())
    {
        // Re-identified by an earlier arrival of this run: a fresh row after all.
        return create_new(ctx, item, category, taken).await;
    }
    if adopted
        && row.remote_rel_path() == item.remote_rel_path()
        && category == FileCategory::Video
        && let Some(path) = row.local_rel_path()
    {
        // Accept a replay after a completed exchange and a failed DB commit.
        // Reserve a separate name for the arrival if the occupant is foreign.
        let fp = row_fingerprint(ctx, &row)?;
        match pool
            .read_target(path, fp.max_bytes())
            .await
            .map_err(MaterializationError::Port)?
        {
            LocalContent::Absent => {}
            LocalContent::Content(bytes)
                if fp.matches(&ctx.policy.internal_base_aliases, &bytes)
                    || bytes == strm_content(ctx, item)?.as_bytes() => {}
            _ => return create_new(ctx, item, category, taken).await,
        }
    }
    if !ctx.category_matches(&row, item) {
        return Ok(());
    }
    // A crash may leave the old registered bytes under WRITING. Settle that
    // proven old effect before applying today's facts; otherwise create_at
    // would misclassify our own old content as a foreign occupant.
    if row.status() == FileStatus::Writing
        && let Some(path) = row.local_rel_path().map(str::to_owned)
        && holds_own_bytes(ctx, &row, &path).await?
    {
        if !ctx
            .settle(row.id(), row.row_version(), FileStatus::Active, Some(&path))
            .await?
        {
            ctx.ports.record_fs_error();
            return Ok(());
        }
        ctx.ports.stat(|s| s.intents_converged += 1);
        row = pool
            .get(row.id())
            .await
            .map_err(MaterializationError::Port)?
            .ok_or_else(|| MaterializationError::Inconsistent("row vanished".into()))?;
        ctx.validate_row(&row)?;
    }
    if row.status() == FileStatus::DeleteFrozen {
        row = ctx.unfreeze(&row).await?;
        ctx.validate_row(&row)?;
        if row.status() == FileStatus::DeleteFrozen {
            ctx.ports.record_fs_error();
            return Ok(());
        }
    }
    let play_key = item.play_key.clone();
    // Remote facts changed in place (content replaced, pick code changed, or
    // the whole identity for an adoption). Content-dependent facts are
    // persisted only after the local copy reflects them (step 5), so a failed
    // download keeps the change signal for the next run.
    let sha1 = item.sha1.clone();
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
        row = ctx
            .ports
            .move_row(&row, &cur, &desired)
            .await
            .map_err(MaterializationError::Port)?;
        if row.status() == FileStatus::ConflictMove {
            // The held path stays reserved whichever way this goes.
            let (dir, name) = split_local(&cur);
            taken.entry(dir).or_default().insert(name.to_owned());
            if holds_own_bytes(ctx, &row, &cur).await? {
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
                    commit_remote_meta(ctx, row.id(), adopted.then_some(&item.file_id), item)
                        .await?;
                }
                return Ok(());
            }
            if !matches!(
                ctx.ports
                    .read_target(&cur, row_fingerprint(ctx, &row)?.max_bytes())
                    .await
                    .map_err(MaterializationError::Port)?,
                LocalContent::Absent
            ) {
                return Err(MaterializationError::LocalOwnershipConflict(cur));
            }
            // The source vanished (crash mid-move): fall through to step 5,
            // which re-creates the file at the target under the `WRITING`
            // intent and refuses a foreign occupant.
        }
    } else if matches!(row.status(), FileStatus::Moving | FileStatus::ConflictMove) {
        // The remote path is back to the held one: the pending move is moot.
        let cur = row.local_rel_path().unwrap_or_default().to_owned();
        if !ctx
            .settle(row.id(), row.row_version(), FileStatus::Active, Some(&cur))
            .await?
        {
            ctx.ports.record_fs_error();
            return Ok(());
        }
        row = pool
            .get(row.id())
            .await
            .map_err(MaterializationError::Port)?
            .ok_or_else(|| MaterializationError::Inconsistent("row vanished".into()))?;
    }
    // Step 5: content.
    let owned = row.status() == FileStatus::Active && row.local_rel_path().is_some();
    let aligned = match category {
        FileCategory::Video => {
            let content = strm_content(ctx, item)?;
            let fp = Fingerprint::Strm(content.clone());
            let outcome = if ctx
                .repair
                .as_ref()
                .is_some_and(|r| r.action() == crate::repair::RepairAction::RebuildStrm)
            {
                // Missing-only even if an external writer appeared since the
                // precheck: the kernel NOREPLACE operation is authoritative.
                ctx.create_at(&row, &desired, content.as_bytes(), &fp)
                    .await?
            } else if owned {
                ctx.ensure_owned_content(&row, content.as_bytes(), &fp)
                    .await?
            } else {
                ctx.create_at(&row, &desired, content.as_bytes(), &fp)
                    .await?
            };
            outcome == ContentOutcome::Aligned
        }
        _ => {
            // Unchanged only when the row holds the planned path *and* the
            // file is really there with the recorded facts: a vanished local
            // copy is re-created even if the remote did not change.
            let same_path = owned && row.local_rel_path() == Some(desired.as_str());
            let needs_download = content_changed || (facts_changed && row.sha1().is_none());
            // One bounded read proves both presence and the registered bytes
            // for unchanged metadata. Unverified entries remain occupied.
            let (on_disk, unchanged_aligned) = if same_path && !needs_download {
                let fp = row_fingerprint(ctx, &row)?;
                match ctx
                    .ports
                    .read_target(&desired, fp.max_bytes())
                    .await
                    .map_err(MaterializationError::Port)?
                {
                    LocalContent::Absent => (false, false),
                    LocalContent::Content(bytes) => {
                        (true, fp.matches(&ctx.policy.internal_base_aliases, &bytes))
                    }
                    LocalContent::Unverified => (true, false),
                }
            } else {
                (
                    same_path
                        && ctx
                            .ports
                            .exists_entry(&desired)
                            .await
                            .map_err(MaterializationError::Port)?,
                    false,
                )
            };
            if !on_disk || content_changed || (facts_changed && row.sha1().is_none()) {
                if ctx.ports.materialize_state().interrupt().is_some() {
                    return Ok(());
                }
                let Some(bytes) = ctx.download_meta(item).await? else {
                    return Ok(());
                };
                let fp = Fingerprint::Meta {
                    size: item_size(item),
                    sha1: sha1.clone(),
                };
                let outcome = if on_disk {
                    ctx.ensure_owned_content(&row, &bytes, &fp).await?
                } else {
                    ctx.create_at(&row, &desired, &bytes, &fp).await?
                };
                outcome == ContentOutcome::Aligned
            } else {
                // Existence alone is not a proof that the registered bytes survived.
                unchanged_aligned
            }
        }
    };
    if !aligned {
        ctx.ports.mark_incomplete();
    }
    if facts_changed && aligned {
        commit_remote_meta(ctx, row.id(), adopted.then_some(&item.file_id), item).await?;
    }
    Ok(())
}

/// Persist the remote facts of a row once its local copy is in line (or the
/// move settled as blocked). The content step bumps `row_version`, so the row
/// is re-read first; `new_file_id` re-identifies it with the arrival's id.
async fn commit_remote_meta<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    id: MediaFileId,
    new_file_id: Option<&FileId>,
    item: &StagedFile,
) -> Result<(), P::Error> {
    let fresh = ctx
        .ports
        .get(id)
        .await
        .map_err(MaterializationError::Port)?
        .ok_or_else(|| MaterializationError::Inconsistent("row vanished".into()))?;
    ctx.validate_row(&fresh)?;
    let done = match new_file_id {
        Some(file_id) => ctx
            .ports
            .adopt_remote_identity(id, fresh.row_version(), file_id, item)
            .await
            .map_err(MaterializationError::Port)?,
        None => ctx
            .ports
            .update_remote_meta(id, fresh.row_version(), item)
            .await
            .map_err(MaterializationError::Port)?,
    };
    if done.is_some() {
        ctx.ports.stat(|s| s.updated += 1);
    } else {
        // Aligned bytes alone cannot complete the request or advance its
        // watermark while the matching persistent facts remain uncommitted.
        ctx.ports.record_fs_error();
    }
    Ok(())
}

/// Bring the copy at a blocked row's held path in line with the item; never
/// moves it. `false` when the content could not be refreshed this run
/// (downloads halted or failed) and must be retried later.
async fn refresh_held_content<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    row: &DomainFile,
    item: &StagedFile,
    category: FileCategory,
) -> Result<bool, P::Error> {
    match category {
        FileCategory::Video => {
            let content = strm_content(ctx, item)?;
            let fp = Fingerprint::Strm(content.clone());
            Ok(ctx
                .ensure_owned_content(row, content.as_bytes(), &fp)
                .await?
                == ContentOutcome::Aligned)
        }
        _ => {
            if ctx.ports.materialize_state().interrupt().is_some() {
                return Ok(false);
            }
            let Some(bytes) = ctx.download_meta(item).await? else {
                return Ok(false);
            };
            let fp = Fingerprint::Meta {
                size: item_size(item),
                sha1: item.sha1.clone(),
            };
            Ok(ctx.ensure_owned_content(row, &bytes, &fp).await? == ContentOutcome::Aligned)
        }
    }
}

/// A fixed snapshot: every file ID is indexed; only vanished identities are
/// candidates for a full scan. Ambiguous keys stay ambiguous for the entire run,
/// even after an earlier arrival adopts one row. Live DB checks still prevent
/// adopting the same row twice. Partial scans never build fallback indexes.
struct LiveIndex<'a> {
    // A unique old row and at most one arrival at the exact path.
    by_path: HashMap<&'a str, (Option<&'a DomainFile>, bool)>,
    by_id: HashMap<&'a str, &'a DomainFile>,
    by_play_key: HashMap<&'a str, Option<&'a DomainFile>>,
    by_fingerprint: HashMap<(&'a str, u64), Option<&'a DomainFile>>,
}

impl<'a> LiveIndex<'a> {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            by_path: HashMap::new(),
            by_id: HashMap::with_capacity(capacity),
            by_play_key: HashMap::new(),
            by_fingerprint: HashMap::new(),
        }
    }
    fn insert(&mut self, row: &'a DomainFile, staged_ids: &HashSet<&str>, full: bool) {
        self.by_id.insert(row.file_id().as_str(), row);
        if row.category() == FileCategory::Video {
            let eligible = !staged_ids.contains(row.file_id().as_str())
                && row.status() == FileStatus::Active
                && !row.delete_protected()
                && row.local_rel_path().is_some()
                && row.pending_target_path().is_none()
                && row.play_key().is_some();
            self.by_path
                .entry(row.remote_rel_path())
                .and_modify(|v| v.0 = None)
                .or_insert((eligible.then_some(row), false));
        }
        if !full
            || staged_ids.contains(row.file_id().as_str())
            || row.delete_protected()
            || row.status() == FileStatus::DeleteFrozen
        {
            return;
        }
        if let Some(pk) = row.play_key() {
            self.by_play_key
                .entry(pk.as_str())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(row));
        }
        if let Some(sha1) = row.sha1() {
            self.by_fingerprint
                .entry((sha1.as_str(), row.size_bytes()))
                .and_modify(|entry| *entry = None)
                .or_insert(Some(row));
        }
    }
    #[cfg(test)]
    fn new(live: &'a [DomainFile], staged_ids: &HashSet<&str>, full: bool) -> Self {
        let mut index = Self::with_capacity(live.len());
        for row in live {
            index.insert(row, staged_ids, full);
        }
        index
    }

    /// Preserve precedence: a unique play key wins; an absent OR ambiguous
    /// play key may fall back to a unique (SHA1, size) fingerprint.
    fn move_candidate(&self, item: &StagedFile) -> Option<&'a DomainFile> {
        if let Some(pk) = item.play_key.as_ref().map(PlayKey::as_str)
            && let Some(Some(row)) = self.by_play_key.get(pk)
        {
            return Some(row);
        }
        item.sha1.as_ref().map(Sha1Hex::as_str).and_then(|sha1| {
            self.by_fingerprint
                .get(&(sha1, item_size(item)))
                .copied()
                .flatten()
        })
    }
}

/// A remote file with no live row: open a `WRITING` intent (reusing a `DELETED`
/// row when the file came back) and materialise it.
async fn create_new<P: Ports>(
    ctx: &MaterializationService<'_, P>,
    item: &StagedFile,
    category: FileCategory,
    taken: &mut Taken,
) -> Result<(), P::Error> {
    let pool = ctx.ports;
    if category == FileCategory::Video {
        if item_size(item) < ctx.task.sync_options().params().min_video_bytes {
            ctx.ports.stat(|s| s.samples_skipped += 1);
            return Ok(());
        }
        if item.play_key.is_none() {
            ctx.ports.stat(|s| s.skipped_no_play_key += 1);
            return Ok(());
        }
    }
    let desired = plan_path(ctx, item, category, taken)?;
    let sha1 = item.sha1.clone();
    let file_id = item.file_id.clone();
    let mut reused = false;
    let row = match pool
        .get_by_file_id(ctx.task.id(), &item.file_id)
        .await
        .map_err(MaterializationError::Port)?
    {
        // `DELETED` row coming back: WRITING → ACTIVE on the same row
        // (`UNIQUE (task_id, file_id)` forbids a second row).
        Some(dead) => {
            ctx.validate_row(&dead)?;
            if !ctx.category_matches(&dead, item) {
                return Ok(());
            }
            if dead.status() != FileStatus::Deleted {
                ctx.ports.record_fs_error();
                return Ok(());
            }
            reused = true;
            let t = FileTransition {
                status: FileStatus::Writing,
                local_rel_path: Some(desired.clone()),
                pending_target_path: None,
            };
            if pool
                .transition(dead.id(), dead.row_version(), &t)
                .await
                .map_err(MaterializationError::Port)?
                .is_none()
            {
                ctx.ports.record_fs_error();
                return Ok(());
            }
            pool.get(dead.id())
                .await
                .map_err(MaterializationError::Port)?
                .ok_or_else(|| MaterializationError::Inconsistent("row vanished".into()))?
        }
        None => {
            let f = DomainFile::begin_write(
                ctx.task.id(),
                ctx.task.account_id(),
                ctx.driver_kind,
                file_id,
                item.play_key.clone(),
                category,
                &item.remote_rel_path,
                &desired,
                item_size(item),
                sha1.clone(),
                item.remote_mtime,
                OffsetDateTime::now_utc(),
            )
            .map_err(MaterializationError::LibraryInvariant)?;
            pool.insert(&f).await.map_err(MaterializationError::Port)?
        }
    };
    let (bytes, fp) = match category {
        FileCategory::Video => {
            let content = strm_content(ctx, item)?;
            let fp = Fingerprint::Strm(content.clone());
            (content.as_bytes().to_vec(), fp)
        }
        _ => {
            if ctx.ports.materialize_state().interrupt().is_some() {
                return Ok(());
            }
            let Some(bytes) = ctx.download_meta(item).await? else {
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
    if category == FileCategory::Video && ctx.prewarm_new_videos {
        pool.enqueue_new(ctx.task.id(), row.id())
            .await
            .map_err(MaterializationError::Port)?;
    }
    let aligned = ctx.create_at(&row, &desired, &bytes, &fp).await? == ContentOutcome::Aligned;
    if reused && aligned {
        commit_remote_meta(ctx, row.id(), None, item).await?;
    }
    if category == FileCategory::Video && aligned {
        tracing::info!(task=%ctx.task.id(),file=%row.id(),"managed video ready");
    }
    Ok(())
}

#[cfg(test)]
mod index_tests;
#[cfg(test)]
mod service_tests;
