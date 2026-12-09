//! Low-level legacy fixtures, excluded from production builds.
use super::*;

impl SyncEngine {
    /// Run (or resume) one task end to end while holding the task-level
    /// advisory lock (step 1 and step 8). A `PAUSED_COOLDOWN` run of the
    /// task is resumed in its own mode, except FULL requires the explicit
    /// directory entry point and cannot be resumed here.
    pub async fn run_task(&self, task_id: TaskId, opts: RunOptions) -> Result<RunOutcome> {
        self.run_test_fixture(task_id, opts, None).await
    }

    /// Manual reconciliation of an explicitly selected directory. Empty means the task root.
    pub async fn run_scoped_full(
        &self,
        task: TaskId,
        directory: &str,
        opts: RunOptions,
    ) -> Result<RunOutcome> {
        self.run_test_fixture(
            task,
            RunOptions {
                mode: SyncRunMode::Full,
                ..opts
            },
            Some(directory),
        )
        .await
    }

    /// Admit a background run now or return TaskBusy to its caller.
    pub async fn try_reserve(
        self: &Arc<Self>,
        task: TaskId,
        opts: RunOptions,
        target: Option<&str>,
    ) -> Result<ReservedRun> {
        opts.validate_target(target)?;
        let capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let setup = async {
            let mut setup = self.prepare_run(task, opts, target).await?;
            if setup.paused.is_none() {
                let initial = if setup.mode == SyncRunMode::Incremental {
                    serde_json::json!({"next_offset":0})
                } else {
                    serde_json::to_value(crate::bfs::Checkpoint::locating(
                        QueueEntry {
                            dir_id: setup.task.remote_root_id().as_str().into(),
                            rel_path: String::new(),
                            depth: 0,
                        },
                        usize::from(self.policy().config.max_concurrent_dir_fetches),
                        target
                            .ok_or_else(|| SyncError::Inconsistent("directory required".into()))?,
                    ))?
                };
                let (video, meta) =
                    media_files::baseline_counts_in_scope(&self.pool, task, target).await?;
                let run = sync_runs::start_with_checkpoint(
                    &self.pool,
                    task,
                    setup.mode,
                    u32::try_from(video).unwrap_or(u32::MAX),
                    u32::try_from(meta).unwrap_or(u32::MAX),
                    Some(&initial),
                )
                .await?;
                setup.admitted = sync_runs::get(&self.pool, run.id).await?;
            }
            Ok::<_, SyncError>(setup)
        }
        .await;
        match setup {
            Ok(setup) => Ok(ReservedRun {
                _capacity: capacity,
                engine: Arc::clone(self),
                setup,
                guard,
            }),
            Err(error) => {
                guard.unlock().await?;
                Err(error)
            }
        }
    }

    pub async fn run_test_fixture(
        &self,
        task_id: TaskId,
        opts: RunOptions,
        target: Option<&str>,
    ) -> Result<RunOutcome> {
        opts.validate_target(target)?;
        let _capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = if opts.nowait {
            self.try_lock_task(task_id).await?
        } else {
            crate::lock_task(&self.locks, task_id).await?
        };
        let setup = self.prepare_run(task_id, opts, target).await?;
        self.run_with_guard(setup, guard).await
    }

    /// Construct a pre-library event run to verify retained checkpoint recovery.
    pub async fn reserve_legacy_event_fixture(
        self: &Arc<Self>,
        task: TaskId,
        request: crate::events::EventBatch,
    ) -> Result<ReservedRun> {
        request
            .validate()
            .map_err(|e| SyncError::RepairSelection(e.to_string()))?;
        let capacity = self.capacity.try_acquire().map_err(SyncError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let mut setup = self
            .prepare_run(
                task,
                RunOptions {
                    mode: SyncRunMode::Incremental,
                    ..RunOptions::default()
                },
                None,
            )
            .await?;
        if setup.paused.is_some() {
            return Err(SyncError::TaskBusy(task));
        }
        if !setup.driver.capabilities().ancestor_chain {
            return Err(SyncError::Unsupported(
                "event sync requires ancestor chains".into(),
            ));
        }
        let run = sync_runs::start_with_checkpoint(
            &self.pool,
            task,
            SyncRunMode::Event,
            0,
            0,
            Some(&serde_json::to_value(request)?),
        )
        .await?;
        setup.mode = SyncRunMode::Event;
        setup.admitted = sync_runs::get(&self.pool, run.id).await?;
        Ok(ReservedRun {
            _capacity: capacity,
            engine: Arc::clone(self),
            setup,
            guard,
        })
    }
}
