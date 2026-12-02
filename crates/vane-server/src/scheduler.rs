//! Built-in periodic scheduler (architecture.md §6.1, §2.1, §7.1): every tick
//! it resumes `PAUSED_COOLDOWN` runs whose cooldown has elapsed (also without
//! a cron), fires tasks whose `cron_expr` (full scans) or
//! `incremental_cron_expr` (P2-1.3) is due, and watches refresh-token expiry
//! (30-day warning window, then `REAUTH_REQUIRED`).
//!
//! Two independent schedules per task, each with its own cached slot: a
//! changed expression is re-parsed on the next tick, a cleared one drops its
//! slot. A paused run always wins — the task is resumed and neither schedule
//! dispatches anything new on top of it.
//!
//! Runs are spawned through [`crate::app::RunRegistry`] so graceful shutdown
//! can wait for them; an in-memory set prevents dispatching the same task
//! twice while a run is in flight (the advisory lock remains the real guard).

use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, NaiveDate, Utc};
use cron::Schedule;
use tokio::sync::watch;
use vane_core::{
    enums::SyncRunMode,
    ids::{AccountId, TaskId},
};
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
    /// The expression this entry was parsed from (hot reload on change).
    expr: String,
    /// `None` when the expression failed to parse (logged once, never fires).
    schedule: Option<Schedule>,
    next_due: Option<DateTime<Utc>>,
}

/// Which of a task's two schedules an entry belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// `cron_expr`: full scans.
    Full,
    /// `incremental_cron_expr`: incremental runs (P2-1.3).
    Incremental,
}

impl Slot {
    fn column(self) -> &'static str {
        match self {
            Self::Full => "cron_expr",
            Self::Incremental => "incremental_cron_expr",
        }
    }

    fn mode(self) -> SyncRunMode {
        match self {
            Self::Full => SyncRunMode::Full,
            Self::Incremental => SyncRunMode::Incremental,
        }
    }
}

impl CronEntry {
    /// Parse `expr` for `task`; an invalid expression is logged once and
    /// leaves an entry that never fires.
    fn parse(task: TaskId, slot: Slot, expr: &str) -> Self {
        let column = slot.column();
        let schedule = normalize_cron(column, expr)
            .and_then(|n| parse_cron(column, &n))
            .map_err(|err| {
                tracing::error!(task = %task, expr, error = %err, "invalid {column}; task will never be scheduled on it");
                err
            })
            .ok();
        Self {
            expr: expr.to_owned(),
            schedule,
            next_due: None,
        }
    }
}

/// Normalise a cron expression for the `cron` crate, which wants 6 or 7
/// fields (seconds first): the familiar 5-field form is prefixed with `0 `,
/// anything else is validated as is. The stored form is always the normalised
/// one so the scheduler and the Admin API agree on what a task means.
///
/// `field` names the column being validated (`cron_expr` or
/// `incremental_cron_expr`) so a `400` points at the key the client sent.
pub(crate) fn normalize_cron(field: &str, raw: &str) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let fields: Vec<&str> = trimmed.split_whitespace().collect();
    let normalized = match fields.len() {
        5 => format!("0 {trimmed}"),
        6 | 7 => trimmed.to_owned(),
        n => {
            return Err(format!(
                "{field} must have 5, 6 or 7 fields (got {n}): {trimmed:?}"
            ));
        }
    };
    parse_cron(field, &normalized)?;
    Ok(normalized)
}

fn parse_cron(field: &str, expr: &str) -> std::result::Result<Schedule, String> {
    expr.parse::<Schedule>()
        .map_err(|e| format!("invalid {field} {expr:?}: {e}"))
}

/// The periodic scheduler.
pub struct Scheduler {
    app: Arc<App>,
    cfg: SchedulerConfig,
    /// Cached slots of `cron_expr`, by task.
    cron: Mutex<HashMap<TaskId, CronEntry>>,
    /// Cached slots of `incremental_cron_expr`, by task (P2-1.3).
    cron_incremental: Mutex<HashMap<TaskId, CronEntry>>,
    warned: Mutex<HashMap<AccountId, NaiveDate>>,
    running: Arc<Mutex<HashSet<TaskId>>>,
}

/// Removes the task from the scheduler's in-memory `running` set however the
/// spawned run ends (completion, abort or panic), so a panicking run can
/// never leave the task marked as in flight until restart.
struct RunningGuard(Arc<Mutex<HashSet<TaskId>>>, TaskId);

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.1);
    }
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
            cron_incremental: Mutex::new(HashMap::new()),
            warned: Mutex::new(HashMap::new()),
            running: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Tasks currently dispatched by this scheduler.
    #[must_use]
    pub fn running(&self) -> usize {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Diagnostics: how many `cron_expr` (full-scan) slots are currently
    /// cached. Entries are dropped on the tick after a task's expression is
    /// cleared or the task is deleted. The incremental schedule has its own
    /// cache ([`Self::cached_incremental`]).
    #[must_use]
    pub fn cached_crons(&self) -> usize {
        self.cron.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Cached `incremental_cron_expr` slots (P2-1.3), with the same lifecycle
    /// as [`Self::cached_crons`].
    #[must_use]
    pub fn cached_incremental(&self) -> usize {
        self.cron_incremental
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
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
        // Tasks that still carry an expression keep their cached slot.
        let mut with_cron: HashSet<TaskId> = HashSet::new();
        let mut with_incremental: HashSet<TaskId> = HashSet::new();
        for task in sync_tasks::list(&self.app.pool).await? {
            if task.cron_expr().is_some() {
                with_cron.insert(task.id());
            }
            if task.incremental_cron_expr().is_some() {
                with_incremental.insert(task.id());
            }
            if !task.enabled() || self.is_running_inner(task.id()) {
                continue;
            }
            // A REAUTH_REQUIRED / DISABLED account cannot run anything: skip
            // it quietly instead of dispatching a run that fails every tick.
            let account = accounts::get(&self.app.pool, task.account_id())
                .await?
                .ok_or_else(|| {
                    crate::ServerError::Inconsistent(format!(
                        "account {} missing",
                        task.account_id()
                    ))
                })?;
            if account.status != vane_core::enums::AccountStatus::Active.as_str() {
                tracing::debug!(task = %task.id(), status = %account.status, "account not ACTIVE; task not dispatched");
                continue;
            }
            let cooling = accounts::quota_state(&self.app.pool, task.account_id())
                .await?
                .and_then(|q| q.sync_cooldown_until)
                .is_some_and(|until| until > now);
            if cooling {
                continue;
            }
            // Priority rule: a paused run is resumed in its own mode and
            // neither schedule layers a new run on top of it.
            if sync_runs::paused_run(&self.app.pool, task.id())
                .await?
                .is_some()
            {
                self.spawn_run(
                    task.id(),
                    RunOptions {
                        force: true,
                        nowait: false,
                        mode: SyncRunMode::Full,
                    },
                    "resuming PAUSED_COOLDOWN run",
                );
                continue;
            }
            for slot in [Slot::Incremental, Slot::Full] {
                let Some(expr) = match slot {
                    Slot::Full => task.cron_expr(),
                    Slot::Incremental => task.incremental_cron_expr(),
                }
                .map(str::to_owned) else {
                    continue;
                };
                if self.cron_due(slot, task.id(), &expr) {
                    self.spawn_run(
                        task.id(),
                        RunOptions {
                            mode: slot.mode(),
                            ..RunOptions::default()
                        },
                        match slot {
                            Slot::Full => "cron due",
                            Slot::Incremental => "incremental cron due",
                        },
                    );
                    break;
                }
            }
        }
        // A cleared expression (or a deleted task) drops its cached slot, so
        // a re-added expression never inherits a stale `next_due`.
        self.cron
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|task, _| with_cron.contains(task));
        self.cron_incremental
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|task, _| with_incremental.contains(task));
        Ok(())
    }

    fn is_running_inner(&self, task: TaskId) -> bool {
        self.running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&task)
    }

    /// Whether the task's expression of `slot` is due now (and record the
    /// next slot). The entry is rebuilt whenever the stored expression
    /// changes — an Admin API `PATCH` takes effect on the next tick without a
    /// restart — and, as on first sight, a new expression only fires at its
    /// next slot.
    fn cron_due(&self, slot: Slot, task: TaskId, expr: &str) -> bool {
        let cache = if slot == Slot::Full {
            &self.cron
        } else {
            &self.cron_incremental
        };
        let mut cron = cache.lock().unwrap_or_else(|e| e.into_inner());
        let entry = match cron.entry(task) {
            Entry::Occupied(e) if e.get().expr == expr => e.into_mut(),
            // Changed expression: re-parse and start waiting for the next slot.
            Entry::Occupied(mut e) => {
                *e.get_mut() = CronEntry::parse(task, slot, expr);
                e.into_mut()
            }
            // Fresh task.
            Entry::Vacant(e) => e.insert(CronEntry::parse(task, slot, expr)),
        };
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
            let _guard = RunningGuard(running, task);
            match engine.run_task(task, opts).await {
                Ok(outcome) => tracing::info!(task = %task, reason = why, status = ?outcome.report().status, "scheduled sync run finished"),
                Err(e) => tracing::warn!(task = %task, reason = why, error = %e, "scheduled sync run failed"),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_field_cron_is_normalised_and_invalid_expressions_are_refused() {
        assert_eq!(
            normalize_cron("cron_expr", "*/30 * * * *").unwrap(),
            "0 */30 * * * *"
        );
        assert_eq!(
            normalize_cron("cron_expr", "  0 5 * * * *  ").unwrap(),
            "0 5 * * * *"
        );
        assert_eq!(
            normalize_cron("cron_expr", "0 0 3 1 * * 2027").unwrap(),
            "0 0 3 1 * * 2027"
        );
        assert_eq!(
            normalize_cron("cron_expr", "   ").unwrap(),
            "",
            "blank clears"
        );
        let err = normalize_cron("cron_expr", "every tuesday").unwrap_err();
        assert!(err.contains("5, 6 or 7 fields"), "{err}");
        let err = normalize_cron("cron_expr", "* * * *").unwrap_err();
        assert!(err.contains("5, 6 or 7 fields"), "{err}");
        let err = normalize_cron("cron_expr", "99 * * * * *").unwrap_err();
        assert!(err.contains("invalid cron_expr"), "{err}");
        let err = normalize_cron("cron_expr", "0 0 3 * * 8").unwrap_err();
        assert!(err.contains("invalid cron_expr"), "{err}");
    }

    #[test]
    fn cron_errors_name_the_field_being_validated() {
        // The same grammar serves two columns; a 400 must point at the key
        // the client actually sent.
        let err = normalize_cron("incremental_cron_expr", "* * * *").unwrap_err();
        assert!(
            err.contains("incremental_cron_expr must have 5, 6 or 7 fields"),
            "{err}"
        );
        assert!(!err.contains("invalid cron_expr"), "{err}");
        let err = normalize_cron("incremental_cron_expr", "99 * * * * *").unwrap_err();
        assert!(err.contains("invalid incremental_cron_expr"), "{err}");
        // The string "cron_expr" is a substring of "incremental_cron_expr",
        // so assert on the word boundary too.
        assert!(!err.contains("invalid cron_expr "), "{err}");
        assert!(!err.contains(" cron_expr "), "{err}");
    }
}
