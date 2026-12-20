//! Periodic maintenance and durable incremental cron admission. The library
//! worker owns execution and recovery of fixed requests.
use crate::App;
use chrono::{NaiveDate, Utc};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;
use vane_core::ids::AccountId;
use vane_db::repos::{accounts, library_requests::PgStore, sync_tasks};
use vane_library::schedule::Store;

/// Deterministic 200–800 ms stagger derived from a task or rule UUID so
/// aligned periodic ticks do not fire simultaneous cloud bursts on the same
/// millisecond.
#[must_use]
pub(crate) fn deterministic_stagger(id: uuid::Uuid) -> Duration {
    let hash = blake3::hash(id.as_bytes());
    let sample = u16::from_le_bytes([hash.as_bytes()[0], hash.as_bytes()[1]]);
    Duration::from_millis(200 + u64::from(sample) % 601)
}

/// Scheduler knobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchedulerConfig {
    /// Period between passes (30–60 s).
    pub tick: Duration,
    /// How long before `refresh_token_expires_at` the daily warning starts.
    pub warn_window: time::Duration,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(30),
            warn_window: time::Duration::days(30),
        }
    }
}

/// The periodic scheduler.
pub struct Scheduler {
    app: Arc<App>,
    cfg: SchedulerConfig,
    checks: Arc<tokio::sync::Mutex<()>>,
    warned: Mutex<HashMap<AccountId, NaiveDate>>,
}

impl Scheduler {
    /// Run the scheduler until `shutdown` flips to `true`.
    pub fn spawn(
        app: Arc<App>,
        cfg: SchedulerConfig,
        mut shutdown: watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let scheduler = Self::new(app, cfg);
            tracing::info!(tick = ?scheduler.cfg.tick, "scheduler started");
            let mut maintenance = tokio::time::interval(scheduler.cfg.tick);
            maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut rotation = tokio::time::interval(Duration::from_secs(2));
            rotation.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                _ = rotation.tick() => {
                    if crate::library::rotate(&scheduler.app, 32).await.is_err() {
                        tracing::warn!("directory rotation admission deferred");
                    }
                }
                _ = maintenance.tick() => scheduler.tick().await,
                _ = shutdown.changed() => break}
            }
            tracing::info!("scheduler stopped");
        })
    }

    /// Build without spawning (tests call [`Scheduler::tick`] directly).
    #[must_use]
    pub fn new(app: Arc<App>, cfg: SchedulerConfig) -> Self {
        Self {
            app,
            cfg,
            checks: Default::default(),
            warned: Mutex::new(HashMap::new()),
        }
    }

    /// One pass: refresh-token expiry housekeeping, then dispatch.
    pub async fn tick(&self) {
        if !vane_db::repos::recovery::allowed(&self.app.pool)
            .await
            .unwrap_or(false)
        {
            return;
        }
        self.app.events.spawn_tick(Arc::clone(&self.app));
        if let Ok(guard) = self.checks.clone().try_lock_owned() {
            let app = self.app.clone();
            self.app.runs.spawn(async move {
                let _guard = guard;
                crate::organizer_workflow::scheduled_checks(&app).await;
            });
        }
        let cfg = self.app.cfg();
        match vane_db::repos::library_observations::prune_details(
            &self.app.pool,
            cfg.sync_runs_retention_days,
            cfg.sync_runs_retention_count,
        )
        .await
        {
            Ok(rows) if rows > 0 => {
                tracing::info!(rows, "expired business history detail archived")
            }
            Err(_) => tracing::warn!("business history archive failed"),
            _ => {}
        }
        match vane_db::repos::sync_runs::prune_history(
            &self.app.pool,
            cfg.sync_runs_retention_days,
            cfg.sync_runs_retention_count,
        )
        .await
        {
            Ok(rows) if rows > 0 => tracing::info!(rows, "expired sync history cleaned"),
            Err(_) => tracing::warn!("sync history cleanup failed"),
            _ => {}
        }
        if let Err(e) = self.refresh_expiries().await {
            tracing::warn!(error = %e, "refresh-token expiry check failed");
        }
        if let Err(e) = self.dispatch().await {
            tracing::warn!(error = %e, "scheduler dispatch failed");
        }
        if let Err(e) = self.dispatch_output_catchups().await {
            tracing::warn!(error = %e, "output catchup dispatch failed");
        }
    }

    async fn refresh_expiries(&self) -> crate::Result<()> {
        let now = time::OffsetDateTime::now_utc();
        let flipped = accounts::mark_expired_refresh_tokens(&self.app.pool, now).await?;
        if flipped > 0 {
            tracing::error!(
                flipped,
                "refresh tokens expired: accounts marked REAUTH_REQUIRED"
            );
        }
        let today = Utc::now().date_naive();
        for account in accounts::list(&self.app.pool).await? {
            let id = AccountId::from_uuid(account.id);
            let remaining = account.refresh_token_expires_at - now;
            if remaining > self.cfg.warn_window {
                continue;
            }
            let already = {
                let mut warned = self.warned.lock().unwrap_or_else(|e| e.into_inner());
                let already = warned.get(&id) == Some(&today);
                if !already {
                    warned.insert(id, today);
                }
                already
            };
            if !already {
                tracing::error!(
                    account = %id,
                    name = %account.name,
                    expires_at = %account.refresh_token_expires_at,
                    remaining_days = remaining.whole_days(),
                    "115 refresh token expires soon; re-authorize via POST /api/v1/accounts/115/device-code with target_account_id"
                );
            }
        }
        Ok(())
    }

    async fn dispatch(&self) -> crate::Result<()> {
        let revision = crate::library::revision(&self.app);
        let store = PgStore(self.app.pool.clone());
        for task in sync_tasks::list(&self.app.pool).await? {
            if self.app.runs.is_closed() {
                break;
            }
            if !task.enabled() || task.incremental_cron_expr().is_none() {
                continue;
            }
            match store
                .poll(task.id().as_uuid(), &revision, Utc::now().timestamp())
                .await
            {
                Ok(Some(request)) => {
                    tracing::info!(task=%task.id(),request=%request.id(),"cron request admitted")
                }
                Ok(None) => {}
                Err(_) => tracing::warn!(task=%task.id(),"cron request admission deferred"),
            }
        }
        Ok(())
    }

    async fn dispatch_output_catchups(&self) -> crate::Result<()> {
        let ids = sync_tasks::outputs_needing_catchup(&self.app.pool, 16).await?;
        for id in ids {
            if self.app.runs.is_closed() {
                break;
            }
            let task_id = vane_core::ids::TaskId::from_uuid(id);
            match self.app.engine.try_reserve_output_catchup(task_id).await {
                Ok(Some(run)) => {
                    let app = Arc::clone(&self.app);
                    let task_name = run.task_name().to_owned();
                    if let Err(run) = self.app.runs.spawn_with(run, move |run| async move {
                        let outcome = run.run().await;
                        match outcome {
                            Ok(vane_library_adapter::RunOutcome::Completed(report)) => {
                                let s = &report.stats;
                                app.notify_sync_completed(crate::alerts::SyncCompletedNotice {
                                    task_id: id,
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
                            Ok(_) | Err(_) => {
                                let _ = sync_tasks::mark_output_catchup(&app.pool, task_id).await;
                            }
                        }
                    }) {
                        let _ = run.abandon().await;
                        let _ = sync_tasks::mark_output_catchup(&self.app.pool, task_id).await;
                        break;
                    }
                    tracing::info!(
                        output_task = %id,
                        "dispatched automatic incremental catchup for busy output"
                    );
                }
                Ok(None)
                | Err(vane_library_adapter::AdapterError::TaskBusy(_))
                | Err(vane_library_adapter::AdapterError::Capacity(_)) => {}
                Err(err) => {
                    tracing::warn!(
                        output_task = %id,
                        error = %err,
                        "output catchup dispatch deferred"
                    );
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_stagger_stays_bounded_and_spreads_ids() {
        let a = uuid::Uuid::from_u128(1);
        let b = uuid::Uuid::from_u128(2);
        let sa = deterministic_stagger(a);
        let sb = deterministic_stagger(b);
        assert_eq!(sa, deterministic_stagger(a));
        assert!((Duration::from_millis(200)..=Duration::from_millis(800)).contains(&sa));
        assert!((Duration::from_millis(200)..=Duration::from_millis(800)).contains(&sb));
        assert_ne!(sa, sb);
    }
}
