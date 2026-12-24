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
    next_cleanup: Mutex<Option<(u32, u32, tokio::time::Instant)>>,
    next_expiry_check: Mutex<time::OffsetDateTime>,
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
            let mut rotation = tokio::time::Instant::now();
            loop {
                tokio::select! {
                _ = tokio::time::sleep_until(rotation) => {
                    let seconds = match crate::library::rotate(&scheduler.app, 32).await {
                        Ok(true) => 2,
                        Ok(false) => 60,
                        Err(_) => { tracing::warn!("directory rotation admission deferred"); 10 }
                    };
                    rotation = tokio::time::Instant::now()+Duration::from_secs(seconds);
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
            next_cleanup: Mutex::new(None),
            next_expiry_check: Mutex::new(time::OffsetDateTime::UNIX_EPOCH),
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
        let days = cfg.sync_runs_retention_days;
        let count = cfg.sync_runs_retention_count;
        let now = tokio::time::Instant::now();
        let cleanup = self
            .next_cleanup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none_or(|(d, c, at)| (days, count) != (d, c) || at <= now);
        if cleanup {
            let mut more = false;
            if let Err(e) = vane_db::repos::events::cleanup(&self.app.pool).await {
                tracing::warn!(error=%e,"event history cleanup failed");
            }
            match vane_db::repos::library_observations::prune_details(
                &self.app.pool,
                cfg.sync_runs_retention_days,
                cfg.sync_runs_retention_count,
            )
            .await
            {
                Ok(rows) if rows > 0 => {
                    more = true;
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
                Ok(rows) if rows > 0 => {
                    more = true;
                    tracing::info!(rows, "expired sync history cleaned")
                }
                Err(_) => tracing::warn!("sync history cleanup failed"),
                _ => {}
            }
            let interval = if more {
                self.cfg.tick
            } else {
                Duration::from_secs(1800)
            };
            *self.next_cleanup.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((days, count, now + interval));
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
        if now
            < *self
                .next_expiry_check
                .lock()
                .unwrap_or_else(|e| e.into_inner())
        {
            return Ok(());
        }
        // Recheck sooner for a known upcoming expiry. On database errors the
        // deadline stays due, so the next maintenance tick can retry.
        let mut next = now + time::Duration::minutes(15);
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
            if account.refresh_token_expires_at > now {
                next = next.min(account.refresh_token_expires_at);
            }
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
                    "cloud account refresh token expires soon"
                );
            }
        }
        *self
            .next_expiry_check
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = next;
        Ok(())
    }

    async fn dispatch(&self) -> crate::Result<()> {
        let revision = crate::library::revision(&self.app);
        let store = PgStore(self.app.pool.clone());
        let now = Utc::now().timestamp();
        for task in vane_db::repos::library_cron::due_tasks(&self.app.pool, now).await? {
            if self.app.runs.is_closed() {
                break;
            }
            match store.poll(task, &revision, now).await {
                Ok(Some(request)) => {
                    self.app.wake_library();
                    tracing::info!(task=%task,request=%request.id(),"cron request admitted")
                }
                Ok(None) => {}
                Err(_) => tracing::warn!(task=%task,"cron request admission deferred"),
            }
        }
        Ok(())
    }

    async fn dispatch_output_catchups(&self) -> crate::Result<()> {
        let revision = crate::library::revision(&self.app);
        let store = PgStore(self.app.pool.clone());
        let ids = sync_tasks::outputs_needing_catchup(&self.app.pool, 16).await?;
        for id in ids {
            if self.app.runs.is_closed()
                || !vane_db::repos::recovery::allowed(&self.app.pool)
                    .await
                    .unwrap_or(false)
            {
                break;
            }
            if vane_db::repos::library_requests::has_unsettled_for_task(&self.app.pool, id)
                .await
                .unwrap_or(true)
            {
                continue;
            }
            let Ok((binding, enabled)) =
                vane_db::repos::library_requests::binding(&self.app.pool, id, revision.clone())
                    .await
            else {
                continue;
            };
            if !enabled {
                continue;
            }
            let task_id = vane_core::ids::TaskId::from_uuid(id);
            let Ok(Some(task)) = sync_tasks::get(&self.app.pool, task_id).await else {
                continue;
            };
            match self
                .app
                .engine
                .open_task_root(task_id, task.local_root().as_str())
                .await
            {
                Ok(_root) => {}
                Err(vane_library_adapter::AdapterError::LocalRootUnavailable(..)) => {
                    tracing::warn!(
                        output_task = %id,
                        "output catchup deferred: local output mount unavailable"
                    );
                    continue;
                }
                Err(vane_library_adapter::AdapterError::LocalOwnershipConflict(_)) => {
                    tracing::warn!(
                        output_task = %id,
                        "output catchup deferred: local output root identity mismatch; inspect mount or confirm recovery"
                    );
                    continue;
                }
                Err(err) => {
                    tracing::warn!(
                        output_task = %id,
                        error = %err,
                        "output catchup deferred: cannot inspect local output root"
                    );
                    continue;
                }
            }
            let Ok(reader) = crate::library::CloudReader::new(&self.app, binding.account_id).await
            else {
                tracing::warn!(output_task = %id, "output catchup deferred: cloud access unavailable");
                continue;
            };
            let options = vane_library::ManualOptions {
                mode: vane_library::ManualMode::Full,
                force: false,
            };
            let key = format!("output-catchup:{}", uuid::Uuid::now_v7());
            match tokio::time::timeout(
                Duration::from_secs(30),
                vane_library::accept_manual(&store, &reader, &key, binding, String::new(), options),
            )
            .await
            {
                Ok(Ok(request)) => {
                    self.app.wake_library();
                    if let Err(err) =
                        sync_tasks::clear_output_catchup(&self.app.pool, task_id).await
                    {
                        tracing::warn!(output_task = %id, error = %err, "failed to clear output catchup flag");
                    }
                    tracing::info!(
                        output_task = %id,
                        request = %request.id(),
                        "admitted durable full upsert catchup request for output"
                    );
                }
                Ok(Err(err)) => {
                    tracing::warn!(
                        output_task = %id,
                        error = %err,
                        "output catchup admission deferred"
                    );
                }
                Err(_) => {
                    tracing::warn!(output_task = %id, "output catchup admission timed out");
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
