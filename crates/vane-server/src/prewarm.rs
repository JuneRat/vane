//! Scheduled, resumable MediaInfo probes. Never writes media files or NFOs.
use crate::{AccountDirectory, App, PgAccountDirectory};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use time::OffsetDateTime;
use tokio::sync::watch;
use vane_core::{
    enums::{AccountStatus, FileCategory, FileStatus},
    ids::{MediaServerId, TaskId},
    strm,
};
use vane_db::{
    LockDomain,
    repos::{media_files, media_servers, prewarm, sync_tasks},
};
pub use vane_media::prewarm::{Progress, Status};
use vane_media::{
    MediaServer,
    prewarm::{
        Attempt, Failure, ManagedVideo, Ownership, PrewarmPolicy, ProgressError, VideoStoreError,
    },
};
use vane_media::{
    control::{ControlError, MediaControl, VideoQuery},
    http::MediaClient as Client,
    metadata::{Item, Source, complete},
};
use vane_sync::quota::Refusal;

#[derive(Debug, thiserror::Error)]
pub enum PrewarmError {
    #[error("prewarm database operation failed")]
    Database(#[from] vane_db::DbError),
    #[error(transparent)]
    Managed(#[from] VideoStoreError),
    #[error("prewarm media server request failed")]
    Transport,
    #[error("prewarm media server returned HTTP {0}")]
    Http(u16),
    #[error("invalid prewarm media server response")]
    Protocol,
    #[error("media tracks remain incomplete after probing")]
    Incomplete,
    #[error("invalid prewarm cron_expr")]
    Schedule,
}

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
    pub state: Progress,
    #[serde(with = "time::serde::rfc3339::option")]
    pub next_run_at: Option<OffsetDateTime>,
}
pub async fn view(pool: &sqlx::PgPool, task: TaskId) -> Result<View, PrewarmError> {
    match prewarm::get(pool, task).await? {
        Some(r) => Ok(View {
            config: Settings {
                auto_new: r.auto_new,
                ..Settings::from_policy(&r.policy()?)
            },
            manual_requested: r.manual_requested,
            automatic_pending: prewarm::target_count(pool, task).await?,
            state: r.progress()?,
            next_run_at: r.next_run_at,
        }),
        None => Ok(View {
            config: Settings::default(),
            manual_requested: false,
            automatic_pending: 0,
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

impl PrewarmError {
    fn failure(&self) -> Failure {
        match self {
            Self::Database(_) | Self::Managed(_) => Failure::Database,
            Self::Transport => Failure::Transport,
            Self::Http(status) => Failure::Http(*status),
            Self::Protocol => Failure::Protocol,
            Self::Incomplete => Failure::Incomplete,
            Self::Schedule => Failure::Schedule,
        }
    }
}

impl From<ControlError> for PrewarmError {
    fn from(error: ControlError) -> Self {
        match error {
            ControlError::Transport => Self::Transport,
            ControlError::Http(status) => Self::Http(status),
            ControlError::Protocol | ControlError::InvalidRequest => Self::Protocol,
        }
    }
}
impl From<ProgressError> for PrewarmError {
    fn from(error: ProgressError) -> Self {
        match error {
            ProgressError::InvalidTransition => Self::Protocol,
            ProgressError::Schedule(_) => Self::Schedule,
        }
    }
}
/// The scheduler owns this loop. Cancellation drops its lock guard; cursor and
/// retry deadline were persisted before submitting a probe.
pub fn spawn(app: Arc<App>, mut shutdown: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                () = async {
                    if let Err(e) = tick(&app).await { tracing::warn!(error=%e, "prewarm poll failed"); }
                    tokio::time::sleep(Duration::from_secs(5)).await;
                } => {}
            }
        }
    })
}

pub async fn tick(app: &App) -> Result<(), PrewarmError> {
    for task in prewarm::due(&app.pool).await? {
        if let Err(e) = step(app, task).await {
            tracing::warn!(task=%task, error=%e, "prewarm step failed");
        }
    }
    for task in prewarm::target_tasks(&app.pool).await? {
        if prewarm::waiting_refresh(&app.pool, task).await? {
            prewarm::defer_refresh(&app.pool, task).await?;
            if let Some(notifier) = &app.engine.notifier {
                notifier.schedule(task);
            }
        }
        if let Err(e) = targeted_step(app, task).await {
            tracing::warn!(task=%task, error=%e, "targeted prewarm step failed");
        }
    }
    Ok(())
}

async fn persist(
    app: &App,
    record: &prewarm::Record,
    progress: &Progress,
    next: OffsetDateTime,
) -> Result<bool, PrewarmError> {
    Ok(prewarm::save(&app.pool, record, Some(next), progress).await?)
}

/// Discovery reads bounded library pages; only an exact, active managed path
/// from this durable new-file queue can reach PlaybackInfo.
pub async fn targeted_step(app: &App, task_id: TaskId) -> Result<(), PrewarmError> {
    let Some(lock) = app
        .locks
        .try_acquire(LockDomain::Prewarm, task_id.as_uuid())
        .await?
    else {
        return Ok(());
    };
    let result = targeted_locked(app, &app.media_control, task_id).await;
    lock.unlock().await?;
    result
}

async fn targeted_locked(app: &App, client: &Client, task_id: TaskId) -> Result<(), PrewarmError> {
    let Some(record) = prewarm::get(&app.pool, task_id).await? else {
        return Ok(());
    };
    let now = OffsetDateTime::now_utc();
    if !record.auto_new || record.auto_next_at.is_some_and(|t| t > now) {
        return Ok(());
    }
    let Some(target) = prewarm::next_target(&app.pool, task_id).await? else {
        return Ok(());
    };
    let Some(task) = sync_tasks::get(&app.pool, task_id).await? else {
        return Ok(());
    };
    if !task.enabled() {
        return Ok(());
    }
    let Some(file) = media_files::get(
        &app.pool,
        vane_core::ids::MediaFileId::from_uuid(target.media_file_id),
    )
    .await?
    else {
        return Ok(());
    };
    if file.task_id() != task_id
        || file.category() != FileCategory::Video
        || file.status() != FileStatus::Active
        || !task.sync_options().includes_file(
            file.remote_rel_path(),
            file.category(),
            file.size_bytes(),
        )
    {
        if matches!(file.status(), FileStatus::Writing | FileStatus::Moving) {
            prewarm::defer_target(&app.pool, &record, &target, target.discovery_offset, false)
                .await?;
            return Ok(());
        }
        prewarm::finish_target(&app.pool, &record, &target).await?;
        return Ok(());
    }
    let Some(expected_video) = ManagedVideo::for_task(&task, &file) else {
        prewarm::finish_target(&app.pool, &record, &target).await?;
        return Ok(());
    };
    let bindings = media_servers::bindings_for_task(&app.pool, task_id).await?;
    let Some(binding) = bindings
        .iter()
        .find(|b| b.media_server_id == target.media_server_id)
    else {
        prewarm::finish_target(&app.pool, &record, &target).await?;
        return Ok(());
    };
    let Some(server) =
        media_servers::get(&app.pool, MediaServerId::from_uuid(target.media_server_id)).await?
    else {
        return Ok(());
    };
    let server = server.into_domain(&app.key)?;
    if !server.enabled() {
        return Ok(());
    }
    if recheck_target(
        app,
        &task,
        &server,
        binding.library_id.as_deref(),
        &record,
        true,
    )
    .await?
    .is_none()
        || app.governor.check_background(task.account_id()).is_err()
    {
        return Ok(());
    }
    if binding
        .library_id
        .as_deref()
        .is_some_and(|id| !vane_media::control::valid_library_id(id))
    {
        return Err(PrewarmError::Protocol);
    }
    let limit = record.policy()?.max_items().min(100);
    let query = VideoQuery::new(
        binding.library_id.as_deref(),
        u32::try_from(target.discovery_offset).map_err(|_| PrewarmError::Protocol)?,
        limit as u16,
    )?;
    let result = async {
        let permit = client.admit(server.id()).await?;
        if recheck_target(
            app,
            &task,
            &server,
            binding.library_id.as_deref(),
            &record,
            true,
        )
        .await?
        .is_none()
        {
            return Ok(Some(Outcome::Wait));
        }
        let page = client.videos(&permit, &server, &query).await?;
        drop(permit);
        if page.items().len() > limit as usize {
            return Err(PrewarmError::Protocol);
        }
        let count = page.items().len();
        let root = task.local_root().as_str().trim_end_matches('/');
        let matched = page.into_items().into_iter().find(|item| {
            item.path().is_some_and(|path| {
                let host = server
                    .map_item_path_to_host(path)
                    .unwrap_or_else(|| path.into());
                host.strip_prefix(root).and_then(|r| r.strip_prefix('/')) == file.local_rel_path()
            })
        });
        if let Some(item) = matched {
            let mut progress = Progress::default();
            return inspect_loaded_item(
                app,
                client,
                &task,
                &server,
                binding.library_id.as_deref(),
                &record,
                &mut progress,
                item,
                true,
                Some(&expected_video),
            )
            .await
            .map(Some);
        }
        let offset = if count < limit as usize {
            0
        } else {
            target.discovery_offset.saturating_add(count as i32)
        };
        prewarm::defer_target(&app.pool, &record, &target, offset, count < limit as usize).await?;
        Ok(None)
    }
    .await;
    match result {
        Ok(Some(Outcome::Skipped | Outcome::End | Outcome::Warmed { more: false })) => {
            prewarm::finish_target(&app.pool, &record, &target).await?;
        }
        Ok(Some(Outcome::Warmed { more: true } | Outcome::Wait)) => {
            prewarm::defer_target(&app.pool, &record, &target, target.discovery_offset, false)
                .await?;
        }
        Ok(None) => {}
        Err(error) => {
            prewarm::defer_target(&app.pool, &record, &target, target.discovery_offset, true)
                .await?;
            if target.attempts >= 5 {
                prewarm::finish_target(&app.pool, &record, &target).await?;
            }
            return Err(error);
        }
    }
    // Pace scheduled and automatic work through the same per-task deadline.
    prewarm::pace(
        &app.pool,
        &record,
        OffsetDateTime::now_utc() + time::Duration::seconds(i64::from(record.interval_secs)),
        true,
    )
    .await?;
    Ok(())
}

pub async fn step(app: &App, task_id: TaskId) -> Result<(), PrewarmError> {
    let Some(lock) = app
        .locks
        .try_acquire(LockDomain::Prewarm, task_id.as_uuid())
        .await?
    else {
        return Ok(());
    };
    let result = step_locked(app, &app.media_control, task_id).await;
    lock.unlock().await?;
    result
}

async fn step_locked(app: &App, client: &Client, task_id: TaskId) -> Result<(), PrewarmError> {
    let now = OffsetDateTime::now_utc();
    let Some(record) = prewarm::get(&app.pool, task_id).await? else {
        return Ok(());
    };
    let policy = record.policy()?;
    if (!policy.enabled() && !record.manual_requested)
        || !record.next_run_at.is_some_and(|t| t <= now)
        || record.auto_next_at.is_some_and(|t| t > now)
    {
        return Ok(());
    }
    let Some(task) = sync_tasks::get(&app.pool, task_id).await? else {
        return Ok(());
    };
    if !task.enabled() {
        return Ok(());
    }
    let mut state = record.progress()?;
    state.begin(&policy, now)?;
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(task.account_id())
        .await
        .map_err(|_| PrewarmError::Protocol)?;
    if info.status != AccountStatus::Active {
        return Ok(());
    }
    app.governor.configure(task.account_id(), info.limits);
    app.governor.seed_cooldowns(
        task.account_id(),
        info.sync_cooldown_until,
        info.playback_cooldown_until,
    );
    if let Err(reason) = app.governor.check_background(task.account_id()) {
        let delay = match reason {
            Refusal::RetryAt(d) | Refusal::CircuitOpen { retry_after: d, .. } => d,
        };
        state.wait_for_resources()?;
        persist(
            app,
            &record,
            &state,
            now + time::Duration::seconds(delay.as_secs().clamp(5, 300) as i64),
        )
        .await?;
        return Ok(());
    }
    let bindings = media_servers::bindings_for_task(&app.pool, task_id).await?;
    let start = state
        .server_id()
        .and_then(|id| bindings.iter().position(|b| b.media_server_id == id))
        .unwrap_or(0);
    let Some(binding) = bindings.get(start) else {
        let next = state.advance(&policy, Attempt::NoBindings, OffsetDateTime::now_utc())?;
        persist(app, &record, &state, next).await?;
        return Ok(());
    };
    state.select_server(binding.media_server_id)?;
    let server = media_servers::get(&app.pool, MediaServerId::from_uuid(binding.media_server_id))
        .await?
        .ok_or(PrewarmError::Protocol)?
        .into_domain(&app.key)?;
    let result = if server.enabled() {
        inspect_item(
            app,
            client,
            &task,
            &server,
            binding.library_id.as_deref(),
            &record,
            &mut state,
        )
        .await
    } else {
        Ok(Outcome::End)
    };
    let attempt = match result {
        Ok(Outcome::End) => Attempt::End {
            next_server: bindings.get(start + 1).map(|b| b.media_server_id),
        },
        Ok(Outcome::Skipped) => Attempt::Skipped,
        Ok(Outcome::Warmed { more }) => Attempt::Warmed { more },
        Ok(Outcome::Wait) => Attempt::Wait,
        Err(error) => Attempt::Failed(error.failure()),
    };
    let next = state.advance(&policy, attempt, OffsetDateTime::now_utc())?;
    persist(app, &record, &state, next).await?;
    Ok(())
}

enum Outcome {
    End,
    Skipped,
    Warmed { more: bool },
    Wait,
}

fn managed_ref(app: &App, source: &Source) -> Option<strm::PlayRef> {
    let cfg = app.cfg();
    let path = source.path()?;
    std::iter::once(&cfg.internal_base)
        .chain(cfg.internal_base_aliases.iter())
        .find_map(|base| {
            path.strip_prefix(base.as_str())
                .and_then(|tail| strm::parse_p_path(tail).ok())
        })
}

async fn recheck_target(
    app: &App,
    task: &vane_core::entity::SyncTask,
    server: &MediaServer,
    library: Option<&str>,
    record: &prewarm::Record,
    automatic: bool,
) -> Result<Option<crate::AccountInfo>, PrewarmError> {
    let current = prewarm::get(&app.pool, task.id()).await?;
    if !current.is_some_and(|r| {
        (if automatic {
            r.auto_new
        } else {
            r.enabled || r.manual_requested
        }) && r.generation == record.generation
    }) {
        return Ok(None);
    }
    if !sync_tasks::get(&app.pool, task.id())
        .await?
        .is_some_and(|t| {
            t.enabled()
                && t.account_id() == task.account_id()
                && t.local_root() == task.local_root()
                && t.remote_root_id() == task.remote_root_id()
                && t.sync_options() == task.sync_options()
        })
    {
        return Ok(None);
    }
    if !media_servers::bindings_for_task(&app.pool, task.id())
        .await?
        .iter()
        .any(|b| b.media_server_id == server.id().as_uuid() && b.library_id.as_deref() == library)
    {
        return Ok(None);
    }
    let latest = media_servers::get(&app.pool, server.id())
        .await?
        .map(|r| r.into_domain(&app.key))
        .transpose()?;
    if latest.as_ref() != Some(server) {
        return Ok(None);
    }
    let account = PgAccountDirectory::new(app.pool.clone())
        .info(task.account_id())
        .await
        .map_err(|_| PrewarmError::Protocol)?;
    Ok((account.status == AccountStatus::Active).then_some(account))
}

async fn inspect_item(
    app: &App,
    client: &Client,
    task: &vane_core::entity::SyncTask,
    server: &MediaServer,
    library: Option<&str>,
    record: &prewarm::Record,
    state: &mut Progress,
) -> Result<Outcome, PrewarmError> {
    if library.is_some_and(|id| !vane_media::control::valid_library_id(id)) {
        return Err(PrewarmError::Protocol);
    }
    let query = VideoQuery::new(library, state.offset(), 1)?;
    let permit = client.admit(server.id()).await?;
    if recheck_target(app, task, server, library, record, false)
        .await?
        .is_none()
    {
        return Ok(Outcome::Wait);
    }
    let page = client.videos(&permit, server, &query).await?;
    drop(permit);
    if page.items().len() > 1 {
        return Err(PrewarmError::Protocol);
    }
    let Some(item) = page.into_items().into_iter().next() else {
        return Ok(Outcome::End);
    };
    inspect_loaded_item(
        app, client, task, server, library, record, state, item, false, None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn inspect_loaded_item(
    app: &App,
    client: &Client,
    task: &vane_core::entity::SyncTask,
    server: &MediaServer,
    library: Option<&str>,
    record: &prewarm::Record,
    state: &mut Progress,
    item: Item,
    automatic: bool,
    expected_video: Option<&ManagedVideo>,
) -> Result<Outcome, PrewarmError> {
    if !vane_media::control::valid_library_id(item.id()) {
        return Err(PrewarmError::Protocol);
    }
    let Some(path) = item.path() else {
        return Ok(Outcome::Skipped);
    };
    let host = server
        .map_item_path_to_host(path)
        .unwrap_or_else(|| path.into());
    let root = task.local_root().as_str().trim_end_matches('/');
    let Some(rel) = host.strip_prefix(root).and_then(|r| r.strip_prefix('/')) else {
        return Ok(Outcome::Skipped);
    };
    if vane_core::path::validate_relative_path(rel).is_err() {
        return Ok(Outcome::Skipped);
    }
    let references: Option<Vec<_>> = item
        .sources()
        .iter()
        .map(|source| managed_ref(app, source))
        .collect();
    let Some(references) = references else {
        return Ok(Outcome::Skipped);
    };
    let store = vane_db::PgPrewarmStore::new(app.pool.clone(), app.key.clone());
    let Some(ownership) = Ownership::load(&store, task, rel, &references).await? else {
        return Ok(Outcome::Skipped);
    };
    let ownership = if let Some(expected) = expected_video {
        let Some(ownership) = ownership.require_item(expected) else {
            return Ok(Outcome::Skipped);
        };
        ownership
    } else {
        ownership
    };
    let mut candidates = Vec::new();
    for (source, pref) in item.sources().iter().zip(&references) {
        if complete(source.streams()) {
            continue;
        }
        let Some(id) = source
            .id()
            .filter(|id| vane_media::control::valid_library_id(id))
        else {
            continue;
        };
        candidates.push((id, pref.clone()));
    }
    let Some((source_id, pref)) = candidates.first() else {
        return Ok(Outcome::Skipped);
    };
    if app.proxy.playback().is_active(&pref.play_key)
        || app.governor.check_background(task.account_id()).is_err()
    {
        return Ok(Outcome::Wait);
    }
    let permit = client.admit(server.id()).await?;
    // Recheck policy, binding and ownership immediately before the external side effect.
    let Some(account) = recheck_target(app, task, server, library, record, automatic).await? else {
        return Ok(Outcome::Wait);
    };
    app.governor.configure(task.account_id(), account.limits);
    app.governor.seed_cooldowns(
        task.account_id(),
        account.sync_cooldown_until,
        account.playback_cooldown_until,
    );
    if app.proxy.playback().is_active(&pref.play_key)
        || app.governor.check_background(task.account_id()).is_err()
    {
        return Ok(Outcome::Wait);
    }
    if !ownership.current(&store, task).await? {
        return Ok(Outcome::Skipped);
    }
    state.probing()?;
    let deadline = OffsetDateTime::now_utc()
        + time::Duration::seconds(i64::from(record.interval_secs).max(60));
    if !prewarm::pace(&app.pool, record, deadline, automatic).await? {
        return Ok(Outcome::Wait);
    }
    if !automatic && !persist(app, record, state, deadline).await? {
        return Ok(Outcome::Wait);
    }
    client.probe(&permit, server, item.id(), source_id).await?;
    // The probe can outlive a disable or reconfiguration. Stop before issuing
    // another request, even though generation fencing also rejects old writes.
    if recheck_target(app, task, server, library, record, automatic)
        .await?
        .is_none()
        || !ownership.current(&store, task).await?
    {
        return Ok(Outcome::Wait);
    }
    let checked = client.item(&permit, server, item.id()).await?;
    drop(permit);
    let confirmed = checked
        .items()
        .iter()
        .filter(|i| i.id() == item.id())
        .flat_map(|i| i.sources())
        .any(|s| {
            s.id() == Some(source_id)
                && managed_ref(app, s).as_ref() == Some(pref)
                && complete(s.streams())
        });
    if !confirmed {
        return Err(PrewarmError::Incomplete);
    }
    if !ownership.current(&store, task).await? {
        return Ok(Outcome::Skipped);
    }
    Ok(Outcome::Warmed {
        more: candidates.len() > 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedule_defaults_and_bounds_are_explicit() {
        let policy = Settings {
            enabled: true,
            cron_expr: "0 18 * * *".into(),
            ..Settings::default()
        }
        .validate()
        .unwrap();
        assert_eq!(policy.cron_expr(), "0 0 18 * * *");
        let now = OffsetDateTime::from_unix_timestamp(1796169600).unwrap();
        let next = next_schedule(&policy, now).unwrap();
        assert!(next > now);
        assert_eq!(next.hour(), 18);
        for raw in ["", "nonsense", "0 0 0 1 1 * 2020"] {
            assert!(
                Settings {
                    cron_expr: raw.into(),
                    ..Settings::default()
                }
                .validate()
                .is_err()
            );
        }
        assert!(
            Settings {
                interval_secs: 9,
                ..Settings::default()
            }
            .validate()
            .is_err()
        );
    }
}
