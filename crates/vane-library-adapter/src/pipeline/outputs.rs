//! Reuse completed positive listings under each output's own task lock.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputDisposition {
    /// Target output completed cleanly (or had nothing staged).
    /// Never clears `needs_output_catchup`: an incremental fan-out only
    /// covers the current source run's items and cannot prove earlier gaps
    /// were closed; durable catchup admission in the scheduler owns the flag.
    Completed,
    /// Target lock was busy or the local mount / filesystem / database was
    /// transiently unavailable. Persist `needs_output_catchup` for durable
    /// catchup once the target becomes healthy again.
    QueueCatchup,
    /// File conflict, materialization ownership conflict, or structural
    /// configuration mismatch. Keep manual handling instead of auto-retrying.
    ManualInspection,
}

enum OutputStageError {
    RootUnavailable,
    RootIdentityMismatch,
    Other(AdapterError),
}

fn classify_output_error(err: &AdapterError) -> OutputDisposition {
    match err {
        AdapterError::TaskBusy(_)
        | AdapterError::CoolingDown(_)
        | AdapterError::LocalRootUnavailable(..)
        | AdapterError::Io(_)
        | AdapterError::Db(_) => OutputDisposition::QueueCatchup,
        _ => OutputDisposition::ManualInspection,
    }
}

impl RunCtx<'_> {
    pub(super) async fn publish_outputs(&self) -> Result<()> {
        if self.repair.is_some() || self.directory_request.is_some() {
            return Ok(());
        }
        for id in sync_tasks::outputs(self.db(), self.task.id()).await? {
            self.check_cancelled().await?;
            let target = TaskId::from_uuid(id);
            match self.publish_one(target).await {
                OutputDisposition::Completed => {}
                OutputDisposition::QueueCatchup => {
                    if let Err(err) = sync_tasks::mark_output_catchup(self.db(), target).await {
                        tracing::warn!(output_task=%id, error=%err, "failed to persist output catchup flag");
                    }
                    tracing::warn!(
                        output_task=%id,
                        "independent STRM output busy or temporarily unavailable; queued automatic catchup"
                    );
                }
                OutputDisposition::ManualInspection => {
                    tracing::warn!(
                        output_task=%id,
                        "independent STRM output incomplete; inspect target run or file conflicts"
                    );
                }
            }
        }
        Ok(())
    }

    async fn publish_one(&self, id: TaskId) -> OutputDisposition {
        let guard = match self
            .engine
            .locks
            .try_acquire(LockDomain::SyncTask, id.as_uuid())
            .await
        {
            Ok(Some(guard)) => guard,
            Ok(None) => return OutputDisposition::QueueCatchup,
            Err(err) => {
                tracing::warn!(
                    output_task=%id,
                    error=%err,
                    "failed to acquire independent STRM output lock; queued automatic catchup"
                );
                return OutputDisposition::QueueCatchup;
            }
        };
        // Shadow the source lease while dispatching the target's disk work.
        // Keep the second materialization future off the source run's stack.
        match crate::fsops::with_output_lock(guard, Box::pin(self.output_locked(id))).await {
            Ok(disposition) => disposition,
            Err(err) => {
                let disposition = classify_output_error(&err);
                tracing::warn!(
                    output_task=%id,
                    error=%err,
                    ?disposition,
                    "independent STRM output failed before materialization"
                );
                disposition
            }
        }
    }

    async fn output_locked(&self, id: TaskId) -> Result<OutputDisposition> {
        let setup = self
            .engine
            .prepare_run_for(
                id,
                RunOptions {
                    force: false,
                    nowait: true,
                    mode: SyncRunMode::Incremental,
                },
                None,
                None,
            )
            .await?;
        if setup.task.account_id() != self.account_id
            || setup.task.remote_root_id() != self.task.remote_root_id()
            || setup.task.remote_root_path() != self.task.remote_root_path()
        {
            return Err(AdapterError::Inconsistent("output source changed".into()));
        }
        let Some(run) = sync_runs::stage_output(self.db(), self.run_id, id).await? else {
            return Ok(OutputDisposition::Completed);
        };
        let mut stats = RunStats::default();
        let result: std::result::Result<OutputDisposition, OutputStageError> = async {
            let root = self
                .engine
                .open_task_root(setup.task.id(), setup.task.local_root().as_str())
                .await
                .map_err(|err| match err {
                    AdapterError::LocalRootUnavailable(..) => OutputStageError::RootUnavailable,
                    AdapterError::LocalOwnershipConflict(_) => {
                        OutputStageError::RootIdentityMismatch
                    }
                    other => OutputStageError::Other(other),
                })?;
            let ctx = RunCtx {
                engine: self.engine,
                policy: self.policy.clone(),
                pool: self.pool.clone(),
                task: setup.task,
                account_id: self.account_id,
                user_id: self.user_id.clone(),
                driver_kind: self.driver_kind,
                driver: self.driver.clone(),
                class: self.class,
                mode: SyncRunMode::Incremental,
                partial: true,
                full_cleanup: false,
                run_id: run.id,
                run_seq: run.run_seq,
                resumed: false,
                started_at: OffsetDateTime::now_utc(),
                root: Some(root),
                stats: Mutex::new(RunStats::default()),
                progress: Tracker::restore(Default::default()),
                materialize_state: Mutex::new(MaterializeState::default()),
                inc: incremental::State::new(self.started_at),
                path_target: None,
                path_requested_id: None,
                repair: None,
                directory_request: None,
            };
            let outcome = crate::materialize::run(&ctx)
                .await
                .map_err(OutputStageError::Other)?;
            stats = ctx.stats_snapshot();
            match outcome {
                crate::materialize::MaterializeOutcome::Completed {
                    watermark_eligible: true,
                } => Ok(OutputDisposition::Completed),
                // Incomplete materialization after opening the root includes foreign-file
                // conflicts (`CONFLICT_CREATE`/`CONFLICT_MOVE`) and per-file ownership
                // conflicts (externally modified managed `.strm`), so keep manual handling.
                crate::materialize::MaterializeOutcome::Completed {
                    watermark_eligible: false,
                } => Ok(OutputDisposition::ManualInspection),
                crate::materialize::MaterializeOutcome::Paused => {
                    Ok(OutputDisposition::QueueCatchup)
                }
                crate::materialize::MaterializeOutcome::Aborted(_) => {
                    Ok(OutputDisposition::ManualInspection)
                }
            }
        }
        .await;
        let (disposition, status, message) = match result {
            Ok(OutputDisposition::Completed) => {
                (OutputDisposition::Completed, SyncRunStatus::Completed, None)
            }
            Ok(OutputDisposition::QueueCatchup) => (
                OutputDisposition::QueueCatchup,
                SyncRunStatus::AbortedError,
                Some("独立输出写入暂时受阻，已记录待自动补偿"),
            ),
            Ok(OutputDisposition::ManualInspection) => (
                OutputDisposition::ManualInspection,
                SyncRunStatus::AbortedError,
                Some("独立输出未完成，请检查输出目录和文件冲突后单独扫描"),
            ),
            Err(OutputStageError::RootUnavailable) => (
                OutputDisposition::QueueCatchup,
                SyncRunStatus::AbortedError,
                Some("独立输出目录暂时不可用，已记录待自动补偿"),
            ),
            Err(OutputStageError::RootIdentityMismatch) => (
                OutputDisposition::QueueCatchup,
                SyncRunStatus::AbortedError,
                Some("独立输出根目录身份不一致，已暂缓写入并等待挂载恢复或核对"),
            ),
            Err(OutputStageError::Other(err)) => {
                let disposition = classify_output_error(&err);
                let msg = if disposition == OutputDisposition::QueueCatchup {
                    "独立输出写入暂时受阻，已记录待自动补偿"
                } else {
                    "独立输出未完成，请检查输出目录和文件冲突后单独扫描"
                };
                (disposition, SyncRunStatus::AbortedError, Some(msg))
            }
        };
        stats.materialization_incomplete = disposition != OutputDisposition::Completed;
        sync_runs::finish(
            self.db(),
            run.id,
            status,
            message,
            &serde_json::to_value(stats)?,
            None,
        )
        .await?;
        Ok(disposition)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_error_classification_queues_recoverable_failures_and_preserves_manual_conflicts() {
        let id = TaskId::generate();
        assert_eq!(
            classify_output_error(&AdapterError::TaskBusy(id)),
            OutputDisposition::QueueCatchup
        );
        assert_eq!(
            classify_output_error(&AdapterError::CoolingDown(id)),
            OutputDisposition::QueueCatchup
        );
        assert_eq!(
            classify_output_error(&AdapterError::LocalRootUnavailable(
                "/media/out".into(),
                std::io::Error::from(std::io::ErrorKind::NotFound),
            )),
            OutputDisposition::QueueCatchup
        );
        assert_eq!(
            classify_output_error(&AdapterError::Io(std::io::Error::other("transient eio"))),
            OutputDisposition::QueueCatchup
        );
        assert_eq!(
            classify_output_error(&AdapterError::LocalOwnershipConflict(
                "Movie/Movie.strm".into()
            )),
            OutputDisposition::ManualInspection
        );
        assert_eq!(
            classify_output_error(&AdapterError::TaskDisabled(id)),
            OutputDisposition::ManualInspection
        );
        assert_eq!(
            classify_output_error(&AdapterError::TaskRetired(id)),
            OutputDisposition::ManualInspection
        );
        assert_eq!(
            classify_output_error(&AdapterError::Inconsistent("output source changed".into())),
            OutputDisposition::ManualInspection
        );
    }
}
