use super::*;
use crate::entity::MediaFileParams;
use std::sync::Mutex;
use vane_core::ids::AccountId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
enum Fault {
    #[error("persistent write failed")]
    Persistence,
    #[error("operator cancelled")]
    Cancelled,
}
#[derive(Default)]
struct State {
    rows: Vec<DomainFile>,
    local: HashMap<String, LocalContent>,
    stats: RunStats,
    materialize: MaterializationState,
    seen: Vec<FileId>,
    effects: usize,
    commits: usize,
    checks: usize,
    reads: usize,
    existence_checks: usize,
    downloads: usize,
}
struct Fake {
    state: Mutex<State>,
    staged: Vec<StagedFile>,
    receipt: ContentOutcome,
    fail_commit: bool,
    stale_commit: bool,
    stale_transition: bool,
    metadata: Option<Vec<u8>>,
    cancel_after: Option<usize>,
    replace_candidate: bool,
}
impl Fake {
    fn new(rows: Vec<DomainFile>, staged: Vec<StagedFile>, receipt: ContentOutcome) -> Self {
        Self {
            state: Mutex::new(State {
                rows,
                ..State::default()
            }),
            staged,
            receipt,
            fail_commit: false,
            stale_commit: false,
            stale_transition: false,
            metadata: None,
            cancel_after: None,
            replace_candidate: false,
        }
    }
}
fn params(row: &DomainFile) -> MediaFileParams {
    MediaFileParams {
        id: row.id(),
        task_id: row.task_id(),
        account_id: row.account_id(),
        driver_kind: row.driver_kind(),
        file_id: row.file_id().clone(),
        play_key: row.play_key().cloned(),
        category: row.category(),
        remote_rel_path: row.remote_rel_path().into(),
        local_rel_path: row.local_rel_path().map(str::to_owned),
        pending_target_path: row.pending_target_path().map(str::to_owned),
        size_bytes: row.size_bytes(),
        sha1: row.sha1().cloned(),
        remote_mtime: row.remote_mtime(),
        status: row.status(),
        row_version: row.row_version(),
        delete_protected: row.delete_protected(),
        last_seen_run_seq: row.last_seen_run_seq(),
        last_seen_at: row.last_seen_at(),
    }
}
fn task() -> SyncTask {
    SyncTask::create(
        "library",
        AccountId::generate(),
        FileId::new("0").unwrap(),
        "/",
        "/tmp/vane-materialization-test",
        &[],
        240,
    )
    .unwrap()
}
fn row(task: &SyncTask, id: &str, pk: &str, status: FileStatus) -> DomainFile {
    let file = DomainFile::begin_write(
        task.id(),
        task.account_id(),
        DriverKind::Open115,
        FileId::new(id).unwrap(),
        Some(PlayKey::new(pk).unwrap()),
        FileCategory::Video,
        "Movie.mkv",
        "Movie.strm",
        1_000_000_000,
        None,
        None,
        OffsetDateTime::now_utc(),
    )
    .unwrap();
    let mut p = params(&file);
    p.status = status;
    if status == FileStatus::Deleted {
        p.local_rel_path = None;
    }
    DomainFile::rehydrate(p).unwrap()
}
fn item(id: &str, pk: &str) -> StagedFile {
    StagedFile::new(
        id,
        Some(pk),
        FileCategory::Video,
        "Movie.mkv",
        1_000_000_000,
        None,
        None,
    )
    .unwrap()
}
fn run(task: &SyncTask, partial: bool) -> MaterializationRun {
    MaterializationRun::new(MaterializationRunParams {
        task: task.clone(),
        run_id: SyncRunId::generate(),
        run_seq: 7,
        driver_kind: DriverKind::Open115,
        partial,
        coverage: Some((Scope::Subtree, String::new())),
        policy: MaterializationPolicy {
            user_id: vane_core::ids::UserIdentity::parse("42").unwrap(),
            internal_base: InternalBase::new("http://vane.local").unwrap(),
            internal_base_aliases: vec![],
        },
        repair: None,
        prewarm_new_videos: false,
    })
    .unwrap()
}
impl Port for Fake {
    type Error = Fault;
    fn fatal(&self, e: &Fault) -> bool {
        *e == Fault::Persistence
    }
}
#[async_trait::async_trait]
impl MaterializationStore for Fake {
    async fn verify_replacement(
        &self,
        _: &DomainFile,
        _: &StagedFile,
    ) -> std::result::Result<bool, Fault> {
        Ok(self.replace_candidate || self.stale_commit)
    }
    async fn staged_items(&self, _: SyncRunId) -> std::result::Result<Vec<StagedFile>, Fault> {
        Ok(self.staged.clone())
    }
    async fn list_pending_intents(&self, _: TaskId) -> std::result::Result<Vec<DomainFile>, Fault> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .rows
            .iter()
            .filter(|r| matches!(r.status(), FileStatus::Writing | FileStatus::Moving))
            .cloned()
            .collect())
    }
    async fn list_staged_live(
        &self,
        _: TaskId,
        _: SyncRunId,
    ) -> std::result::Result<Vec<DomainFile>, Fault> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .rows
            .iter()
            .filter(|r| self.staged.iter().any(|s| s.file_id() == r.file_id()))
            .cloned()
            .collect())
    }
    async fn list_live(&self, _: TaskId) -> std::result::Result<Vec<DomainFile>, Fault> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .rows
            .iter()
            .filter(|r| r.status() != FileStatus::Deleted)
            .cloned()
            .collect())
    }
    async fn live_local_paths(&self, _: TaskId) -> std::result::Result<Vec<String>, Fault> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .rows
            .iter()
            .filter_map(|r| r.local_rel_path().map(str::to_owned))
            .collect())
    }
    async fn get(&self, id: MediaFileId) -> std::result::Result<Option<DomainFile>, Fault> {
        let state = self.state.lock().unwrap();
        let mut row = state.rows.iter().find(|r| r.id() == id).cloned();
        if self.replace_candidate
            && let Some(current) = &mut row
        {
            let mut p = params(current);
            p.file_id = FileId::new("888").unwrap();
            *current = DomainFile::rehydrate(p).unwrap();
        }
        Ok(row)
    }
    async fn get_by_file_id(
        &self,
        _: TaskId,
        id: &FileId,
    ) -> std::result::Result<Option<DomainFile>, Fault> {
        Ok(self
            .state
            .lock()
            .unwrap()
            .rows
            .iter()
            .find(|r| r.file_id() == id)
            .cloned())
    }
    async fn insert(&self, row: &DomainFile) -> std::result::Result<DomainFile, Fault> {
        self.state.lock().unwrap().rows.push(row.clone());
        Ok(row.clone())
    }
    async fn transition(
        &self,
        id: MediaFileId,
        version: u64,
        next: &FileTransition,
    ) -> std::result::Result<Option<u64>, Fault> {
        let mut state = self.state.lock().unwrap();
        let row = state.rows.iter_mut().find(|r| r.id() == id).unwrap();
        if self.stale_transition || row.row_version() != version {
            return Ok(None);
        }
        let mut p = params(row);
        p.status = next.status;
        p.local_rel_path = next.local_rel_path.clone();
        p.pending_target_path = next.pending_target_path.clone();
        p.row_version += 1;
        let version = p.row_version;
        *row = DomainFile::rehydrate(p).unwrap();
        Ok(Some(version))
    }
    async fn cancel_reappeared(&self, _: &DomainFile) -> std::result::Result<Option<u64>, Fault> {
        unreachable!()
    }
    async fn update_remote_meta(
        &self,
        id: MediaFileId,
        version: u64,
        item: &StagedFile,
    ) -> std::result::Result<Option<u64>, Fault> {
        self.adopt_remote_identity(id, version, item.file_id(), item)
            .await
    }
    async fn adopt_remote_identity(
        &self,
        id: MediaFileId,
        version: u64,
        file_id: &FileId,
        item: &StagedFile,
    ) -> std::result::Result<Option<u64>, Fault> {
        if self.fail_commit {
            return Err(Fault::Persistence);
        }
        if self.stale_commit {
            return Ok(None);
        }
        let mut state = self.state.lock().unwrap();
        let row = state.rows.iter_mut().find(|r| r.id() == id).unwrap();
        if row.row_version() != version {
            return Ok(None);
        }
        let mut p = params(row);
        p.file_id = file_id.clone();
        p.play_key = item.play_key().cloned();
        p.remote_rel_path = item.remote_rel_path().into();
        p.size_bytes = item.size_bytes();
        p.sha1 = item.sha1().cloned();
        p.remote_mtime = item.remote_mtime();
        p.row_version += 1;
        let version = p.row_version;
        *row = DomainFile::rehydrate(p).unwrap();
        state.commits += 1;
        Ok(Some(version))
    }
    async fn touch_seen(
        &self,
        _: TaskId,
        _: u64,
        ids: &[FileId],
        _: OffsetDateTime,
    ) -> std::result::Result<(), Fault> {
        self.state.lock().unwrap().seen.extend_from_slice(ids);
        Ok(())
    }
    async fn enqueue_new(&self, _: TaskId, _: MediaFileId) -> std::result::Result<(), Fault> {
        Ok(())
    }
}
#[async_trait::async_trait]
impl ManagedFiles for Fake {
    async fn exists_entry(&self, rel: &str) -> std::result::Result<bool, Fault> {
        self.state.lock().unwrap().existence_checks += 1;
        Ok(!matches!(
            self.read_target(rel, 0).await?,
            LocalContent::Absent
        ))
    }
    async fn read_target(&self, rel: &str, _: u64) -> std::result::Result<LocalContent, Fault> {
        let mut state = self.state.lock().unwrap();
        state.reads += 1;
        Ok(state
            .local
            .get(rel)
            .cloned()
            .unwrap_or(LocalContent::Absent))
    }
    async fn create_at(
        &self,
        row: &DomainFile,
        path: &str,
        bytes: &[u8],
        _: &Fingerprint,
    ) -> std::result::Result<ContentOutcome, Fault> {
        let mut state = self.state.lock().unwrap();
        state.effects += 1;
        if self.receipt == ContentOutcome::Aligned {
            state
                .local
                .insert(path.into(), LocalContent::Content(bytes.into()));
            let row = state.rows.iter_mut().find(|r| r.id() == row.id()).unwrap();
            let mut p = params(row);
            p.status = FileStatus::Active;
            p.local_rel_path = Some(path.into());
            p.pending_target_path = None;
            p.row_version += 1;
            *row = DomainFile::rehydrate(p).unwrap();
            state.stats.created += 1;
        }
        Ok(self.receipt)
    }
    async fn ensure_owned_content(
        &self,
        row: &DomainFile,
        bytes: &[u8],
        fp: &Fingerprint,
    ) -> std::result::Result<ContentOutcome, Fault> {
        self.create_at(row, row.local_rel_path().unwrap(), bytes, fp)
            .await
    }
    async fn move_row(
        &self,
        _: &DomainFile,
        _: &str,
        _: &str,
    ) -> std::result::Result<DomainFile, Fault> {
        unreachable!()
    }
}
#[async_trait::async_trait]
impl Metadata for Fake {
    async fn download_meta(&self, _: &StagedFile) -> std::result::Result<Option<Vec<u8>>, Fault> {
        self.state.lock().unwrap().downloads += 1;
        Ok(self.metadata.clone())
    }
}
#[async_trait::async_trait]
impl MaterializationObserver for Fake {
    async fn preparation_checkpoint(&self) -> std::result::Result<(), Fault> {
        tokio::task::yield_now().await;
        self.check_cancelled().await
    }
    async fn check_cancelled(&self) -> std::result::Result<(), Fault> {
        let mut state = self.state.lock().unwrap();
        state.checks += 1;
        if self.cancel_after.is_some_and(|n| state.checks > n) {
            Err(Fault::Cancelled)
        } else {
            Ok(())
        }
    }
    fn stage(&self, _: Stage) {}
    fn total(&self, _: usize) {}
    fn processed(&self) {}
    fn issue(&self, _: IssueCode, _: Option<&str>, _: Option<&str>) {}
    fn activity(&self, _: &StagedFile) -> Box<dyn Send + '_> {
        Box::new(())
    }
    fn stat(&self, f: impl FnOnce(&mut RunStats)) {
        f(&mut self.state.lock().unwrap().stats);
    }
    fn stats_snapshot(&self) -> RunStats {
        self.state.lock().unwrap().stats.clone()
    }
    fn materialize_state(&self) -> MaterializationState {
        self.state.lock().unwrap().materialize.clone()
    }
    fn record_fs_error(&self) {
        let mut s = self.state.lock().unwrap();
        s.stats.fs_errors += 1;
        s.materialize.mark_incomplete();
    }
    fn mark_incomplete(&self) {
        self.state.lock().unwrap().materialize.mark_incomplete();
    }
}

#[test]
fn staged_restore_and_run_identity_are_checked() {
    for (id, size, path, sha) in [
        ("bad", 1, "Movie.mkv", None),
        ("1", u64::MAX, "Movie.mkv", None),
        ("1", 1, "../Movie.mkv", None),
        ("1", 1, "Movie.mkv", Some("invalid")),
    ] {
        assert!(
            StagedFile::new(id, Some("pk"), FileCategory::Video, path, size, sha, None).is_err()
        );
    }
    let mut p = run(&task(), true);
    p.run_id = SyncRunId::from_uuid(uuid::Uuid::nil());
    let input = MaterializationRunParams {
        task: p.task,
        run_id: p.run_id,
        run_seq: p.run_seq,
        driver_kind: p.driver_kind,
        partial: p.partial,
        coverage: p.coverage,
        policy: p.policy,
        repair: p.repair,
        prewarm_new_videos: false,
    };
    assert!(MaterializationRun::new(input).is_err());
    assert!(
        !Fingerprint::Meta {
            size: 3,
            sha1: None
        }
        .matches(&[], b"abc")
    );
    assert_eq!(
        Fingerprint::Meta {
            size: 3,
            sha1: None
        }
        .max_bytes(),
        50 * 1024 * 1024
    );
}
#[tokio::test]
async fn incomplete_receipts_keep_old_remote_facts_and_seen_signal() {
    for status in [FileStatus::Active, FileStatus::Writing] {
        for receipt in [ContentOutcome::Deferred, ContentOutcome::Blocked] {
            let task = task();
            let old = row(&task, "1", "old", status);
            let fake = Fake::new(vec![old.clone()], vec![item("1", "new")], receipt);
            let result = MaterializationService::new(&run(&task, true), &fake)
                .run()
                .await
                .unwrap();
            assert_eq!(
                result,
                MaterializationOutcome::Completed {
                    watermark_eligible: false
                }
            );
            let state = fake.state.lock().unwrap();
            assert_eq!(state.rows[0].play_key(), old.play_key());
            assert_eq!(state.rows[0].file_id(), old.file_id());
            assert_eq!(state.commits, 0);
            assert_eq!(state.seen, vec![FileId::new("1").unwrap()]);
        }
    }
}
#[tokio::test]
async fn aligned_content_precedes_facts_and_failed_persistence_retains_effect() {
    let task = task();
    let old = row(&task, "1", "old", FileStatus::Active);
    let mut fake = Fake::new(
        vec![old.clone()],
        vec![item("1", "new")],
        ContentOutcome::Aligned,
    );
    fake.fail_commit = true;
    assert!(matches!(
        MaterializationService::new(&run(&task, true), &fake)
            .run()
            .await,
        Err(MaterializationError::Port(Fault::Persistence))
    ));
    let state = fake.state.lock().unwrap();
    assert_eq!(state.effects, 1);
    assert_eq!(state.rows[0].play_key(), old.play_key());
    assert!(state.local.contains_key("Movie.strm"));
    assert_eq!(state.commits, 0);
}
#[tokio::test]
async fn partial_observations_preserve_orphan_intents_and_copied_identity() {
    let task = task();
    let old = row(&task, "1", "same", FileStatus::Writing);
    let fake = Fake::new(
        vec![old.clone()],
        vec![item("2", "same")],
        ContentOutcome::Aligned,
    );
    MaterializationService::new(&run(&task, true), &fake)
        .run()
        .await
        .unwrap();
    let state = fake.state.lock().unwrap();
    assert_eq!(state.rows.len(), 2);
    assert_eq!(state.rows[0], old);
    assert_eq!(state.stats.intents_converged, 0);
}
#[tokio::test]
async fn changed_candidate_is_reread_and_cannot_be_adopted_twice() {
    let task = task();
    let mut p = params(&row(&task, "1", "same", FileStatus::Active));
    p.sha1 = Some(Sha1Hex::new(&hex_sha1(b"same")).unwrap());
    let old = DomainFile::rehydrate(p).unwrap();
    let mut next = item("2", "same");
    next.sha1 = old.sha1().cloned();
    let mut fake = Fake::new(vec![old.clone()], vec![next], ContentOutcome::Aligned);
    fake.replace_candidate = true;
    MaterializationService::new(&run(&task, false), &fake)
        .run()
        .await
        .unwrap();
    let state = fake.state.lock().unwrap();
    assert_eq!(state.rows.len(), 2);
    assert_eq!(state.rows[0], old);
    assert_eq!(state.commits, 0);
}
#[tokio::test]
async fn resurrection_updates_old_facts_only_after_confirmed_content() {
    for receipt in [ContentOutcome::Deferred, ContentOutcome::Aligned] {
        let task = task();
        let old = row(&task, "1", "old", FileStatus::Deleted);
        let fake = Fake::new(vec![old], vec![item("1", "new")], receipt);
        MaterializationService::new(&run(&task, true), &fake)
            .run()
            .await
            .unwrap();
        let state = fake.state.lock().unwrap();
        assert_eq!(state.rows.len(), 1);
        assert_eq!(
            state.commits,
            usize::from(receipt == ContentOutcome::Aligned)
        );
        assert_eq!(
            state.rows[0].play_key().unwrap().as_str(),
            if receipt == ContentOutcome::Aligned {
                "new"
            } else {
                "old"
            }
        );
    }
}
#[tokio::test]
async fn fixed_scope_and_account_mismatch_fail_before_local_effects() {
    let task = task();
    let mut scoped = run(&task, true);
    scoped.coverage = Some((Scope::Directory, "Elsewhere".into()));
    let fake = Fake::new(vec![], vec![item("1", "pk")], ContentOutcome::Aligned);
    assert!(matches!(
        MaterializationService::new(&scoped, &fake).run().await,
        Err(MaterializationError::LibraryInvariant(_))
    ));
    assert_eq!(fake.state.lock().unwrap().effects, 0);
    let foreign = row(&self::task(), "1", "pk", FileStatus::Active);
    let fake = Fake::new(
        vec![foreign],
        vec![item("1", "pk")],
        ContentOutcome::Aligned,
    );
    assert!(matches!(
        MaterializationService::new(&run(&task, true), &fake)
            .run()
            .await,
        Err(MaterializationError::LibraryInvariant(_))
    ));
    assert_eq!(fake.state.lock().unwrap().effects, 0);
}
#[test]
fn interrupts_preserve_abort_precedence_and_incomplete_watermarks() {
    let mut state = MaterializationState::default();
    state.mark_incomplete();
    state.pause();
    state.abort("credentials unavailable");
    state.pause();
    assert_eq!(
        state.interrupt(),
        Some(MaterializationInterrupt::Aborted(
            "credentials unavailable".into()
        ))
    );
    assert!(!state.watermark_eligible());
}

#[tokio::test]
async fn cancellation_between_files_preserves_completed_effect_without_second_write() {
    let task = task();
    let mut second = item("2", "second");
    second.remote_rel_path = "Second.mkv".into();
    let mut fake = Fake::new(
        vec![],
        vec![item("1", "first"), second],
        ContentOutcome::Aligned,
    );
    fake.cancel_after = Some(1);
    assert!(matches!(
        MaterializationService::new(&run(&task, true), &fake)
            .run()
            .await,
        Err(MaterializationError::Port(Fault::Cancelled))
    ));
    let state = fake.state.lock().unwrap();
    assert_eq!(state.effects, 1);
    assert_eq!(state.rows.len(), 1);
    assert_eq!(state.rows[0].status(), FileStatus::Active);
    assert!(state.local.contains_key("Movie.strm"));
}
#[tokio::test]
async fn full_orphan_recovery_requires_registered_content_and_never_writes_bytes() {
    let task = task();
    let old = row(&task, "1", "old", FileStatus::Writing);
    let fake = Fake::new(vec![old], vec![], ContentOutcome::Aligned);
    fake.state.lock().unwrap().local.insert(
        "Movie.strm".into(),
        LocalContent::Content(b"foreign".to_vec()),
    );
    MaterializationService::new(&run(&task, false), &fake)
        .run()
        .await
        .unwrap();
    let state = fake.state.lock().unwrap();
    assert_eq!(state.effects, 0);
    assert_eq!(state.rows[0].status(), FileStatus::ConflictCreate);
    assert_eq!(
        state.local["Movie.strm"],
        LocalContent::Content(b"foreign".to_vec())
    );
    assert_eq!(state.stats.intents_converged, 1);
}

#[tokio::test]
async fn large_staging_can_stop_before_late_invalid_fact_and_any_file_effect() {
    let task = task();
    let mut staged: Vec<_> = (1..=1024)
        .map(|id| item(&id.to_string(), "fixture"))
        .collect();
    staged[900] = staged[0].clone();
    let mut cancelled = Fake::new(vec![], staged.clone(), ContentOutcome::Aligned);
    cancelled.cancel_after = Some(0);
    assert!(matches!(
        MaterializationService::new(&run(&task, true), &cancelled)
            .run()
            .await,
        Err(MaterializationError::Port(Fault::Cancelled))
    ));
    assert_eq!(cancelled.state.lock().unwrap().effects, 0);
    let invalid = Fake::new(vec![], staged, ContentOutcome::Aligned);
    assert!(matches!(
        MaterializationService::new(&run(&task, true), &invalid)
            .run()
            .await,
        Err(MaterializationError::LibraryInvariant(_))
    ));
    assert_eq!(invalid.state.lock().unwrap().effects, 0);
}

#[tokio::test]
async fn large_live_preparation_can_stop_and_still_rejects_foreign_binding() {
    let task = task();
    let mut live: Vec<_> = (1..=1024)
        .map(|id| row(&task, &id.to_string(), "fixture", FileStatus::Active))
        .collect();
    live[900] = row(&self::task(), "9999", "fixture", FileStatus::Active);
    let mut cancelled = Fake::new(live.clone(), vec![], ContentOutcome::Aligned);
    cancelled.cancel_after = Some(0);
    assert!(matches!(
        MaterializationService::new(&run(&task, false), &cancelled)
            .run()
            .await,
        Err(MaterializationError::Port(Fault::Cancelled))
    ));
    assert_eq!(cancelled.state.lock().unwrap().effects, 0);
    let invalid = Fake::new(live, vec![], ContentOutcome::Aligned);
    assert!(matches!(
        MaterializationService::new(&run(&task, false), &invalid)
            .run()
            .await,
        Err(MaterializationError::LibraryInvariant(_))
    ));
    assert_eq!(invalid.state.lock().unwrap().effects, 0);
}

#[tokio::test]
async fn failed_fact_cas_prevents_completion_even_after_content_lands() {
    for adopted in [false, true] {
        let task = task();
        let old = row(&task, "1", "old", FileStatus::Active);
        let mut p = params(&old);
        p.sha1 = Some(Sha1Hex::new(&hex_sha1(b"old")).unwrap());
        let old = DomainFile::rehydrate(p).unwrap();
        let mut next = item(if adopted { "2" } else { "1" }, "new");
        next.sha1 = Some(Sha1Hex::new(&hex_sha1(b"new")).unwrap());
        next.size_bytes += 1;
        let mut fake = Fake::new(
            vec![old.clone()],
            vec![next.clone()],
            ContentOutcome::Aligned,
        );
        fake.stale_commit = true;
        assert_eq!(
            MaterializationService::new(&run(&task, !adopted), &fake)
                .run()
                .await
                .unwrap(),
            MaterializationOutcome::Completed {
                watermark_eligible: false
            }
        );
        let state = fake.state.lock().unwrap();
        assert_eq!(state.stats.fs_errors, 1);
        assert_eq!(state.commits, 0);
        assert_eq!(state.rows[0].size_bytes(), old.size_bytes());
        assert_eq!(state.rows[0].file_id(), old.file_id());
        assert_eq!(state.effects, 1);
        assert_eq!(state.seen, vec![next.file_id]);
    }
}

#[tokio::test]
async fn category_change_cannot_move_write_or_reclassify_registered_content() {
    for status in [FileStatus::Active, FileStatus::Writing, FileStatus::Deleted] {
        let task = task();
        let old = row(&task, "1", "old", status);
        let mut next = item("1", "new");
        next.category = FileCategory::Nfo;
        next.remote_rel_path = "Movie.nfo".into();
        next.size_bytes = 10;
        let fake = Fake::new(vec![old.clone()], vec![next], ContentOutcome::Aligned);
        assert_eq!(
            MaterializationService::new(&run(&task, true), &fake)
                .run()
                .await
                .unwrap(),
            MaterializationOutcome::Completed {
                watermark_eligible: false
            }
        );
        let state = fake.state.lock().unwrap();
        assert_eq!(state.rows, vec![old]);
        assert_eq!(state.effects, 0);
        assert_eq!(state.commits, 0);
        assert_eq!(state.stats.fs_errors, 1);
        assert_eq!(state.seen, vec![FileId::new("1").unwrap()]);
    }
}

#[tokio::test]
async fn unchanged_metadata_verifies_once_and_preserves_unconfirmed_entries() {
    for sha1 in [Some(hex_sha1(b"old")), None] {
        for local in [
            LocalContent::Content(b"old".to_vec()),
            LocalContent::Content(b"bad".to_vec()),
            LocalContent::Absent,
            LocalContent::Unverified,
        ] {
            let task = task();
            let mut p = params(&row(&task, "1", "old", FileStatus::Active));
            p.category = FileCategory::Nfo;
            p.remote_rel_path = "Movie.nfo".into();
            p.local_rel_path = Some("Movie.nfo".into());
            p.size_bytes = 3;
            p.sha1 = sha1.as_deref().map(|s| Sha1Hex::new(s).unwrap());
            let old = DomainFile::rehydrate(p).unwrap();
            let item = StagedFile::new(
                "1",
                Some("old"),
                FileCategory::Nfo,
                "Movie.nfo",
                3,
                sha1.as_deref(),
                None,
            )
            .unwrap();
            let mut fake = Fake::new(vec![old.clone()], vec![item], ContentOutcome::Aligned);
            fake.metadata = Some(b"old".to_vec());
            fake.state
                .lock()
                .unwrap()
                .local
                .insert("Movie.nfo".into(), local.clone());
            let missing = matches!(local, LocalContent::Absent);
            let aligned = missing
                || (sha1.is_some() && matches!(&local, LocalContent::Content(b) if b == b"old"));
            assert_eq!(
                MaterializationService::new(&run(&task, true), &fake)
                    .run()
                    .await
                    .unwrap(),
                MaterializationOutcome::Completed {
                    watermark_eligible: aligned
                }
            );
            let state = fake.state.lock().unwrap();
            assert_eq!(state.reads, 1);
            assert_eq!(state.existence_checks, 0);
            assert_eq!(state.downloads, usize::from(missing));
            assert_eq!(state.effects, usize::from(missing));
            assert_eq!(state.commits, 0);
            if !missing {
                assert_eq!(state.rows, vec![old]);
                assert_eq!(state.local["Movie.nfo"], local);
            }
        }
    }
}

#[tokio::test]
async fn metadata_content_is_checked_before_every_local_effect() {
    for supplied in [b"bad".to_vec(), b"long".to_vec(), b"new".to_vec()] {
        for existing in [false, true] {
            let task = task();
            let mut p = params(&row(&task, "1", "old", FileStatus::Writing));
            p.category = FileCategory::Nfo;
            p.remote_rel_path = "Movie.nfo".into();
            p.local_rel_path = Some("Movie.nfo".into());
            p.size_bytes = 3;
            p.sha1 = Some(Sha1Hex::new(&hex_sha1(b"old")).unwrap());
            let old = DomainFile::rehydrate(p).unwrap();
            let item = StagedFile::new(
                "1",
                Some("new"),
                FileCategory::Nfo,
                "Movie.nfo",
                3,
                Some(&hex_sha1(b"new")),
                None,
            )
            .unwrap();
            let mut fake = Fake::new(
                if existing { vec![old.clone()] } else { vec![] },
                vec![item],
                ContentOutcome::Aligned,
            );
            fake.metadata = Some(supplied.clone());
            let valid = supplied == b"new";
            assert_eq!(
                MaterializationService::new(&run(&task, true), &fake)
                    .run()
                    .await
                    .unwrap(),
                MaterializationOutcome::Completed {
                    watermark_eligible: valid
                }
            );
            let state = fake.state.lock().unwrap();
            assert_eq!(state.effects, usize::from(valid));
            assert_eq!(state.stats.download_failures, u64::from(!valid));
            if existing && !valid {
                assert_eq!(state.rows[0], old);
            }
        }
    }
}

#[tokio::test]
async fn writing_old_bytes_settle_before_new_content_and_cas_loss_stops_effects() {
    for stale in [false, true] {
        let task = task();
        let old = row(&task, "1", "old", FileStatus::Writing);
        let run = run(&task, true);
        let mut fake = Fake::new(
            vec![old.clone()],
            vec![item("1", "new")],
            ContentOutcome::Aligned,
        );
        fake.stale_transition = stale;
        let Fingerprint::Strm(url) = fingerprint_for_row::<Fault>(&run.policy, &old).unwrap()
        else {
            unreachable!()
        };
        fake.state.lock().unwrap().local.insert(
            "Movie.strm".into(),
            LocalContent::Content(url.as_bytes().to_vec()),
        );
        assert_eq!(
            MaterializationService::new(&run, &fake)
                .run()
                .await
                .unwrap(),
            MaterializationOutcome::Completed {
                watermark_eligible: !stale
            }
        );
        let state = fake.state.lock().unwrap();
        assert_eq!(state.effects, usize::from(!stale));
        assert_eq!(state.stats.intents_converged, u64::from(!stale));
        assert_eq!(
            state.rows[0].status(),
            if stale {
                FileStatus::Writing
            } else {
                FileStatus::Active
            }
        );
        assert_eq!(
            state.rows[0].play_key().unwrap().as_str(),
            if stale { "old" } else { "new" }
        );
    }
}
