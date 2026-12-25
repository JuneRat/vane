//! Organizer executor with durable admission, cancellation and explicit recovery.
//! Every checkpoint commits before any network operation. Never replay an in-flight write.
use crate::{AccountDirectory, AccountInfo, App, PgAccountDirectory, organizer::CompleteScan};
use std::sync::{Arc, atomic::AtomicBool};
use uuid::Uuid;
use vane_cloud::enums::AccountStatus;
use vane_core::ids::AccountId;
use vane_db::{
    DbError, LockDomain, PgAdvisoryLockGuard,
    repos::{
        organizer as rules,
        organizer_executions::{self as repo, StoredExecution},
    },
};
use vane_organizer::{
    ExecutionJournal, ExecutionWorld, OrganizerError, OrganizerPlan,
    enums::OrganizerExecutionEnvironment as Environment,
};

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
    #[error("organizer execution is already complete")]
    DispositionIneligible,
    #[error("organizer execution binding or roots changed")]
    BindingChanged,
    #[error("organizer execution scan failed or was incomplete")]
    Scan,
    #[error(transparent)]
    Domain(#[from] OrganizerError),
    #[error(transparent)]
    Database(#[from] DbError),
}
type Result<T> = std::result::Result<T, ExecutionError>;

use vane_organizer::enums::OrganizerExecutionStatus as Status;

mod admission;
mod priority;
pub(crate) use priority::ActiveAccounts;
mod runtime;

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

async fn checked_binding(
    app: &App,
    plan: &OrganizerPlan,
    roots: Option<crate::organizer::Paths>,
) -> Result<(AccountInfo, String)> {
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
    if !rule.runnable() || !rule.matches_plan(plan)? {
        return Err(ExecutionError::BindingChanged);
    }
    let account = AccountId::from_uuid(
        Uuid::parse_str(&b.account_id).map_err(|_| ExecutionError::BindingChanged)?,
    );
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(account)
        .await
        .map_err(|_| ExecutionError::BindingChanged)?;
    if info.status() != AccountStatus::Active
        || app
            .provider(info.driver_kind().as_str())
            .organizer
            .is_none()
    {
        return Err(ExecutionError::BindingChanged);
    }
    let rule = rule.plan_target(plan)?;
    let target_path = rule.params().target_dir_path.clone();
    let Some(paths) = roots else {
        return Ok((info, target_path));
    };
    let rule = match b.manual_source_path.as_deref() {
        Some(path) if !plan.snapshot().config.rename_only => {
            rule.with_source(&b.source_dir_id, path)?
        }
        _ => rule,
    };
    crate::organizer_workflow::check_execution_roots(app, &rule, paths, &plan.snapshot().entries)
        .await
        .map_err(|_| ExecutionError::BindingChanged)?;
    Ok((info, target_path))
}

async fn world(
    app: &App,
    info: &AccountInfo,
    plan: &OrganizerPlan,
    journal: Option<&ExecutionJournal>,
    after: bool,
    reads: &crate::organizer::Reads,
) -> Result<ExecutionWorld> {
    let mut scan =
        CompleteScan::with_reads(app, info, Some(reads)).map_err(|_| ExecutionError::Scan)?;
    scan.world(plan, journal, after)
        .await
        .map_err(|error| match error {
            vane_organizer::ObservationWorldError::BindingChanged => ExecutionError::BindingChanged,
            vane_organizer::ObservationWorldError::Scan(_) => ExecutionError::Scan,
            vane_organizer::ObservationWorldError::Domain(error) => ExecutionError::Domain(error),
        })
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
    let reservation = prepare(
        app,
        preview,
        plan_hash,
        selected,
        Environment::Offline,
        false,
    )
    .await?;
    reservation.release().await
}

/// Error type used by the test-only offline harness.
#[cfg(feature = "test-hooks")]
pub type OfflineExecutionError = ExecutionError;

pub struct ExecutionReservation {
    prechecked: bool,
    _priority: priority::Priority,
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
            self.prechecked,
            &cancel,
            #[cfg(feature = "test-hooks")]
            self.admission_gate.as_ref(),
        )
        .await;
        let stored = self.release().await?;
        outcome?;
        if stored.environment == Environment::Open115
            && stored.journal.snapshot().status == Status::Completed
        {
            // Both the completion transaction and the task locks are settled.
            app.wake_library();
            let moved_files = stored
                .journal
                .commands()
                .iter()
                .filter(|cmd| matches!(cmd, vane_organizer::ExecutionCommand::MoveFile { .. }))
                .count();
            let created_folders = stored
                .journal
                .commands()
                .iter()
                .filter(|cmd| {
                    matches!(
                        cmd,
                        vane_organizer::ExecutionCommand::CreateDirectory {
                            parent_step: None,
                            ..
                        }
                    )
                })
                .count();
            let target_folders = if stored.plan.snapshot().config.append_folder.is_some() {
                1
            } else if stored.plan.snapshot().config.merge_existing_folders {
                let selected: std::collections::HashSet<&str> = stored
                    .journal
                    .snapshot()
                    .selected_item_ids
                    .iter()
                    .map(String::as_str)
                    .collect();
                stored
                    .plan
                    .items()
                    .iter()
                    .filter(|item| selected.contains(item.item_id()))
                    .filter_map(|item| item.folder_name())
                    .collect::<std::collections::HashSet<_>>()
                    .len()
            } else {
                created_folders
            };
            if let Ok(execution_id) = Uuid::parse_str(&stored.journal.snapshot().execution_id) {
                app.notify_organizer_completed(vane_alerts::OrganizerCompletedNotice {
                    execution_id,
                    moved_files,
                    target_folders,
                });
            }
        }
        Ok(stored)
    }
}

pub(crate) async fn write_enabled(app: &App) -> vane_db::error::Result<bool> {
    Ok(vane_db::repos::settings::organizer_write(&app.pool)
        .await?
        .1)
}

async fn live(app: &App) -> Result<()> {
    vane_db::repos::recovery::require(&app.pool).await?;
    if !write_enabled(app).await? {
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
    prepare(
        app,
        preview,
        plan_hash,
        selected,
        Environment::Open115,
        false,
    )
    .await
}

fn prepared(
    prechecked: bool,
    value: vane_organizer::PreparedExecution<admission::Lease>,
) -> ExecutionReservation {
    let (execution, lease, cancel_requested) = value.into_parts();
    ExecutionReservation {
        prechecked,
        stored: StoredExecution {
            journal: execution.journal().clone(),
            revision: execution.revision(),
            plan: execution.plan().clone(),
            environment: execution.environment(),
            cancel_requested,
        },
        _priority: lease.priority,
        rule_guard: lease.rule_guard,
        roots_guard: lease.roots_guard,
        task_guards: lease.task_guards,
        #[cfg(feature = "test-hooks")]
        admission_gate: None,
    }
}
pub(crate) async fn prepare(
    app: &App,
    preview: Uuid,
    plan_hash: &str,
    selected: Vec<String>,
    environment: Environment,
    automatic: bool,
) -> Result<ExecutionReservation> {
    let adapter = admission::Store(app, automatic.then_some(preview));
    vane_organizer::ExecutionAdmissionService::new(&adapter, &adapter)
        .prepare(preview, plan_hash, selected, environment)
        .await
        .map(|value| prepared(true, value))
        .map_err(admission::error)
}

/// Explicit operator action. Never automatically restart cloud writes at boot.
pub async fn reserve_resume_live(app: &App, id: Uuid) -> Result<ExecutionReservation> {
    reserve_resume(app, id, Environment::Open115, true).await
}
async fn reserve_resume(
    app: &App,
    id: Uuid,
    environment: Environment,
    explicit: bool,
) -> Result<ExecutionReservation> {
    let adapter = admission::Store(app, None);
    vane_organizer::ExecutionAdmissionService::new(&adapter, &adapter)
        .resume(id, environment, explicit)
        .await
        .map(|value| prepared(false, value))
        .map_err(admission::error)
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
async fn run(
    app: &App,
    stored: &mut StoredExecution,
    prechecked: bool,
    cancel: &AtomicBool,
    #[cfg(feature = "test-hooks")] admission_gate: Option<&(
        Arc<tokio::sync::Notify>,
        Arc<tokio::sync::Notify>,
    )>,
) -> Result<()> {
    let runtime = runtime::Runtime {
        stats: Default::default(),
        prechecked,
        reads: crate::organizer::Reads::new(
            stored
                .plan
                .snapshot()
                .binding
                .as_ref()
                .ok_or(ExecutionError::BindingChanged)?,
        ),
        app,
        #[cfg(feature = "test-hooks")]
        admission_gate,
    };
    let mut execution = vane_organizer::ExecutionRun::new(
        stored.plan.clone(),
        stored.journal.clone(),
        stored.environment,
        stored.revision,
    )?;
    let start = std::time::Instant::now();
    let run = execution.id();
    let count = execution.journal().commands().len();
    tracing::info!(%run,count,"organizer execution started");
    let service = vane_organizer::ExecutionService::new(&runtime, &runtime, &runtime);
    let (outcome, wire) = vane_cloud::traffic::measure(service.run(&mut execution, cancel)).await;
    runtime.report(&execution, wire, start.elapsed(), outcome.is_err());
    stored.journal = execution.journal().clone();
    stored.revision = execution.revision();
    outcome.map_err(|error| match error {
        vane_organizer::ExecutionServiceError::Storage(error) => ExecutionError::Database(error),
        vane_organizer::ExecutionServiceError::Domain(error) => ExecutionError::Domain(error),
    })
}

#[cfg(feature = "test-hooks")]
pub fn hold_priority_for_test(app: &App, account: AccountId) -> impl Drop + use<> {
    app.organizing.enter(account.as_uuid())
}
