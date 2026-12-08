//! KEEP executor with durable admission, cancellation and explicit recovery.
//! Every checkpoint commits before any network operation. Never replay an in-flight write.
use crate::{
    AccountDirectory, AccountInfo, App, OrchestrationError, PgAccountDirectory,
    organizer::CompleteScan,
};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;
use vane_core::{
    enums::AccountStatus, enums::DriverKind, enums::QuotaClass, ids::AccountId, ids::FileId,
};
use vane_db::{
    DbError, LockDomain, PgAdvisoryLockGuard,
    repos::{
        organizer as rules,
        organizer_executions::{self as repo, StoredExecution},
    },
};
use vane_drivers::{DriverError, ErrorKind, FileEntry, open115::organizer_write::OrganizerWrite};
use vane_organizer::{
    ExecutionCommand, ExecutionFact, ExecutionJournal, ExecutionWorld, OrganizerError,
    OrganizerPlan, enums::OrganizerExecutionEnvironment as Environment,
    enums::OrganizerExecutionStatus as Status, enums::OrganizerStepStatus,
};
use vane_sync::Channel;

#[derive(Debug, thiserror::Error)]
pub enum ExecutionError {
    #[error("offline execution requires numeric loopback provider bases")]
    LiveProvider,
    #[error("organizer cloud writes are disabled")]
    WriteDisabled,
    #[error("execution belongs to a different provider environment")]
    EnvironmentChanged,
    #[error("organizer rule or root registry is busy")]
    Busy,
    #[error("organizer execution or preview was not found")]
    NotFound,
    #[error("organizer preview has already been consumed")]
    AlreadyStarted,
    #[error("organizer execution has been explicitly closed")]
    Disposed,
    #[error("organizer execution revision changed")]
    RevisionChanged,
    #[error("organizer execution has unresolved writes or is complete")]
    DispositionIneligible,
    #[error("organizer execution binding or roots changed")]
    BindingChanged,
    #[error("organizer execution scan failed or was incomplete")]
    Scan,
    #[error(transparent)]
    Review(#[from] vane_organizer::ReviewServiceError),
    #[error(transparent)]
    Domain(#[from] OrganizerError),
    #[error(transparent)]
    Database(#[from] DbError),
}
type Result<T> = std::result::Result<T, ExecutionError>;

mod operator_review;
pub use operator_review::{abandon_reviewed, inspect_unknown};

#[cfg(feature = "test-hooks")]
fn offline(app: &App) -> Result<()> {
    if !app.open115.has_loopback_test_bases() {
        return Err(ExecutionError::LiveProvider);
    }
    Ok(())
}
async fn locks(app: &App, rule: Uuid) -> Result<(PgAdvisoryLockGuard, PgAdvisoryLockGuard)> {
    let rule = app
        .locks
        .try_acquire(LockDomain::Organizer, rule)
        .await?
        .ok_or(ExecutionError::Busy)?;
    let roots = app
        .locks
        .try_acquire(LockDomain::SyncRoots, Uuid::nil())
        .await?
        .ok_or(ExecutionError::Busy)?;
    Ok((rule, roots))
}

async fn claim_locks(app: &App, tasks: &[Uuid]) -> Result<Vec<PgAdvisoryLockGuard>> {
    let mut guards = Vec::with_capacity(tasks.len());
    for task in tasks {
        guards.push(
            app.locks
                .try_acquire(LockDomain::SyncTask, *task)
                .await?
                .ok_or(ExecutionError::Busy)?,
        );
    }
    Ok(guards)
}

async fn binding(app: &App, plan: &OrganizerPlan) -> Result<AccountInfo> {
    checked_binding(app, plan, true).await
}
async fn checked_binding(
    app: &App,
    plan: &OrganizerPlan,
    require_runnable: bool,
) -> Result<AccountInfo> {
    let b = plan
        .snapshot()
        .binding
        .as_ref()
        .ok_or(ExecutionError::BindingChanged)?;
    let id = Uuid::parse_str(&b.rule_id).map_err(|_| ExecutionError::BindingChanged)?;
    let rule = rules::get(&app.pool, id)
        .await?
        .ok_or(ExecutionError::BindingChanged)?
        .rule()?;
    if (require_runnable && !rule.runnable()) || rule.binding()? != *b {
        return Err(ExecutionError::BindingChanged);
    }
    let account = AccountId::from_uuid(
        Uuid::parse_str(&b.account_id).map_err(|_| ExecutionError::BindingChanged)?,
    );
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(account)
        .await
        .map_err(|_| ExecutionError::BindingChanged)?;
    if info.status() != AccountStatus::Active || info.driver_kind() != DriverKind::Open115 {
        return Err(ExecutionError::BindingChanged);
    }
    crate::admin::check_execution_roots(app, &rule)
        .await
        .map_err(|_| ExecutionError::BindingChanged)?;
    Ok(info)
}
pub(crate) fn fact(e: FileEntry) -> Result<(String, ExecutionFact)> {
    Ok((
        e.file_id.to_string(),
        ExecutionFact {
            parent_id: e.parent_id.to_string(),
            name: e.name,
            is_dir: e.is_dir,
            size_bytes: e.size_bytes.to_string(),
            sha1: e.sha1.map(|s| s.to_string()),
            mtime: e
                .mtime
                .map(|t| t.format(&time::format_description::well_known::Rfc3339))
                .transpose()
                .map_err(|_| ExecutionError::Scan)?,
        },
    ))
}
/// Follow known directories only after observing their exact identity at their
/// expected parent. Existing archive subtrees are intentionally not traversed.
async fn world(
    app: &App,
    info: &AccountInfo,
    plan: &OrganizerPlan,
    journal: Option<&ExecutionJournal>,
    after: bool,
) -> Result<ExecutionWorld> {
    let b = plan
        .snapshot()
        .binding
        .as_ref()
        .ok_or(ExecutionError::BindingChanged)?;
    let expected = match journal {
        Some(j) => j.expected(after)?,
        None => plan
            .snapshot()
            .entries
            .iter()
            .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
            .collect(),
    };
    let inbox_dirs: BTreeSet<_> = plan
        .snapshot()
        .entries
        .iter()
        .filter(|e| e.is_dir)
        .map(|e| e.file_id.as_str())
        .collect();
    let owned_dirs: BTreeSet<_> = journal
        .into_iter()
        .flat_map(|j| {
            j.snapshot()
                .steps
                .iter()
                .filter_map(|s| s.created_id.as_deref())
        })
        .collect();
    let mut scan = CompleteScan::new(app, info).map_err(|_| ExecutionError::Scan)?;
    let mut queue = VecDeque::from([b.source_dir_id.clone(), b.target_dir_id.clone()]);
    let mut actual = ExecutionWorld::new();
    while let Some(parent) = queue.pop_front() {
        let id = FileId::new(&parent).map_err(|_| ExecutionError::BindingChanged)?;
        let rows = scan.list(&id).await.map_err(|_| ExecutionError::Scan)?;
        for entry in rows {
            let (id, f) = fact(entry)?;
            if id == b.source_dir_id || id == b.target_dir_id {
                return Err(ExecutionError::Scan);
            }
            if f.is_dir
                && (parent != b.target_dir_id
                    || inbox_dirs.contains(id.as_str())
                    || owned_dirs.contains(id.as_str()))
            {
                let known = expected
                    .get(&id)
                    .ok_or(OrganizerError::ExecutionFactsChanged)?;
                if !known.is_dir || known.name != f.name || known.parent_id != f.parent_id {
                    return Err(OrganizerError::ExecutionFactsChanged.into());
                }
                queue.push_back(id.clone());
            }
            if actual.insert(id, f).is_some() {
                return Err(ExecutionError::Scan);
            }
        }
    }
    Ok(actual)
}

/// Consume one saved preview after validating its entire current world.
#[cfg(feature = "test-hooks")]
pub async fn prepare_offline(
    app: &App,
    preview: Uuid,
    plan_hash: &str,
    selected: Vec<String>,
) -> Result<StoredExecution> {
    offline(app)?;
    let reservation = prepare(app, preview, plan_hash, selected, Environment::Offline).await?;
    reservation.release().await
}

/// Compatibility name for the test-only offline harness.
#[cfg(feature = "test-hooks")]
pub type OfflineExecutionError = ExecutionError;

pub struct ExecutionReservation {
    stored: StoredExecution,
    rule_guard: PgAdvisoryLockGuard,
    roots_guard: PgAdvisoryLockGuard,
    task_guards: Vec<PgAdvisoryLockGuard>,
    #[cfg(feature = "test-hooks")]
    admission_gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
}
impl ExecutionReservation {
    /// Suspend after quota admission, before the final cancellation check.
    #[cfg(feature = "test-hooks")]
    pub fn with_admission_gate(
        mut self,
        entered: Arc<tokio::sync::Notify>,
        resume: Arc<tokio::sync::Notify>,
    ) -> Self {
        self.admission_gate = Some((entered, resume));
        self
    }
    pub fn stored(&self) -> &StoredExecution {
        &self.stored
    }
    pub async fn release(self) -> Result<StoredExecution> {
        for guard in self.task_guards {
            guard.unlock().await?;
        }
        self.roots_guard.unlock().await?;
        self.rule_guard.unlock().await?;
        Ok(self.stored)
    }
    /// Own both admission locks before returning HTTP 202 or spawning work.
    pub async fn execute(mut self, app: &App, cancel: Arc<AtomicBool>) -> Result<StoredExecution> {
        let outcome = run(
            app,
            &mut self.stored,
            &cancel,
            #[cfg(feature = "test-hooks")]
            self.admission_gate.as_ref(),
        )
        .await;
        let stored = self.release().await?;
        outcome?;
        Ok(stored)
    }
}

async fn live(app: &App) -> Result<()> {
    vane_db::repos::recovery::require(&app.pool).await?;
    if !app.cfg().organizer_write_enabled {
        return Err(ExecutionError::WriteDisabled);
    }
    Ok(())
}

pub async fn prepare_live(
    app: &App,
    preview: Uuid,
    plan_hash: &str,
    selected: Vec<String>,
) -> Result<ExecutionReservation> {
    live(app).await?;
    prepare(app, preview, plan_hash, selected, Environment::Open115).await
}

async fn prepare(
    app: &App,
    preview: Uuid,
    plan_hash: &str,
    selected: Vec<String>,
    environment: Environment,
) -> Result<ExecutionReservation> {
    let (rule, plan) = rules::get_plan(&app.pool, preview)
        .await?
        .ok_or(ExecutionError::NotFound)?;
    if plan.hash() != plan_hash {
        return Err(OrganizerError::HashMismatch.into());
    }
    ExecutionJournal::validate_selection(&plan, &selected)?;
    let (rule_guard, roots_guard) = locks(app, rule).await?;
    let outcome = async {
        if repo::for_preview(&app.pool, preview).await?.is_some() {
            return Err(ExecutionError::AlreadyStarted);
        }
        let claims = if environment == Environment::Open115 {
            repo::affected_tasks(&app.pool, rule).await?
        } else {
            Vec::new()
        };
        let task_guards = claim_locks(app, &claims).await?;
        let info = binding(app, &plan).await?;
        let actual = world(app, &info, &plan, None, false).await?;
        binding(app, &plan).await?;
        if environment == Environment::Open115 {
            live(app).await?;
        }
        let journal = ExecutionJournal::new(
            Uuid::now_v7().to_string(),
            preview.to_string(),
            &plan,
            selected,
            actual,
        )?;
        repo::insert_bounded(
            &app.pool,
            &plan,
            &journal,
            environment,
            &claims,
            app.operator
                .startup()
                .resources
                .params()
                .organizer_unfinished,
        )
        .await?;
        Ok((
            StoredExecution {
                journal,
                revision: 0,
                plan,
                environment,
                cancel_requested: false,
            },
            task_guards,
        ))
    }
    .await;
    match outcome {
        Ok((stored, task_guards)) => Ok(ExecutionReservation {
            stored,
            task_guards,
            rule_guard,
            roots_guard,
            #[cfg(feature = "test-hooks")]
            admission_gate: None,
        }),
        Err(error) => {
            roots_guard.unlock().await?;
            rule_guard.unlock().await?;
            Err(error)
        }
    }
}

/// Explicit operator action. Never automatically restart cloud writes at boot.
pub async fn reserve_resume_live(app: &App, id: Uuid) -> Result<ExecutionReservation> {
    live(app).await?;
    reserve_resume(app, id, Environment::Open115, true).await
}
async fn reserve_resume(
    app: &App,
    id: Uuid,
    environment: Environment,
    explicit: bool,
) -> Result<ExecutionReservation> {
    let stored = repo::get(&app.pool, id)
        .await?
        .ok_or(ExecutionError::NotFound)?;
    let rule = Uuid::parse_str(&stored.journal.snapshot().rule_id)
        .map_err(|_| ExecutionError::BindingChanged)?;
    let (rule_guard, roots_guard) = locks(app, rule).await?;
    let outcome = async {
        let mut stored = repo::get(&app.pool, id)
            .await?
            .ok_or(ExecutionError::NotFound)?;
        if vane_db::repos::organizer_dispositions::get(&app.pool, id)
            .await?
            .is_some()
        {
            return Err(ExecutionError::Disposed);
        }
        if stored.environment != environment {
            return Err(ExecutionError::EnvironmentChanged);
        }
        if matches!(
            stored.journal.snapshot().status,
            Status::Completed | Status::Failed
        ) {
            return Err(ExecutionError::AlreadyStarted);
        }
        let current = rules::get(&app.pool, rule)
            .await?
            .ok_or(ExecutionError::BindingChanged)?
            .rule()?;
        if !current.runnable() {
            return Err(ExecutionError::BindingChanged);
        }
        let claims = repo::claims(&app.pool, id).await?;
        let task_guards = claim_locks(app, &claims).await?;
        if explicit {
            repo::request_resume(&app.pool, id).await?;
            stored.cancel_requested = false;
        }
        Ok((stored, task_guards))
    }
    .await;
    match outcome {
        Ok((stored, task_guards)) => Ok(ExecutionReservation {
            stored,
            task_guards,
            rule_guard,
            roots_guard,
            #[cfg(feature = "test-hooks")]
            admission_gate: None,
        }),
        Err(error) => {
            roots_guard.unlock().await?;
            rule_guard.unlock().await?;
            Err(error)
        }
    }
}
/// Local operator disposition; it never enables or sends cloud writes.
pub async fn abandon_remaining(
    app: &App,
    id: Uuid,
    revision: i64,
    hash: &str,
) -> Result<vane_organizer::ExecutionDisposition> {
    let stored = repo::get(&app.pool, id)
        .await?
        .ok_or(ExecutionError::NotFound)?;
    let rule = Uuid::parse_str(&stored.journal.snapshot().rule_id)
        .map_err(|_| ExecutionError::BindingChanged)?;
    let (rule_guard, roots_guard) = locks(app, rule).await?;
    let outcome = async {
        let claims = repo::claims(&app.pool, id).await?;
        let guards = claim_locks(app, &claims).await?;
        let result = vane_db::repos::organizer_dispositions::close(&app.pool, id, revision, hash)
            .await
            .map_err(|error| match error {
                vane_db::repos::organizer_dispositions::CloseError::Missing => {
                    ExecutionError::NotFound
                }
                vane_db::repos::organizer_dispositions::CloseError::Changed => {
                    ExecutionError::RevisionChanged
                }
                vane_db::repos::organizer_dispositions::CloseError::Ineligible => {
                    ExecutionError::DispositionIneligible
                }
                vane_db::repos::organizer_dispositions::CloseError::Database(error) => {
                    ExecutionError::Database(error)
                }
            });
        for guard in guards {
            guard.unlock().await?;
        }
        result
    }
    .await;
    roots_guard.unlock().await?;
    rule_guard.unlock().await?;
    outcome
}
async fn checkpoint(app: &App, stored: &mut StoredExecution) -> Result<()> {
    stored.revision = repo::checkpoint(
        &app.pool,
        &stored.plan,
        &stored.journal,
        stored.revision,
        &crate::library::revision(app),
    )
    .await?;
    Ok(())
}
async fn review(app: &App, stored: &mut StoredExecution, code: &'static str) -> Result<()> {
    stored.journal.stop(Status::NeedsReview, code)?;
    checkpoint(app, stored).await
}
fn request(j: &ExecutionJournal) -> Result<OrganizerWrite> {
    let file = |id: &str| FileId::new(id).map_err(|_| ExecutionError::BindingChanged);
    Ok(match j.current().ok_or(ExecutionError::NotFound)? {
        ExecutionCommand::CreateDirectory { parent_id, name } => OrganizerWrite::CreateDirectory {
            parent: file(parent_id)?,
            name: name.clone(),
        },
        ExecutionCommand::MoveFile {
            file_id,
            directory_step,
        } => OrganizerWrite::MoveFile {
            id: file(file_id)?,
            parent: file(j.directory_id(*directory_step)?)?,
        },
        ExecutionCommand::RenameFile { file_id, name, .. } => OrganizerWrite::RenameFile {
            id: file(file_id)?,
            name: name.clone(),
        },
    })
}
async fn checked_world(
    app: &App,
    stored: &mut StoredExecution,
    after: bool,
) -> Result<Option<(AccountInfo, ExecutionWorld)>> {
    let info = match binding(app, &stored.plan).await {
        Ok(info) => info,
        Err(_) => {
            review(app, stored, "root_changed").await?;
            return Ok(None);
        }
    };
    let actual = match world(app, &info, &stored.plan, Some(&stored.journal), after).await {
        Ok(actual) => actual,
        Err(ExecutionError::Domain(OrganizerError::ExecutionFactsChanged)) => {
            review(app, stored, "facts_changed").await?;
            return Ok(None);
        }
        Err(_) => {
            review(app, stored, "read_failed").await?;
            return Ok(None);
        }
    };
    if binding(app, &stored.plan).await.is_err() {
        review(app, stored, "root_changed").await?;
        return Ok(None);
    }
    Ok(Some((info, actual)))
}

/// Explicit resume. Cancellation is observed between writes; a running request
/// always finishes its verification/checkpoint before cancellation takes effect.
/// Dropping this future simulates a crash and leaves any dispatch in-flight.
#[cfg(feature = "test-hooks")]
pub async fn resume_offline(
    app: &App,
    id: Uuid,
    cancel: Arc<AtomicBool>,
) -> Result<StoredExecution> {
    offline(app)?;
    let stored = repo::get(&app.pool, id)
        .await?
        .ok_or(ExecutionError::NotFound)?;
    if stored.environment != Environment::Offline {
        return Err(ExecutionError::EnvironmentChanged);
    }
    if matches!(
        stored.journal.snapshot().status,
        Status::Completed | Status::Failed
    ) {
        return Ok(stored);
    }
    reserve_resume(app, id, Environment::Offline, false)
        .await?
        .execute(app, cancel)
        .await
}
async fn stop_requested(app: &App, stored: &StoredExecution, cancel: &AtomicBool) -> Result<bool> {
    let id = Uuid::parse_str(&stored.journal.snapshot().execution_id)
        .map_err(|_| ExecutionError::BindingChanged)?;
    Ok(cancel.load(Ordering::Acquire) || repo::cancel_requested(&app.pool, id).await?)
}
async fn run(
    app: &App,
    stored: &mut StoredExecution,
    cancel: &AtomicBool,
    #[cfg(feature = "test-hooks")] admission_gate: Option<&(
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
    )>,
) -> Result<()> {
    if matches!(
        stored.journal.snapshot().status,
        Status::Completed | Status::Failed
    ) {
        return Ok(());
    }
    if let Some(i) = stored.journal.current_index()
        && stored.journal.snapshot().steps[i].status == OrganizerStepStatus::InFlight
    {
        if matches!(
            stored.journal.current(),
            Some(ExecutionCommand::CreateDirectory { .. })
        ) && stored.journal.snapshot().steps[i].created_id.is_none()
        {
            review(app, stored, "uncertain_write").await?;
            return Ok(());
        }
        let Some((_, actual)) = checked_world(app, stored, true).await? else {
            return Ok(());
        };
        if stored.journal.observe_after(&actual).is_err() {
            review(app, stored, "uncertain_write").await?;
            return Ok(());
        }
        checkpoint(app, stored).await?;
        if stored.journal.snapshot().status == Status::Completed {
            return Ok(());
        }
    }
    let Some((_, actual)) = checked_world(app, stored, false).await? else {
        return Ok(());
    };
    if stored.journal.start(&actual).is_err() {
        review(app, stored, "facts_changed").await?;
        return Ok(());
    }
    checkpoint(app, stored).await?;
    loop {
        if stop_requested(app, stored, cancel).await? {
            stored.journal.stop(Status::Cancelled, "admission_denied")?;
            checkpoint(app, stored).await?;
            return Ok(());
        }
        let Some((info, before)) = checked_world(app, stored, false).await? else {
            return Ok(());
        };
        if stored.journal.check_before(&before).is_err() {
            review(app, stored, "facts_changed").await?;
            return Ok(());
        }
        // Recheck cancellation after any quota/read wait.
        if stop_requested(app, stored, cancel).await? {
            continue;
        }
        if stored.environment == Environment::Open115 && live(app).await.is_err() {
            review(app, stored, "admission_denied").await?;
            return Ok(());
        }
        let request = request(&stored.journal)?;
        stored.journal.dispatch()?;
        checkpoint(app, stored).await?;
        let driver = Arc::clone(&app.open115);
        let id = Uuid::parse_str(&stored.journal.snapshot().execution_id)
            .map_err(|_| ExecutionError::BindingChanged)?;
        let environment = stored.environment;
        let locally_declined = AtomicBool::new(false);
        let declined = &locally_declined;
        let result = app
            .upstream
            .mutate(
                &info,
                Channel::List,
                QuotaClass::Incremental,
                Duration::from_secs(30),
                Duration::from_secs(30),
                move |creds| {
                    let driver = Arc::clone(&driver);
                    let request = request.clone();
                    async move {
                        driver
                            .organizer_write_checked(&creds, &request, || async {
                                #[cfg(feature = "test-hooks")]
                                if let Some((entered, resume)) = admission_gate {
                                    entered.notify_one();
                                    resume.notified().await;
                                }
                                // Admission may have waited for quota or refreshed credentials.
                                // A locally declined attempt is provably not an upstream write.
                                let cancelled =
                                    repo::cancel_requested(&app.pool, id).await.map_err(|_| {
                                        DriverError::Transport(
                                            "organizer admission check failed".into(),
                                        )
                                    })?;
                                if cancelled
                                    || cancel.load(Ordering::Acquire)
                                    || (environment == Environment::Open115
                                        && !app.cfg().organizer_write_enabled)
                                {
                                    declined.store(true, Ordering::Release);
                                    // Do not report a successful upstream response to the governor.
                                    return Err(DriverError::Transport(
                                        "organizer dispatch declined locally".into(),
                                    ));
                                }
                                Ok(())
                            })
                            .await
                    }
                },
            )
            .await;
        match result {
            Err(OrchestrationError::AdmissionDenied) => {
                let Some((_, actual)) = checked_world(app, stored, false).await? else {
                    return Ok(());
                };
                let cancelled = stop_requested(app, stored, cancel).await?;
                if stored.journal.not_sent(&actual, cancelled).is_err() {
                    review(app, stored, "facts_changed").await?;
                } else {
                    checkpoint(app, stored).await?;
                }
                return Ok(());
            }
            Err(_) if locally_declined.load(Ordering::Acquire) => {
                let Some((_, actual)) = checked_world(app, stored, false).await? else {
                    return Ok(());
                };
                let cancelled = stop_requested(app, stored, cancel).await?;
                if stored.journal.not_sent(&actual, cancelled).is_err() {
                    review(app, stored, "facts_changed").await?;
                } else {
                    checkpoint(app, stored).await?;
                }
                return Ok(());
            }
            Ok(receipt) => {
                if stored
                    .journal
                    .receipt(receipt.created_id.map(|id| id.to_string()))
                    .is_err()
                {
                    review(app, stored, "uncertain_write").await?;
                    return Ok(());
                }
                checkpoint(app, stored).await?;
                let Some((_, actual)) = checked_world(app, stored, true).await? else {
                    return Ok(());
                };
                if stored.journal.observe_after(&actual).is_err() {
                    review(app, stored, "facts_changed").await?;
                    return Ok(());
                }
                checkpoint(app, stored).await?;
            }
            Err(error) => {
                if matches!(
                    error,
                    OrchestrationError::Driver(DriverError::Upstream {
                        kind: ErrorKind::RateLimited,
                        ..
                    })
                ) {
                    stored.journal.rate_limited()?;
                    checkpoint(app, stored).await?;
                    return Ok(());
                }
                let definitive = matches!(
                    error,
                    OrchestrationError::Driver(DriverError::Upstream {
                        kind: ErrorKind::Permanent
                            | ErrorKind::RateLimited
                            | ErrorKind::AuthExpired
                            | ErrorKind::AppMisconfigured,
                        ..
                    })
                );
                if definitive {
                    let limited = matches!(
                        error,
                        OrchestrationError::Driver(DriverError::Upstream {
                            kind: ErrorKind::RateLimited,
                            ..
                        })
                    );
                    let Some((_, actual)) = checked_world(app, stored, false).await? else {
                        return Ok(());
                    };
                    if stored.journal.refused(&actual, limited).is_ok() {
                        checkpoint(app, stored).await?;
                        return Ok(());
                    }
                }
                review(app, stored, "uncertain_write").await?;
                return Ok(());
            }
        }
        if stored.journal.snapshot().status == Status::Completed {
            return Ok(());
        }
    }
}
