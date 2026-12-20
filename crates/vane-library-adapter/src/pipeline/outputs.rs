//! Reuse completed positive listings under each output's own task lock.
use super::*;

impl RunCtx<'_> {
    pub(super) async fn publish_outputs(&self) -> Result<()> {
        if self.repair.is_some() || self.directory_request.is_some() {
            return Ok(());
        }
        for id in sync_tasks::outputs(self.db(), self.task.id()).await? {
            self.check_cancelled().await?;
            let target = TaskId::from_uuid(id);
            match self.publish_one(target).await {
                Ok(()) => {
                    let _ = sync_tasks::clear_output_catchup(self.db(), target).await;
                }
                Err(AdapterError::TaskBusy(_)) => {
                    if let Err(err) = sync_tasks::mark_output_catchup(self.db(), target).await {
                        tracing::warn!(output_task=%id, error=%err, "failed to persist busy output catchup flag");
                    }
                    tracing::warn!(output_task=%id, "independent STRM output busy; queued automatic incremental catchup");
                }
                Err(_) => {
                    tracing::warn!(output_task=%id, "independent STRM output incomplete; inspect target run or reconcile target");
                }
            }
        }
        Ok(())
    }

    async fn publish_one(&self, id: TaskId) -> Result<()> {
        let guard = self
            .engine
            .locks
            .try_acquire(LockDomain::SyncTask, id.as_uuid())
            .await?
            .ok_or(AdapterError::TaskBusy(id))?;
        // Shadow the source lease while dispatching the target's disk work.
        // Keep the second materialization future off the source run's stack.
        crate::fsops::with_output_lock(guard, Box::pin(self.output_locked(id))).await
    }

    async fn output_locked(&self, id: TaskId) -> Result<()> {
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
            return Ok(());
        };
        let mut stats = RunStats::default();
        let result = async {
            let root = self
                .engine
                .open_task_root(setup.task.id(), setup.task.local_root().as_str())
                .await?;
            let ctx = RunCtx {
                engine: self.engine,
                policy: self.policy.clone(),
                pool: self.pool.clone(),
                task: setup.task,
                account_id: self.account_id,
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
            let outcome = crate::materialize::run(&ctx).await;
            stats = ctx.stats_snapshot();
            match outcome? {
                crate::materialize::MaterializeOutcome::Completed {
                    watermark_eligible: true,
                } => Ok(()),
                _ => Err(AdapterError::Inconsistent(
                    "output materialization incomplete".into(),
                )),
            }
        }
        .await;
        stats.materialization_incomplete = result.is_err();
        let (status, message) = if result.is_ok() {
            (SyncRunStatus::Completed, None)
        } else {
            (
                SyncRunStatus::AbortedError,
                Some("独立输出未完成，请检查输出目录和文件冲突后单独扫描"),
            )
        };
        sync_runs::finish(
            self.db(),
            run.id,
            status,
            message,
            &serde_json::to_value(stats)?,
            None,
        )
        .await?;
        result
    }
}
