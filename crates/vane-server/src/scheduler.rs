//! Built-in periodic scheduler (architecture.md §6.1, §2.1, §7.1): every tick
//! it resumes `PAUSED_COOLDOWN` runs whose cooldown has elapsed (also without
//! a cron), fires tasks whose `cron_expr` is due, and watches refresh-token
//! expiry (30-day warning window, then `REAUTH_REQUIRED`).
//!
//! Runs are spawned through [`crate::app::RunRegistry`] so graceful shutdown
//! can wait for them; an in-memory set prevents dispatching the same task
//! twice while a run is in flight (the advisory lock remains the real guard).

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, NaiveDate, Utc};
use cron::Schedule;
use tokio::sync::watch;
use vane_core::ids::{AccountId, TaskId};
use vane_db::repos::{accounts, sync_runs, sync_tasks};
use vane_sync::{RunOptions, SyncEngine};

use crate::App;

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

#[derive(Default)]
struct CronEntry {
    /// `None` when the expression failed to parse (logged once, never fires).
    schedule: Option<Schedule>,
    next_due: Option<DateTime<Utc>>,
}

/// The periodic scheduler.
pub struct Scheduler {
    app: Arc<App>,
    cfg: SchedulerConfig,
    cron: Mutex<HashMap<TaskId, CronEntry>>,
    warned: Mutex<HashMap<AccountId, NaiveDate>>,
    running: Arc<Mutex<HashSet<TaskId>>>,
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
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(scheduler.cfg.tick) => scheduler.tick().await,
                    _ = shutdown.changed() => break,
                }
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
            cron: Mutex::new(HashMap::new()),
            warned: Mutex::new(HashMap::new()),
            running: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Tasks currently dispatched by this scheduler.
    #[must_use]
    pub fn running(&self) -> usize {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Whether this scheduler currently has a run in flight for `task`.
    #[must_use]
    pub fn is_running(&self, task: TaskId) -> bool {
        self.is_running_inner(task)
    }

    /// One pass: refresh-token expiry housekeeping, then dispatch.
    pub async fn tick(&self) {
        if let Err(e) = self.refresh_expiries().await {
            tracing::warn!(error = %e, "refresh-token expiry check failed");
        }
        if let Err(e) = self.dispatch().await {
            tracing::warn!(error = %e, "scheduler dispatch failed");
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
        let now = time::OffsetDateTime::now_utc();
        for task in sync_tasks::list(&self.app.pool).await? {
            if !task.enabled() || self.is_running_inner(task.id()) {
                continue;
            }
            let cooling = accounts::quota_state(&self.app.pool, task.account_id())
                .await?
                .and_then(|q| q.sync_cooldown_until)
                .is_some_and(|until| until > now);
            if cooling {
                continue;
            }
            if sync_runs::paused_run(&self.app.pool, task.id())
                .await?
                .is_some()
            {
                self.spawn_run(
                    task.id(),
                    RunOptions {
                        force: true,
                        nowait: false,
                    },
                    "resuming PAUSED_COOLDOWN run",
                );
                continue;
            }
            let Some(expr) = task.cron_expr().map(str::to_owned) else {
                continue;
            };
            if self.cron_due(task.id(), &expr) {
                self.spawn_run(task.id(), RunOptions::default(), "cron due");
            }
        }
        Ok(())
    }

    fn is_running_inner(&self, task: TaskId) -> bool {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&task)
    }

    /// Whether the task's cron expression is due now (and record the next slot).
    fn cron_due(&self, task: TaskId, expr: &str) -> bool {
        let mut cron = self.cron.lock().unwrap_or_else(|e| e.into_inner());
        let entry = cron.entry(task).or_insert_with(|| {
            let schedule = match expr.parse::<Schedule>() {
                Ok(s) => Some(s),
                Err(e) => {
                    tracing::error!(task = %task, expr, error = %e, "invalid cron_expr; task will never be scheduled");
                    None
                }
            };
            CronEntry {
                schedule,
                next_due: None,
            }
        });
        let Some(schedule) = &entry.schedule else {
            return false;
        };
        let now = Utc::now();
        match entry.next_due {
            None => {
                entry.next_due = schedule.after(&now).next();
                false
            }
            Some(due) if now >= due => {
                entry.next_due = schedule.after(&now).next();
                true
            }
            Some(_) => false,
        }
    }

    fn spawn_run(&self, task: TaskId, opts: RunOptions, why: &'static str) {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(task);
        let engine: Arc<SyncEngine> = Arc::clone(&self.app.engine);
        let running = Arc::clone(&self.running);
        self.app.runs.spawn(async move {
            match engine.run_task(task, opts).await {
                Ok(outcome) => tracing::info!(task = %task, reason = why, status = ?outcome.report().status, "scheduled sync run finished"),
                Err(e) => tracing::warn!(task = %task, reason = why, error = %e, "scheduled sync run failed"),
            }
            running.lock().unwrap_or_else(|e| e.into_inner()).remove(&task);
        });
    }
}
