//! Current execution fixtures, excluded from production builds.
use super::*;
use vane_db::repos::media_files;

impl LibraryRuntime {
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
        let capacity = self
            .capacity
            .try_acquire()
            .map_err(AdapterError::Capacity)?;
        let guard = self.try_lock_task(task).await?;
        let setup = async {
            let paused=sync_runs::paused_run(&self.pool, task).await?;
            if paused.as_ref().is_some_and(|row| row.mode == SyncRunMode::Full.as_str() && (opts.mode!=SyncRunMode::Full || row.scope_path.as_deref()!=target)) {
                return Err(AdapterError::TaskBusy(task));
            }
            let owner=paused.as_ref().map(|row|SyncRunId::from_uuid(row.id));
            let mut setup = self.prepare_run_for(task, opts, target, owner).await?;
            setup.paused=paused;
            if let Some(row)=setup.paused.as_ref(){setup.mode=row.mode()?;}
            if setup.paused.is_none() {
                let initial = if setup.mode == SyncRunMode::Incremental {
                    serde_json::json!({"next_offset":0})
                } else {
                    serde_json::to_value(vane_library::traversal::Checkpoint::seeded(
                        QueueEntry {
                            dir_id: if target == Some("") {
                                setup.task.remote_root_id().to_string()
                            } else {
                                vane_db::repos::cloud_dirs::by_rel_path(
                                    &self.pool,
                                    task,
                                    target.unwrap_or_default(),
                                )
                                .await?
                                .ok_or_else(|| {
                                    AdapterError::PathNotFound(target.unwrap_or_default().into())
                                })?
                                .dir_id
                            },
                            rel_path: target.unwrap_or_default().into(),
                            depth: 0,
                        },
                        usize::from(self.policy().config.max_concurrent_dir_fetches),
                        target.ok_or_else(|| {
                            AdapterError::Inconsistent("directory required".into())
                        })?,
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
            if let Some(run) = setup.admitted.as_ref()
                && let Some(id) = run.bfs_checkpoint.as_ref().and_then(|cp| cp.get("target_dir_id")).and_then(|v| v.as_str()) {
                    sqlx::query("UPDATE sync_runs SET requested_target_id=$2,scope_path=$3,scope_kind='subtree' WHERE id=$1")
                    .bind(run.id).bind(id).bind(target).execute(&self.pool).await.map_err(vane_db::DbError::from)?;
                    setup.admitted = sync_runs::get(&self.pool, SyncRunId::from_uuid(run.id)).await?;
            }
            Ok::<_, AdapterError>(setup)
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
        let _capacity = self
            .capacity
            .try_acquire()
            .map_err(AdapterError::Capacity)?;
        let guard = if opts.nowait {
            self.try_lock_task(task_id).await?
        } else {
            crate::lock_task(&self.locks, task_id).await?
        };
        let paused = sync_runs::paused_run(&self.pool, task_id).await?;
        if paused.as_ref().is_some_and(|row| {
            row.mode == SyncRunMode::Full.as_str()
                && (opts.mode != SyncRunMode::Full || row.scope_path.as_deref() != target)
        }) {
            return Err(AdapterError::TaskBusy(task_id));
        }
        let owner = paused.as_ref().map(|row| SyncRunId::from_uuid(row.id));
        let mut setup = self.prepare_run_for(task_id, opts, target, owner).await?;
        setup.paused = paused;
        if let Some(row) = setup.paused.as_ref() {
            setup.mode = row.mode()?;
        }
        if setup.paused.is_none() {
            let initial = if setup.mode == SyncRunMode::Incremental {
                serde_json::json!({"next_offset":0})
            } else {
                let path = target
                    .ok_or_else(|| AdapterError::Inconsistent("directory required".into()))?;
                let id = if path.is_empty() {
                    setup.task.remote_root_id().to_string()
                } else {
                    vane_db::repos::cloud_dirs::by_rel_path(&self.pool, task_id, path)
                        .await?
                        .ok_or_else(|| AdapterError::PathNotFound(path.into()))?
                        .dir_id
                };
                serde_json::to_value(vane_library::traversal::Checkpoint::seeded(
                    QueueEntry {
                        dir_id: id,
                        rel_path: path.into(),
                        depth: 0,
                    },
                    usize::from(self.policy().config.max_concurrent_dir_fetches),
                    path,
                ))?
            };
            let (video, meta) =
                media_files::baseline_counts_in_scope(&self.pool, task_id, target).await?;
            let row = sync_runs::start_with_checkpoint(
                &self.pool,
                task_id,
                setup.mode,
                u32::try_from(video).unwrap_or(u32::MAX),
                u32::try_from(meta).unwrap_or(u32::MAX),
                Some(&initial),
            )
            .await?;
            setup.admitted = sync_runs::get(&self.pool, row.id).await?;
        }
        if let Some(row) = setup.paused.as_ref().or(setup.admitted.as_ref())
            && let Some(id) = row
                .bfs_checkpoint
                .as_ref()
                .and_then(|cp| cp.get("target_dir_id"))
                .and_then(|v| v.as_str())
        {
            sqlx::query("UPDATE sync_runs SET requested_target_id=$2,scope_path=$3,scope_kind='subtree' WHERE id=$1")
                .bind(row.id).bind(id).bind(row.bfs_checkpoint.as_ref().and_then(|cp|cp.get("target")).and_then(|p|p.as_str())).execute(&self.pool).await.map_err(vane_db::DbError::from)?;
            let row = sync_runs::get(&self.pool, SyncRunId::from_uuid(row.id)).await?;
            if setup.paused.is_some() {
                setup.paused = row;
            } else {
                setup.admitted = row;
            }
        }
        setup.allow_cleanup = opts.mode == SyncRunMode::Full;
        self.run_with_guard(setup, guard).await
    }

    /// Construct an explicit current event batch fixture.
    pub async fn reserve_event_fixture(
        self: &Arc<Self>,
        task: TaskId,
        request: vane_library::events::EventBatch,
    ) -> Result<ReservedRun> {
        request
            .validate()
            .map_err(|e| AdapterError::RepairSelection(e.to_string()))?;
        let capacity = self
            .capacity
            .try_acquire()
            .map_err(AdapterError::Capacity)?;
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
            return Err(AdapterError::TaskBusy(task));
        }
        if !setup.driver.capabilities().ancestor_chain {
            return Err(AdapterError::Unsupported(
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
