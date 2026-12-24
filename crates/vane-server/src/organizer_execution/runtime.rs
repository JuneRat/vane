//! PostgreSQL and shared-cloud adapters for organizer execution.
use super::{AccountInfo, App, ExecutionError, live, world};
use crate::OrchestrationError;
#[cfg(feature = "test-hooks")]
use std::sync::Arc;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use vane_core::enums::QuotaClass;
use vane_db::{DbError, repos::organizer_executions as repo};
use vane_drivers::{DriverError, ErrorKind};
use vane_library_adapter::Channel;
use vane_organizer::{
    ExecutionCommand, ExecutionObservationError, ExecutionObserver, ExecutionRun, ExecutionStore,
    ExecutionWorld, ExecutionWriteOutcome, ExecutionWriter, ObservationScope, OrganizerError,
    enums::OrganizerExecutionEnvironment as Environment,
};

#[derive(Default)]
pub(super) struct Stats {
    ancestor_reads: std::sync::atomic::AtomicU64,
    verify_ms: std::sync::atomic::AtomicU64,
    batches: std::sync::atomic::AtomicU64,
    batched_items: std::sync::atomic::AtomicU64,
    full_checks: std::sync::atomic::AtomicU64,
    archive_checks: std::sync::atomic::AtomicU64,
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
        let source_reads = self.reads.source_reads.load(Ordering::Relaxed);
        let target_reads = self.reads.target_reads.load(Ordering::Relaxed);
        let child_reads = self.reads.child_reads.load(Ordering::Relaxed);
        let trash_reads = self.reads.trash_reads.load(Ordering::Relaxed);
        let ancestor_reads = s.ancestor_reads.load(Ordering::Relaxed);
        let other_reads = wire.reads.saturating_sub(
            source_reads + target_reads + child_reads + trash_reads + ancestor_reads,
        );
        tracing::info!(%run,status,elapsed_ms=elapsed.as_millis() as u64,
            ancestor_reads,source_reads,target_reads,child_reads,trash_reads,other_reads,
            reads=wire.reads,writes=wire.writes,quota_ms=wire.wait.as_millis() as u64,
            verify_ms=s.verify_ms.load(Ordering::Relaxed),batches=s.batches.load(Ordering::Relaxed),
            batched_items=s.batched_items.load(Ordering::Relaxed),
            full_checks=s.full_checks.load(Ordering::Relaxed),archive_checks=s.archive_checks.load(Ordering::Relaxed),
            "organizer execution finished");
    }
}

pub(super) struct Runtime<'a> {
    pub(super) stats: Stats,
    pub(super) prechecked: bool,
    pub(super) reads: crate::organizer::Reads,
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
        (execution.environment() == Environment::Offline || live(self.app).await.is_ok())
            && super::checked_binding(self.app, execution.plan(), None)
                .await
                .is_ok()
    }
}
#[async_trait::async_trait]
impl ExecutionObserver for Runtime<'_> {
    type Context = AccountInfo;
    async fn observe(
        &self,
        execution: &ExecutionRun,
        scope: ObservationScope,
    ) -> std::result::Result<(AccountInfo, vane_organizer::ExecutionWorld), ExecutionObservationError>
    {
        let start = std::time::Instant::now();
        let result = self.inspect_world(execution, scope).await;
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
    ) -> std::result::Result<(AccountInfo, String), ExecutionObservationError> {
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
        scope: ObservationScope,
    ) -> std::result::Result<(AccountInfo, vane_organizer::ExecutionWorld), ExecutionObservationError>
    {
        use ExecutionObservationError::{BindingChanged, FactsChanged, ReadFailed};
        let plan = execution.plan();
        let journal = execution.journal();
        // Only a fresh reservation still holding its admission locks owns the
        // live baseline. A resumed pending execution must scan again.
        if self.prechecked
            && scope == ObservationScope::Before
            && journal.snapshot().status == vane_organizer::enums::OrganizerExecutionStatus::Pending
        {
            let (info, _) = self.check_roots(execution, None).await?;
            return Ok((info, journal.snapshot().baseline.clone()));
        }
        if scope == ObservationScope::Archive {
            self.stats.archive_checks.fetch_add(1, Ordering::Relaxed);
            let (info, target_path) = self.check_roots(execution, None).await?;
            let actual = self.archive(execution, &info, &target_path).await?;
            self.check_roots(execution, None).await?;
            return Ok((info, actual));
        }

        let after = scope == ObservationScope::After;
        let recycle = after && matches!(journal.current(), Some(ExecutionCommand::Recycle { .. }));
        let mut delays = [300, 900, 1800].into_iter();
        loop {
            // Recovery and destructive boundaries retain independent isolation
            // checks on both sides of a fresh scan, including recycle polls.
            self.stats.full_checks.fetch_add(1, Ordering::Relaxed);
            let (info, _) = self
                .check_roots(execution, Some(Default::default()))
                .await?;
            let actual = world(
                self.app,
                &info,
                plan,
                Some(journal),
                after && !recycle,
                &self.reads,
            )
            .await
            .map_err(|error| match error {
                ExecutionError::Domain(OrganizerError::ExecutionFactsChanged) => FactsChanged,
                _ => ReadFailed,
            })?;
            self.reads.finish().map_err(|_| BindingChanged)?;
            let (info, _) = self
                .check_roots(execution, Some(Default::default()))
                .await?;
            if recycle
                && journal.recycle_pending(&actual)
                && let Some(ms) = delays.next()
            {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                continue;
            }
            return Ok((info, actual));
        }
    }

    async fn archive(
        &self,
        execution: &ExecutionRun,
        info: &AccountInfo,
        target_path: &str,
    ) -> Result<ExecutionWorld, ExecutionObservationError> {
        use ExecutionObservationError::{BindingChanged, FactsChanged, ReadFailed};
        use vane_core::ids::FileId;
        let journal = execution.journal();
        let root = &execution
            .plan()
            .snapshot()
            .binding
            .as_ref()
            .ok_or(BindingChanged)?
            .target_dir_id;
        let expected = journal.expected(true).map_err(|_| FactsChanged)?;
        let dirs = journal.archive_directories().map_err(|_| FactsChanged)?;
        let mut scan = super::CompleteScan::with_reads(self.app, info, Some(&self.reads))
            .map_err(|_| ReadFailed)?;
        let mut actual = ExecutionWorld::new();
        let mut pending = dirs.clone();
        let mut seen = std::collections::BTreeSet::new();
        while let Some(id) = pending.pop_first() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let file = FileId::new(&id).map_err(|_| BindingChanged)?;
            for row in scan.list(&file).await.map_err(|_| ReadFailed)? {
                let (key, fact) =
                    vane_organizer::observed_execution_fact(row).map_err(|_| FactsChanged)?;
                actual.insert(key, fact);
            }
            let path = self.reads.finish().map_err(|_| BindingChanged)?.remove(&id);
            // Without inline paths prove the child via its parent listing.
            // Only the root itself needs an independent path query.
            let chain = if let Some(nodes) = path {
                crate::directory_path::breadcrumbs(nodes, &id).map_err(|_| BindingChanged)?
            } else if &id == root {
                let start = vane_cloud::traffic::read_count();
                let result = crate::directory_path::resolve_with_wait(
                    self.app,
                    info.id(),
                    &file,
                    crate::organizer::READ_ADMISSION_TIMEOUT,
                )
                .await;
                self.stats.ancestor_reads.fetch_add(
                    vane_cloud::traffic::read_count().saturating_sub(start),
                    Ordering::Relaxed,
                );
                result.map_err(|_| BindingChanged)?
            } else {
                let parent = &expected.get(&id).ok_or(FactsChanged)?.parent_id;
                pending.insert(parent.clone());
                continue;
            };
            let pos = chain
                .iter()
                .position(|node| &node.id == root && node.path == target_path)
                .ok_or(BindingChanged)?;
            for pair in chain[pos..].windows(2) {
                let child = expected.get(&pair[1].id).ok_or(FactsChanged)?;
                if !child.is_dir || child.parent_id != pair[0].id || child.name != pair[1].name {
                    return Err(FactsChanged);
                }
            }
        }
        for id in &seen {
            if id == root {
                continue;
            }
            let dir = expected.get(id).ok_or(FactsChanged)?;
            if seen.contains(&dir.parent_id)
                && actual.get(id).is_none_or(|row| {
                    !row.is_dir || row.parent_id != dir.parent_id || row.name != dir.name
                })
            {
                return Err(FactsChanged);
            }
        }
        actual.retain(|_, fact| dirs.contains(&fact.parent_id));
        Ok(actual)
    }
}
#[async_trait::async_trait]
impl ExecutionWriter<AccountInfo> for Runtime<'_> {
    async fn write(
        &self,
        info: &AccountInfo,
        execution: &ExecutionRun,
        cancel: &AtomicBool,
    ) -> ExecutionWriteOutcome {
        let Some(adapter) = self.app.provider(info.driver_kind().as_str()).organizer else {
            return ExecutionWriteOutcome::NotSent;
        };
        let Ok(request) = adapter.prepare(execution.journal()) else {
            return ExecutionWriteOutcome::Unknown;
        };
        let app = self.app;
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
                    let request = request.clone();
                    async move {
                        request
                            .send(&creds, || async {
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
