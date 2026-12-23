//! PostgreSQL and shared-cloud adapters for organizer execution.
use super::{AccountInfo, App, ExecutionError, Result, live, world};
use crate::OrchestrationError;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use vane_core::{enums::QuotaClass, ids::FileId};
use vane_db::{DbError, repos::organizer_executions as repo};
use vane_drivers::{DriverError, ErrorKind, open115::organizer_write::OrganizerWrite};
use vane_library_adapter::Channel;
use vane_organizer::{
    ExecutionCommand, ExecutionJournal, ExecutionObservationError, ExecutionObserver, ExecutionRun,
    ExecutionStore, ExecutionWriteOutcome, ExecutionWriter, OrganizerError,
    enums::OrganizerExecutionEnvironment as Environment,
};

#[derive(Default)]
pub(super) struct Stats {
    ancestor_reads: std::sync::atomic::AtomicU64,
    verify_ms: std::sync::atomic::AtomicU64,
    batches: std::sync::atomic::AtomicU64,
    batched_items: std::sync::atomic::AtomicU64,
    full_checks: std::sync::atomic::AtomicU64,
    local_checks: std::sync::atomic::AtomicU64,
}
impl Runtime<'_> {
    pub(super) fn report(
        &self,
        execution: &ExecutionRun,
        wire: vane_cloud::traffic::WireStats,
        elapsed: Duration,
        error: bool,
    ) {
        let run = execution.id();
        let status = if error {
            "FAILED"
        } else {
            execution.journal().snapshot().status.as_str()
        };
        let s = &self.stats;
        let source_reads = self.pages.source_reads.load(Ordering::Relaxed);
        let target_reads = self.pages.target_reads.load(Ordering::Relaxed);
        let child_reads = self.pages.child_reads.load(Ordering::Relaxed);
        let trash_reads = self.pages.trash_reads.load(Ordering::Relaxed);
        let ancestor_reads = s.ancestor_reads.load(Ordering::Relaxed);
        let other_reads = wire.reads.saturating_sub(
            source_reads + target_reads + child_reads + trash_reads + ancestor_reads,
        );
        tracing::info!(%run,status,elapsed_ms=elapsed.as_millis() as u64,
            ancestor_reads,source_reads,target_reads,child_reads,trash_reads,other_reads,
            reads=wire.reads,writes=wire.writes,quota_ms=wire.wait.as_millis() as u64,
            verify_ms=s.verify_ms.load(Ordering::Relaxed),batches=s.batches.load(Ordering::Relaxed),
            batched_items=s.batched_items.load(Ordering::Relaxed),
            full_checks=s.full_checks.load(Ordering::Relaxed),local_checks=s.local_checks.load(Ordering::Relaxed),
            cached_pages=self.pages.hits.load(Ordering::Relaxed),"organizer execution finished");
    }
}

pub(super) struct Runtime<'a> {
    pub(super) stats: Stats,
    pub(super) pages: crate::organizer::Pages,
    pub(super) app: &'a App,
    #[cfg(feature = "test-hooks")]
    pub(super) admission_gate: Option<&'a (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
}

#[async_trait::async_trait]
impl ExecutionStore for Runtime<'_> {
    type Error = DbError;
    async fn checkpoint(&self, execution: &ExecutionRun) -> std::result::Result<i64, DbError> {
        repo::checkpoint(
            &self.app.pool,
            execution.plan(),
            execution.journal(),
            execution.revision(),
            &crate::library::revision(self.app),
        )
        .await
    }
    async fn cancelled(&self, id: uuid::Uuid) -> std::result::Result<bool, DbError> {
        repo::cancel_requested(&self.app.pool, id).await
    }
    async fn admitted(&self, execution: &ExecutionRun) -> bool {
        execution.environment() == Environment::Offline || live(self.app).await.is_ok()
    }
}
#[async_trait::async_trait]
impl ExecutionObserver for Runtime<'_> {
    type Context = AccountInfo;
    async fn observe(
        &self,
        execution: &ExecutionRun,
        after: bool,
    ) -> std::result::Result<(AccountInfo, vane_organizer::ExecutionWorld), ExecutionObservationError>
    {
        let start = std::time::Instant::now();
        let result = self.inspect_world(execution, after).await;
        self.stats
            .verify_ms
            .fetch_add(start.elapsed().as_millis() as u64, Ordering::Relaxed);
        result
    }
}
impl Runtime<'_> {
    async fn check_roots(
        &self,
        execution: &ExecutionRun,
        roots: Option<crate::organizer::Paths>,
    ) -> std::result::Result<AccountInfo, ExecutionObservationError> {
        let start = vane_cloud::traffic::read_count();
        let result = super::checked_binding(self.app, execution.plan(), roots).await;
        self.stats.ancestor_reads.fetch_add(
            vane_cloud::traffic::read_count().saturating_sub(start),
            Ordering::Relaxed,
        );
        result.map_err(|_| ExecutionObservationError::BindingChanged)
    }
    async fn inspect_world(
        &self,
        execution: &ExecutionRun,
        after: bool,
    ) -> std::result::Result<(AccountInfo, vane_organizer::ExecutionWorld), ExecutionObservationError>
    {
        let incremental = after && self.stats.full_checks.load(Ordering::Relaxed) > 0;
        let mut reusable = if incremental {
            execution
                .journal()
                .reusable_directories()
                .map_err(|_| ExecutionObservationError::FactsChanged)?
        } else {
            Default::default()
        };
        let mut witness = execution
            .journal()
            .archive_child_for_rename()
            .filter(|_| incremental && self.pages.paths_supported.load(Ordering::Relaxed));
        if witness.is_some() {
            let b = execution
                .plan()
                .snapshot()
                .binding
                .as_ref()
                .ok_or(ExecutionObservationError::BindingChanged)?;
            reusable.insert(b.target_dir_id.clone());
        }
        let mut full = !self.pages.retain(&reusable);
        let info = self
            .check_roots(execution, full.then(Default::default))
            .await?;
        // Async delete can return before the listing changes. Observe from
        // the old directory scope so a still-visible empty folder is readable.
        let recycle = after
            && matches!(
                execution.journal().current(),
                Some(ExecutionCommand::Recycle { .. })
            );
        let mut delays = [300, 900, 1800].into_iter();
        let mut info = info;
        loop {
            self.pages.begin(witness.map(|(id, _)| id));
            let counter = if full {
                &self.stats.full_checks
            } else {
                &self.stats.local_checks
            };
            counter.fetch_add(1, Ordering::Relaxed);
            let actual = world(
                self.app,
                &info,
                execution.plan(),
                Some(execution.journal()),
                after && !recycle,
                Some(&self.pages),
            )
            .await
            .map_err(|error| match error {
                ExecutionError::Domain(OrganizerError::ExecutionFactsChanged) => {
                    ExecutionObservationError::FactsChanged
                }
                _ => ExecutionObservationError::ReadFailed,
            })?;
            let Some(paths) = self
                .pages
                .finish(witness)
                .map_err(|_| ExecutionObservationError::BindingChanged)?
            else {
                // Older providers can omit path[]. Never advance to the rename
                // without seeing either its parent listing or its complete path.
                witness = None;
                full = true;
                self.pages.retain(&Default::default());
                info = self
                    .check_roots(execution, Some(Default::default()))
                    .await?;
                continue;
            };
            // Keep independent post-scan root checks for complete observations.
            info = self
                .check_roots(
                    execution,
                    Some(if full { Default::default() } else { paths }),
                )
                .await?;
            if recycle
                && execution.journal().recycle_pending(&actual)
                && let Some(ms) = delays.next()
            {
                // An asynchronous recycle must never poll its own cached response.
                self.pages.retain(&Default::default());
                tokio::time::sleep(Duration::from_millis(ms)).await;
                continue;
            }
            return Ok((info, actual));
        }
    }
}
fn request(j: &ExecutionJournal) -> Result<OrganizerWrite> {
    let file = |id: &str| FileId::new(id).map_err(|_| ExecutionError::BindingChanged);
    let batch = j.in_flight();
    if batch.len() > 1 {
        let ids = batch
            .iter()
            .map(|cmd| match cmd {
                ExecutionCommand::MoveFile { file_id, .. }
                | ExecutionCommand::Recycle { file_id, .. } => file(file_id),
                _ => Err(ExecutionError::BindingChanged),
            })
            .collect::<Result<Vec<_>>>()?;
        return match &batch[0] {
            ExecutionCommand::MoveFile {
                directory_step,
                target_dir_id,
                ..
            } => Ok(OrganizerWrite::MoveBatch {
                ids,
                parent: file(j.move_parent_for(*directory_step, target_dir_id.as_deref())?)?,
            }),
            ExecutionCommand::Recycle { parent_id, .. } => Ok(OrganizerWrite::RecycleBatch {
                ids,
                parent: file(parent_id)?,
            }),
            _ => Err(ExecutionError::BindingChanged),
        };
    }
    Ok(match j.current().ok_or(ExecutionError::NotFound)? {
        ExecutionCommand::CreateDirectory {
            parent_id,
            parent_step,
            name,
        } => OrganizerWrite::CreateDirectory {
            parent: file(match parent_step {
                Some(i) => j.directory_id(*i)?,
                None => parent_id,
            })?,
            name: name.clone(),
        },
        ExecutionCommand::MoveFile {
            file_id,
            directory_step,
            target_dir_id,
        } => OrganizerWrite::MoveFile {
            id: file(file_id)?,
            parent: file(j.move_parent_for(*directory_step, target_dir_id.as_deref())?)?,
        },
        ExecutionCommand::RenameFile { file_id, name, .. } => OrganizerWrite::RenameFile {
            id: file(file_id)?,
            name: name.clone(),
        },
        ExecutionCommand::Recycle { file_id, parent_id } => OrganizerWrite::Recycle {
            id: file(file_id)?,
            parent: file(parent_id)?,
        },
        ExecutionCommand::MoveToTrash {
            file_id,
            trash_dir_id,
        } => OrganizerWrite::MoveFile {
            id: file(file_id)?,
            parent: file(trash_dir_id)?,
        },
    })
}
#[async_trait::async_trait]
impl ExecutionWriter<AccountInfo> for Runtime<'_> {
    async fn write(
        &self,
        info: &AccountInfo,
        execution: &ExecutionRun,
        cancel: &AtomicBool,
    ) -> ExecutionWriteOutcome {
        let Ok(request) = request(execution.journal()) else {
            return ExecutionWriteOutcome::Unknown;
        };
        let app = self.app;
        let driver = Arc::clone(&app.open115);
        let id = execution.id();
        let environment = execution.environment();
        let locally_declined = AtomicBool::new(false);
        let declined = &locally_declined;
        #[cfg(feature = "test-hooks")]
        let admission_gate = self.admission_gate;
        let result = app
            .upstream
            .mutate(
                info,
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
                                let cancelled =
                                    repo::cancel_requested(&app.pool, id).await.map_err(|_| {
                                        DriverError::Transport(
                                            "organizer admission check failed".into(),
                                        )
                                    })?;
                                if cancelled
                                    || cancel.load(Ordering::Acquire)
                                    || (environment == Environment::Open115
                                        && live(app).await.is_err())
                                {
                                    declined.store(true, Ordering::Release);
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
            Err(OrchestrationError::AdmissionDenied) => ExecutionWriteOutcome::NotSent,
            Err(_) if locally_declined.load(Ordering::Acquire) => ExecutionWriteOutcome::NotSent,
            Ok(receipt) => {
                let len = execution.journal().in_flight().len();
                if len > 1 {
                    self.stats.batches.fetch_add(1, Ordering::Relaxed);
                    self.stats
                        .batched_items
                        .fetch_add(len as u64, Ordering::Relaxed);
                }
                ExecutionWriteOutcome::Receipt {
                    created_id: receipt.created_id.map(|id| id.to_string()),
                }
            }
            Err(OrchestrationError::Driver(DriverError::Upstream {
                kind: ErrorKind::RateLimited,
                ..
            })) => ExecutionWriteOutcome::RateLimited,
            Err(OrchestrationError::Driver(DriverError::Upstream {
                kind: ErrorKind::Permanent | ErrorKind::AuthExpired | ErrorKind::AppMisconfigured,
                ..
            })) => ExecutionWriteOutcome::Refused,
            Err(_) => ExecutionWriteOutcome::Unknown,
        }
    }
}
