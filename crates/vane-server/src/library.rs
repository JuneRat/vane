//! Composition adapters: shared cloud access, existing safe materializer and durable work.
use crate::{AccountDirectory, AccountInfo, App, PgAccountDirectory};
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use uuid::Uuid;
use vane_core::{
    enums::{AccountStatus, QuotaClass, SyncRunStatus},
    ids::{AccountId, FileId, SyncRunId},
};
use vane_db::{
    LockDomain,
    repos::{library_requests as repo, sync_runs},
};
use vane_library::dispatch::{self as workflow, Completion, Materializer, VerificationError};
use vane_library::{Error, Issue, Origin, Request, State, Store, Target};
use vane_sync::{Channel, PathRequestAdmission, SyncError};

pub(crate) fn revision(app: &App) -> String {
    // SyncPolicy has no credentials; a change pauses old requests conservatively.
    blake3::hash(format!("library-policy-v1:{:?}", app.engine.policy()).as_bytes())
        .to_hex()
        .to_string()
}
pub(crate) struct CloudReader<'a> {
    app: &'a App,
    info: AccountInfo,
}
impl<'a> CloudReader<'a> {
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
            .map_err(|_| vane_cloud::Error::Unavailable)?;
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
                    async move { driver.list_dir(&credentials, &id, offset, 200).await }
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
pub(crate) async fn rotate(app: &Arc<App>, limit: usize) -> Result<(), Error> {
    if !vane_db::repos::recovery::allowed(&app.pool)
        .await
        .map_err(db)?
    {
        return Ok(());
    }
    let tasks = vane_db::repos::library_observations::rotation_tasks(&app.pool, limit)
        .await
        .map_err(db)?;
    for task in tasks {
        let (binding, enabled) = repo::binding(&app.pool, task, revision(app)).await?;
        if !enabled {
            continue;
        }
        vane_db::repos::library_observations::seed(&app.pool, &binding)
            .await
            .map_err(db)?;
        let Some((directory_id, relative_path, event_hint)) =
            vane_db::repos::library_observations::candidate(&app.pool, task)
                .await
                .map_err(db)?
        else {
            continue;
        };
        // Disabled/excluded scopes never become absence evidence.
        let Some(config) =
            vane_db::repos::sync_tasks::get(&app.pool, vane_core::ids::TaskId::from_uuid(task))
                .await
                .map_err(db)?
        else {
            continue;
        };
        if !config.sync_options().includes_directory(&relative_path) {
            continue;
        }
        vane_db::repos::library_observations::enqueue(
            &app.pool,
            Target {
                binding,
                relative_path,
                directory_id,
            },
            if event_hint {
                Origin::Event
            } else {
                Origin::Scheduled
            },
        )
        .await?;
    }
    Ok(())
}

#[cfg(feature = "test-hooks")]
pub async fn rotate_for_test(app: &Arc<App>, limit: usize) -> Result<(), Error> {
    rotate(app, limit).await
}
#[async_trait::async_trait]
impl vane_jobs::WorkSource for Source {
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
        // Reconnect the crash window between allocation and request association.
        repo::bind_run(&self.0.pool, request).await?;
        let result = match run.status().map_err(db)? {
            SyncRunStatus::Running | SyncRunStatus::PausedCooldown => return Ok(None),
            SyncRunStatus::Cancelled => Completion::Cancelled,
            SyncRunStatus::DeleteFrozen => Completion::Incomplete,
            SyncRunStatus::Completed => {
                let stats: vane_sync::RunStats = serde_json::from_value(run.stats).map_err(db)?;
                let incomplete = [
                    stats.truncated_dirs,
                    stats.failed_dirs,
                    stats.download_failures,
                    stats.fs_errors,
                    stats.conflicts_create,
                    stats.conflicts_move,
                    stats.unsupported_renames,
                    stats.skipped_no_play_key,
                    stats.unknown_parent_skipped,
                    if request.events().is_some() {
                        0
                    } else {
                        stats.cross_root_skipped
                    },
                ]
                .iter()
                .any(|count| *count > 0);
                let event_review = request.events().is_some_and(|batch| {
                    batch.members().iter().any(|m| {
                        m.requires_review()
                            || (m.known()
                                && stats
                                    .event_outside_directories
                                    .iter()
                                    .any(|id| id == m.directory_id()))
                    })
                });
                if incomplete || event_review {
                    Completion::Incomplete
                } else {
                    Completion::Complete
                }
            }
            _ => Completion::Failed,
        };
        Ok(Some(result))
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
        if request.origin() == Origin::Organizer {
            return crate::organizer_sync::verify(self.0, request).await;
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
        if sync_runs::get(&self.0.pool, SyncRunId::from_uuid(request.id()))
            .await
            .map_err(db)?
            .is_none()
        {
            return Ok(true);
        }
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
        let app = self.0;
        let id = request.id();
        let store = repo::PgStore(app.pool.clone());
        let admission = match app.engine.try_reserve_library_request(request).await {
            Ok(value) => value,
            Err(error) => {
                let issue = match error {
                    SyncError::Capacity(vane_jobs::capacity::AdmissionError::Closed) => {
                        Issue::Stopping
                    }
                    SyncError::Capacity(_) => Issue::Capacity,
                    SyncError::TaskBusy(_) => Issue::Busy,
                    SyncError::CoolingDown(_) => Issue::RateLimited,
                    SyncError::TaskDisabled(_) | SyncError::TaskRetired(_) => Issue::Disabled,
                    _ => Issue::CloudUnavailable,
                };
                return store.update(id, State::Waiting, Some(issue)).await;
            }
        };
        repo::bind_run(&app.pool, request).await?;
        match admission {
            PathRequestAdmission::Settled(_) => {
                workflow::settle(&store, self, request).await?;
            }
            PathRequestAdmission::Reserved(run) => {
                // Recheck authorization and policy after network work, while the task is reserved.
                let fresh = store.get(id).await?.ok_or(Error::Changed)?;
                let decision = workflow::eligibility(&store, self, &fresh).await?;
                if decision != workflow::Eligibility::Ready {
                    drop(run);
                    workflow::apply_eligibility(&store, self, &fresh, decision).await?;
                    return Ok(());
                }
                store.update(id, State::Running, None).await?;
                let weak = Arc::downgrade(app);
                if let Err(run) = app.runs.spawn_with(run, move |run| async move {
                    let outcome = run.run().await;
                    if outcome
                        .as_ref()
                        .is_ok_and(|out| matches!(out, vane_sync::RunOutcome::PausedCooldown(_)))
                    {
                        return;
                    }
                    if let Some(app) = weak.upgrade() {
                        // Use the same request lock as polling/cancellation when publishing the result.
                        let _ = dispatch(&app, id).await;
                    }
                }) {
                    drop(run);
                    store
                        .update(id, State::Waiting, Some(Issue::Stopping))
                        .await?;
                }
            }
        }
        Ok(())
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
