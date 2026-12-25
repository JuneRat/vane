//! Composition adapters for the media prewarm service and bounded jobs dispatcher.
use crate::{AccountDirectory, App, PgAccountDirectory};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use time::OffsetDateTime;
use tokio::sync::watch;
use vane_cloud::enums::AccountStatus;
use vane_core::{
    ids::{AccountId, PlayKey, TaskId},
    strm,
};
use vane_db::{LockDomain, repos::prewarm};
use vane_library_adapter::quota::Refusal;
pub use vane_media::prewarm::{PrewarmError, Progress, Status};
use vane_media::{
    metadata::Source as MediaSource,
    prewarm::{
        EnvironmentError, PrewarmEnvironment, PrewarmPolicy, PrewarmService, PrewarmWorkStore,
        ResourceState, WorkMode,
    },
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub auto_new: bool,
    pub cron_expr: String,
    pub interval_secs: u32,
    pub max_items: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self::from_policy(&PrewarmPolicy::default())
    }
}
impl Settings {
    fn from_policy(p: &PrewarmPolicy) -> Self {
        Self {
            enabled: p.enabled(),
            auto_new: false,
            cron_expr: p.cron_expr().into(),
            interval_secs: p.interval_secs(),
            max_items: p.max_items(),
        }
    }
    pub(crate) fn validate(self) -> Result<PrewarmPolicy, String> {
        let policy = PrewarmPolicy::new(
            self.enabled,
            self.cron_expr,
            self.interval_secs,
            self.max_items,
        )
        .map_err(|e| e.to_string())?;
        policy
            .next_schedule(OffsetDateTime::now_utc())
            .map_err(|e| e.to_string())?;
        Ok(policy)
    }
}

#[derive(Serialize)]
pub struct View {
    pub config: Settings,
    pub manual_requested: bool,
    pub automatic_pending: i64,
    pub automatic_failed: i64,
    pub automatic_warmed: u64,
    pub automatic_skipped: u64,
    pub state: Progress,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_run_at: Option<OffsetDateTime>,
}
pub async fn view(pool: &sqlx::PgPool, task: TaskId) -> Result<View, PrewarmError> {
    match prewarm::get(pool, task)
        .await
        .map_err(|_| PrewarmError::Storage)?
    {
        Some(r) => {
            let (pending, failed) = prewarm::queue_counts(pool, task)
                .await
                .map_err(|_| PrewarmError::Storage)?;
            Ok(View {
                config: Settings {
                    auto_new: r.auto_new,
                    ..Settings::from_policy(&r.policy().map_err(|_| PrewarmError::Storage)?)
                },
                manual_requested: r.manual_requested,
                automatic_pending: pending,
                automatic_failed: failed,
                automatic_warmed: r.state["automatic"]["warmed"].as_u64().unwrap_or_default(),
                automatic_skipped: r.state["automatic"]["skipped"].as_u64().unwrap_or_default(),
                state: r.progress().map_err(|_| PrewarmError::Storage)?,
                next_run_at: r.next_run_at,
            })
        }
        None => Ok(View {
            config: Settings::default(),
            manual_requested: false,
            automatic_pending: 0,
            automatic_failed: 0,
            automatic_warmed: 0,
            automatic_skipped: 0,
            state: Progress::default(),
            next_run_at: None,
        }),
    }
}
pub fn next_schedule(
    policy: &PrewarmPolicy,
    now: OffsetDateTime,
) -> Result<OffsetDateTime, PrewarmError> {
    policy
        .next_schedule(now)
        .map_err(|_| PrewarmError::Schedule)
}

struct Environment<'a>(&'a App);
#[async_trait::async_trait]
impl PrewarmEnvironment for Environment<'_> {
    async fn resources(
        &self,
        account: AccountId,
        play_key: Option<&PlayKey>,
    ) -> Result<ResourceState, EnvironmentError> {
        let info = PgAccountDirectory::new(self.0.pool.clone())
            .info(account)
            .await
            .map_err(|_| EnvironmentError)?;
        if info.status() != AccountStatus::Active {
            return Ok(ResourceState::Inactive);
        }
        self.0
            .governor
            .configure_versioned(account, info.quota_revision(), info.limits());
        self.0.governor.seed_cooldowns(
            account,
            info.sync_cooldown_until(),
            info.playback_cooldown_until(),
        );
        if let Some(key) = play_key
            && self.0.proxy.playback().is_active(&(
                vane_db::repos::account_auth::required_identity(&self.0.pool, account)
                    .await
                    .map_err(|_| EnvironmentError)?,
                key.clone(),
            ))
        {
            return Ok(ResourceState::Wait(Duration::from_secs(5)));
        }
        Ok(match self.0.governor.check_background(account) {
            Ok(()) => ResourceState::Ready,
            Err(
                Refusal::RetryAt(delay)
                | Refusal::CircuitOpen {
                    retry_after: delay, ..
                },
            ) => ResourceState::Wait(delay),
        })
    }
    fn playing(
        &self,
        server: vane_core::ids::MediaServerId,
        item: &str,
        source: &strm::PlayRef,
    ) -> bool {
        self.0.proxy.playback().busy(
            server,
            item,
            &(source.user_id.clone(), source.play_key.clone()),
        )
    }
    fn play_ref(&self, source: &MediaSource) -> Option<strm::PlayRef> {
        let cfg = self.0.cfg();
        let path = source.path()?;
        std::iter::once(&cfg.internal_base)
            .chain(cfg.internal_base_aliases.iter())
            .find_map(|base| {
                path.strip_prefix(base.as_str())
                    .and_then(|tail| strm::parse_p_path(tail).ok())
            })
    }
    fn schedule_refresh(&self, task: TaskId) {
        if let Some(notifier) = &self.0.engine.notifier {
            notifier.schedule(task);
        }
    }
}

async fn execute(app: &App, task: TaskId, mode: Option<WorkMode>) -> Result<(), PrewarmError> {
    if !vane_db::repos::recovery::allowed(&app.pool)
        .await
        .map_err(|_| PrewarmError::Storage)?
    {
        return Ok(());
    }
    let Ok(_capacity) = app.background.prewarm.try_acquire() else {
        return Ok(());
    };
    let Some(lock) = app
        .locks
        .try_acquire(LockDomain::Prewarm, task.as_uuid())
        .await
        .map_err(|_| PrewarmError::Storage)?
    else {
        return Ok(());
    };
    let store = vane_db::PgPrewarmStore::new(app.pool.clone(), app.key.clone());
    let registry = vane_db::PgMediaRegistry::new(app.pool.clone(), app.key.clone());
    let environment = Environment(app);
    let service = PrewarmService::new(&store, &registry, &environment, app.media_control.as_ref());
    let result = match mode {
        Some(WorkMode::Scheduled) => service.scheduled(task).await,
        Some(WorkMode::Automatic) => service.automatic(task).await,
        None => service.step(task).await,
    };
    lock.unlock().await.map_err(|_| PrewarmError::Storage)?;
    result
}

pub async fn step(app: &App, task: TaskId) -> Result<(), PrewarmError> {
    execute(app, task, Some(WorkMode::Scheduled)).await
}
pub async fn targeted_step(app: &App, task: TaskId) -> Result<(), PrewarmError> {
    execute(app, task, Some(WorkMode::Automatic)).await
}

/// A weak composition root; queued keys never retain task rows, connections or permits.
pub struct Source(Weak<App>);
#[async_trait::async_trait]
impl vane_jobs::Handler for Source {
    type Key = TaskId;
    fn running_limit(&self) -> Option<usize> {
        Some(
            self.0
                .upgrade()
                .map_or(0, |app| app.cfg().resources.params().prewarm_running),
        )
    }
    async fn next_delay(&self) -> Result<std::time::Duration, vane_jobs::DispatchError> {
        let app = self.0.upgrade().ok_or(vane_jobs::DispatchError)?;
        vane_db::repos::prewarm::next_delay(&app.pool)
            .await
            .map_err(|_| vane_jobs::DispatchError)
    }
    async fn select(
        &self,
        limit: usize,
        excluded: &[TaskId],
    ) -> Result<Vec<TaskId>, vane_jobs::DispatchError> {
        let Some(app) = self.0.upgrade() else {
            return Ok(Vec::new());
        };
        vane_db::PgPrewarmStore::new(app.pool.clone(), app.key.clone())
            .candidates(limit, excluded)
            .await
            .map_err(|_| vane_jobs::DispatchError)
    }
    async fn run(&self, task: TaskId) -> Result<(), vane_jobs::DispatchError> {
        let Some(app) = self.0.upgrade() else {
            return Ok(());
        };
        execute(&app, task, None).await.map_err(|error| {
            tracing::warn!(%task,%error,"prewarm attempt deferred");
            vane_jobs::DispatchError
        })
    }
}

pub fn dispatcher(
    app: &Arc<App>,
) -> Result<Arc<vane_jobs::BoundedDispatcher<Source>>, vane_jobs::DispatchError> {
    // Key-only dispatcher ceiling; live resource admission below controls actual work.
    Ok(Arc::new(vane_jobs::BoundedDispatcher::new(
        Arc::new(Source(Arc::downgrade(app))),
        16,
        16,
    )?))
}

pub fn spawn(app: Arc<App>, mut shutdown: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if *shutdown.borrow() {
            return;
        }
        let Ok(source) = dispatcher(&app) else {
            tracing::warn!("prewarm dispatcher unavailable");
            return;
        };
        let worker =
            vane_jobs::Worker::spawn_with_signal(source.clone(), app.prewarm_signal.clone());
        let _ = shutdown.changed().await;
        worker.stop();
        worker
            .join(tokio::time::Instant::now() + Duration::from_secs(5))
            .await;
        source.shutdown().await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_decode_defaults_and_validate_partial_updates() {
        let defaults: Settings = serde_json::from_str("{}").unwrap();
        assert!(!defaults.auto_new);
        assert_eq!(defaults.validate().unwrap(), PrewarmPolicy::default());
        for raw in [
            r#"{"cron_expr":"0 0 0 1 1 * 2020"}"#,
            r#"{"interval_secs":9}"#,
            r#"{"max_items":1001}"#,
        ] {
            assert!(
                serde_json::from_str::<Settings>(raw)
                    .unwrap()
                    .validate()
                    .is_err(),
                "{raw}"
            );
        }
    }
}
