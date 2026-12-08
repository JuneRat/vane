//! Periodic maintenance and durable incremental cron admission. The library
//! worker owns execution/recovery; legacy paused runs are never adopted here.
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
pub(crate) use vane_library::schedule::normalize as normalize_cron;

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
        let cfg = self.app.cfg();
        for result in [
            vane_db::repos::library_observations::prune_details(
                &self.app.pool,
                cfg.sync_runs_retention_days,
                cfg.sync_runs_retention_count,
            )
            .await,
            vane_db::repos::organizer_executions::prune_audit_details(
                &self.app.pool,
                cfg.sync_runs_retention_days,
                cfg.sync_runs_retention_count,
            )
            .await,
        ] {
            match result {
                Ok(rows) if rows > 0 => {
                    tracing::info!(rows, "expired business history detail archived")
                }
                Err(_) => tracing::warn!("business history archive failed"),
                _ => {}
            }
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
