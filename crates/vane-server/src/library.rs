//! Composition adapters: shared cloud access, existing safe materializer and durable work.
use crate::{AccountDirectory, AccountInfo, App, PgAccountDirectory};
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use uuid::Uuid;
use vane_cloud::enums::AccountStatus;
use vane_core::{
    enums::QuotaClass,
    ids::{AccountId, FileId, SyncRunId},
};
use vane_db::{
    LockDomain,
    repos::{library_requests as repo, sync_runs},
};
use vane_library::dispatch::{self as workflow, Completion, Materializer, VerificationError};
use vane_library::{Error, Issue, Origin, Request, Store, Target};
use vane_library_adapter::{AdapterError, Channel, PathRequestAdmission};

pub(crate) fn revision(app: &App) -> String {
    app.engine.library_revision()
}
pub(crate) struct CloudReader<'a> {
    app: &'a App,
    info: AccountInfo,
}
impl<'a> CloudReader<'a> {
    pub(crate) fn driver_kind(&self) -> vane_core::enums::DriverKind {
        self.info.driver_kind()
    }
    pub(crate) async fn new(app: &'a App, account: Uuid) -> Result<Self, vane_cloud::Error> {
        let info = PgAccountDirectory::new(app.pool.clone())
            .info(AccountId::from_uuid(account))
            .await
            .map_err(|_| vane_cloud::Error::Unavailable)?;
        if info.status() != AccountStatus::Active {
            return Err(vane_cloud::Error::Unavailable);
        }
        Ok(Self { app, info })
    }
}

/// A refused or undecodable ancestor response cannot verify this fixed target.
/// Review preserves the request and coverage gap without certifying Missing.
fn directory_verification_error(error: vane_cloud::token::OrchestrationError) -> vane_cloud::Error {
    use vane_cloud::driver::{DriverError, ErrorKind};
    use vane_cloud::token::OrchestrationError;

    match error {
        OrchestrationError::Driver(
            DriverError::Upstream {
                kind: ErrorKind::Permanent,
                ..
            }
            | DriverError::Protocol(_),
        ) => vane_cloud::Error::Incomplete,
        _ => vane_cloud::Error::Unavailable,
    }
}
#[async_trait::async_trait]
impl vane_cloud::DirectoryReader for CloudReader<'_> {
    async fn ancestors(&self, id: &str) -> Result<Vec<vane_cloud::Node>, vane_cloud::Error> {
        // The provider root has no parent endpoint; its identity is intrinsic.
        if id == "0" {
            return Ok(vec![vane_cloud::Node {
                id: "0".into(),
                name: String::new(),
            }]);
        }
        let driver = self
            .app
            .drivers
            .get(self.info.driver_kind())
            .ok_or(vane_cloud::Error::Unavailable)?;
        let id = FileId::new(id).map_err(|_| vane_cloud::Error::Incomplete)?;
        let nodes = self
            .app
            .upstream
            .call(
                &self.info,
                Channel::List,
                QuotaClass::Incremental,
                Duration::from_secs(3),
                Duration::from_secs(15),
                |credentials| {
                    let driver = driver.clone();
                    let id = id.clone();
                    async move { driver.dir_ancestors(&credentials, &id).await }
                },
            )
            .await
            .map_err(directory_verification_error)?;
        Ok(nodes
            .into_iter()
            .map(|n| vane_cloud::Node {
                id: n.cid,
                name: n.name,
            })
            .collect())
    }
    async fn list(&self, id: &str, offset: u64) -> Result<vane_cloud::Page, vane_cloud::Error> {
        let driver = self
            .app
            .drivers
            .get(self.info.driver_kind())
            .ok_or(vane_cloud::Error::Unavailable)?;
        let id = FileId::new(id).map_err(|_| vane_cloud::Error::Incomplete)?;
        let page = self
            .app
            .upstream
            .call(
                &self.info,
                Channel::List,
                QuotaClass::Incremental,
                Duration::from_secs(3),
                Duration::from_secs(15),
                |credentials| {
                    let driver = driver.clone();
                    let id = id.clone();
                    async move {
                        driver
                            .list_dir(&credentials, &id, offset, vane_cloud::PATH_PAGE_SIZE)
                            .await
                    }
                },
            )
            .await
            .map_err(|_| vane_cloud::Error::Unavailable)?;
        Ok(vane_cloud::Page {
            next: page.next_offset,
            total: page.total_count,
            entries: page
                .entries
                .into_iter()
                .map(|e| vane_cloud::Entry {
                    id: e.file_id.to_string(),
                    parent_id: e.parent_id.to_string(),
                    name: e.name,
                    directory: e.is_dir,
                })
                .collect(),
        })
    }
}

pub(crate) struct Source(pub Weak<App>);

/// Admit a bounded, fair rotation pass; the ordinary library worker fulfills it.
pub(crate) async fn rotate(app: &Arc<App>, limit: usize) -> Result<bool, Error> {
    if !vane_db::repos::recovery::allowed(&app.pool)
        .await
        .map_err(db)?
    {
        return Ok(false);
    }
    let tasks = vane_db::repos::library_observations::rotation_tasks_except(
        &app.pool,
        limit,
        &app.organizing.snapshot(),
    )
    .await
    .map_err(db)?;
    let active = !tasks.is_empty();
    for task in tasks {
        let (binding, enabled) = repo::binding(&app.pool, task, revision(app)).await?;
        if !enabled || app.organizing.contains(binding.account_id) {
            continue;
        }
        vane_db::repos::library_observations::seed(&app.pool, &binding)
            .await
            .map_err(db)?;
        let Some(config) =
            vane_db::repos::sync_tasks::get(&app.pool, vane_core::ids::TaskId::from_uuid(task))
                .await
                .map_err(db)?
        else {
            continue;
        };
        let candidates = vane_db::repos::library_observations::candidates(
            &app.pool,
            task,
            vane_library::observation::ROTATION_CANDIDATES,
        )
        .await
        .map_err(db)?;
        for (directory_id, relative_path, event_hint) in candidates {
            let target = Target {
                binding: binding.clone(),
                relative_path,
                directory_id,
            };
            // Move excluded scopes past the queue head without inventing coverage.
            if !config
                .sync_options()
                .includes_directory(&target.relative_path)
            {
                vane_db::repos::library_observations::defer_excluded(&app.pool, &target).await?;
                continue;
            }
            if app.organizing.contains(binding.account_id) {
                break;
            }
            if vane_db::repos::library_observations::enqueue(
                &app.pool,
                target,
                if event_hint {
                    Origin::Event
                } else {
                    Origin::Scheduled
                },
            )
            .await?
            .is_some()
            {
                app.wake_library();
            }
            break;
        }
    }
    Ok(active)
}

#[cfg(feature = "test-hooks")]
pub async fn rotate_for_test(app: &Arc<App>, limit: usize) -> Result<(), Error> {
    rotate(app, limit).await.map(|_| ())
}
#[async_trait::async_trait]
impl vane_jobs::WorkSource for Source {
    async fn next_delay(&self) -> Result<std::time::Duration, vane_jobs::DispatchError> {
        let app = self.0.upgrade().ok_or(vane_jobs::DispatchError)?;
        vane_db::repos::library_requests::next_delay(&app.pool)
            .await
            .map_err(|_| vane_jobs::DispatchError)
    }
    async fn tick(&self, limit: usize) -> Result<(), vane_jobs::DispatchError> {
        let Some(app) = self.0.upgrade() else {
            return Ok(());
        };
        let ids = repo::due(&app.pool, limit)
            .await
            .map_err(|_| vane_jobs::DispatchError)?;
        for id in ids {
            if dispatch(&app, id).await.is_err() {
                tracing::warn!(request_id=%id, "library request dispatch deferred");
            }
        }
        Ok(())
    }
}
fn db(_: impl std::fmt::Debug) -> Error {
    Error::Unavailable
}

struct Executor<'a>(&'a Arc<App>);
impl Executor<'_> {
    fn defer(&self, request: &Request) -> bool {
        matches!(
            request.origin(),
            Origin::Scheduled | Origin::Event | Origin::EventBatch | Origin::Cron
        ) && self
            .0
            .organizing
            .contains(request.target().binding.account_id)
    }
}

#[async_trait::async_trait]
impl Materializer for Executor<'_> {
    async fn binding(&self, task: Uuid) -> Result<(vane_library::Binding, bool), Error> {
        repo::binding(&self.0.pool, task, revision(self.0)).await
    }
    async fn completed(&self, request: &Request) -> Result<Option<Completion>, Error> {
        let Some(run) = sync_runs::get(&self.0.pool, SyncRunId::from_uuid(request.id()))
            .await
            .map_err(db)?
        else {
            return Ok(None);
        };
        let evidence = run.library_evidence().map_err(db)?;
        let stats: vane_library::run_stats::RunStats =
            serde_json::from_value(run.stats.clone()).map_err(db)?;
        match vane_library::execution::completion(request, &evidence, &stats) {
            Ok(result) => {
                repo::bind_run(&self.0.pool, request).await?;
                Ok(result)
            }
            Err(Error::Changed | Error::Invalid) => {
                if self.busy(request.target().binding.task_id).await? {
                    Ok(None)
                } else {
                    Ok(Some(Completion::Incomplete))
                }
            }
            Err(error) => Err(error),
        }
    }
    async fn busy(&self, task: Uuid) -> Result<bool, Error> {
        if vane_db::repos::organizer_executions::blocks_task(&self.0.pool, task)
            .await
            .map_err(db)?
        {
            return Ok(true);
        }
        let Some(probe) = self
            .0
            .locks
            .try_acquire(LockDomain::SyncTask, task)
            .await
            .map_err(db)?
        else {
            return Ok(true);
        };
        probe.unlock().await.map_err(db)?;
        Ok(false)
    }
    async fn verify(&self, request: &Request) -> Result<(), VerificationError> {
        // Cancellation and completion settlement have already run. Move only
        // the retry cursor instead of spending quota verifying a queued target.
        if self.defer(request) {
            return Err(VerificationError::Wait(Issue::Busy));
        }
        if request.origin() == Origin::Organizer {
            // Organizer verification must precede run creation but follow
            // capacity and task admission. See reserve below.
            return Ok(());
        }
        let target = request.target();
        let reader = CloudReader::new(self.0, target.binding.account_id)
            .await
            .map_err(|_| VerificationError::Wait(Issue::CloudUnavailable))?;
        vane_cloud::verify(
            &reader,
            &target.binding.root_id,
            &target.binding.root_path,
            &target.directory_id,
            &target.relative_path,
        )
        .await
        .map_err(|error| match error {
            vane_cloud::Error::Unavailable => VerificationError::Wait(Issue::CloudUnavailable),
            _ => VerificationError::Review(Issue::TargetChanged),
        })
    }
    async fn cancel(&self, request: &Request) -> Result<bool, Error> {
        repo::cancel(&self.0.pool, request.id()).await?;
        let Some(run) = sync_runs::get(&self.0.pool, SyncRunId::from_uuid(request.id()))
            .await
            .map_err(db)?
        else {
            return Ok(true);
        };
        vane_library::execution::validate_identity(request, &run.library_evidence().map_err(db)?)?;
        let Some(lock) = self
            .0
            .locks
            .try_acquire(LockDomain::SyncTask, request.target().binding.task_id)
            .await
            .map_err(db)?
        else {
            return Ok(false);
        };
        let result = sync_runs::finish_cancelled(&self.0.pool, SyncRunId::from_uuid(request.id()))
            .await
            .map_err(db);
        lock.unlock().await.map_err(db)?;
        result?;
        Ok(true)
    }
    async fn start(&self, request: &Request) -> Result<(), Error> {
        workflow::start_reserved(&repo::PgStore(self.0.pool.clone()), self, request).await
    }
}

struct LaunchedRun {
    run: Box<vane_library_adapter::pipeline::ReservedRun>,
    start_delay: Option<Duration>,
}

#[async_trait::async_trait]
impl workflow::RunExecutor for Executor<'_> {
    type Reservation = LaunchedRun;
    async fn reserve(
        &self,
        request: &Request,
    ) -> Result<workflow::Admission<Self::Reservation>, VerificationError> {
        // A baseline may have started during remote verification.
        if self.defer(request) {
            return Err(VerificationError::Wait(Issue::Busy));
        }
        let start_delay = (request.origin() == Origin::Cron)
            .then(|| crate::scheduler::deterministic_stagger(request.target().binding.task_id));
        let verify = async {
            if request.origin() == Origin::Organizer {
                return crate::organizer_sync::verify(self.0, request)
                    .await
                    .map(Some);
            }
            Ok(None)
        };
        match self.0.engine.reserve_checked(request, verify).await {
            Ok(PathRequestAdmission::Reserved(run)) => {
                Ok(workflow::Admission::Reserved(LaunchedRun {
                    run,
                    start_delay,
                }))
            }
            Ok(PathRequestAdmission::Settled(_)) => Ok(workflow::Admission::Settled),
            Err(AdapterError::Verification(error)) => Err(error),
            Err(error) => Err(VerificationError::Wait(match error {
                AdapterError::Capacity(vane_jobs::capacity::AdmissionError::Closed) => {
                    Issue::Stopping
                }
                AdapterError::Capacity(_) => Issue::Capacity,
                AdapterError::TaskBusy(_) => Issue::Busy,
                AdapterError::CoolingDown(_) => Issue::RateLimited,
                AdapterError::TaskDisabled(_) => Issue::Disabled,
                _ => Issue::CloudUnavailable,
            })),
        }
    }
    async fn bind(&self, request: &Request) -> Result<(), Error> {
        repo::bind_run(&self.0.pool, request).await
    }
    async fn release(&self, reservation: Self::Reservation) -> Result<(), Error> {
        reservation.run.release().await.map_err(db)
    }
    fn launch(&self, reservation: Self::Reservation, id: Uuid) -> Result<(), Self::Reservation> {
        let weak = Arc::downgrade(self.0);
        let task_id = reservation.run.task_id().as_uuid();
        let task_name = reservation.run.task_name().to_owned();
        self.0.runs.spawn_with(
            reservation,
            move |LaunchedRun { run, start_delay }| async move {
                if let Some(delay) = start_delay {
                    tokio::time::sleep(delay).await;
                }
                let outcome = run.run().await;
                if outcome.as_ref().is_ok_and(|out| {
                    matches!(out, vane_library_adapter::RunOutcome::PausedCooldown(_))
                }) {
                    return;
                }
                if let Some(app) = weak.upgrade() {
                    if let Ok(vane_library_adapter::RunOutcome::Completed(report)) = &outcome {
                        let s = &report.stats;
                        app.notify_sync_completed(vane_alerts::SyncCompletedNotice {
                            task_id,
                            task_name,
                            run_id: report.run_id.as_uuid(),
                            created: s.created,
                            moved: s.moved,
                            updated: s.updated,
                            rewritten: s.rewritten,
                            deleted: s.deleted,
                            errors: s.fs_errors + s.download_failures + s.failed_dirs,
                        });
                    }
                    let _ = dispatch(&app, id).await;
                    app.refresh_signal.notify_one();
                    app.prewarm_signal.notify_one();
                    if repo::release_busy_organizer(&app.pool, task_id)
                        .await
                        .unwrap_or(false)
                    {
                        app.wake_library();
                    }
                }
            },
        )
    }
}

async fn dispatch(app: &Arc<App>, id: Uuid) -> Result<(), Error> {
    let allowed = vane_db::repos::recovery::allowed(&app.pool)
        .await
        .map_err(db)?;
    if !allowed
        && !repo::PgStore(app.pool.clone())
            .get(id)
            .await?
            .is_some_and(|r| r.cancelled())
    {
        return Ok(());
    }
    let Some(lock) = app
        .locks
        .try_acquire(LockDomain::LibraryRequest, id)
        .await
        .map_err(db)?
    else {
        return Ok(());
    };
    let result = workflow::dispatch(&repo::PgStore(app.pool.clone()), &Executor(app), id).await;
    lock.unlock().await.map_err(db)?;
    result
}

#[cfg(feature = "test-hooks")]
pub async fn dispatch_for_test(app: &Arc<App>, id: Uuid) -> Result<(), Error> {
    dispatch(app, id).await
}
#[cfg(feature = "test-hooks")]
pub async fn suspend_for_test(app: &App) {
    let worker = app
        .library_worker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(worker) = worker {
        worker
            .join(tokio::time::Instant::now() + Duration::from_secs(1))
            .await;
    }
}

#[cfg(feature = "test-hooks")]
pub fn revision_for_test(app: &App) -> String {
    revision(app)
}

#[cfg(test)]
mod verification_tests {
    use super::directory_verification_error;
    use vane_cloud::{
        Error,
        driver::{DriverError, ErrorKind},
        token::OrchestrationError,
    };

    #[test]
    fn permanent_and_protocol_ancestor_failures_require_review_without_proving_missing() {
        for failure in [
            DriverError::Upstream {
                code: 430004,
                message: "private-provider-text".into(),
                kind: ErrorKind::Permanent,
            },
            DriverError::Protocol("private-response-text".into()),
        ] {
            let error = directory_verification_error(OrchestrationError::Driver(failure));
            assert_eq!(error, Error::Incomplete);
            assert!(!error.to_string().contains("private"));
        }
    }

    #[test]
    fn transient_ancestor_failures_preserve_waiting() {
        for kind in [
            ErrorKind::AuthExpired,
            ErrorKind::ReauthRequired,
            ErrorKind::RefreshThrottled,
            ErrorKind::RefreshFailed,
            ErrorKind::AppMisconfigured,
            ErrorKind::RateLimited,
            ErrorKind::Retryable,
        ] {
            assert_eq!(
                directory_verification_error(OrchestrationError::Driver(DriverError::Upstream {
                    code: 503,
                    message: "private-provider-text".into(),
                    kind
                })),
                Error::Unavailable
            );
        }
        for failure in [
            OrchestrationError::AdmissionDenied,
            OrchestrationError::Driver(DriverError::AdmissionDenied),
            OrchestrationError::Driver(DriverError::Transport("private-transport-text".into())),
        ] {
            assert_eq!(directory_verification_error(failure), Error::Unavailable);
        }
    }
}
