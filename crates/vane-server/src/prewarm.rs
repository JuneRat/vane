//! Scheduled, resumable MediaInfo probes. Never writes media files or NFOs.
use crate::{AccountDirectory, App, PgAccountDirectory};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use time::OffsetDateTime;
use tokio::sync::watch;
use uuid::Uuid;
use vane_core::{
    entity::MediaServer,
    enums::{AccountStatus, FileCategory, FileStatus, ServerKind},
    ids::{MediaServerId, TaskId},
    prewarm::PrewarmPolicy,
    strm,
};
use vane_db::{
    LockDomain,
    repos::{media_files, media_servers, prewarm, sync_tasks},
};
use vane_sync::quota::Refusal;

#[derive(Debug, thiserror::Error)]
pub enum PrewarmError {
    #[error("prewarm database operation failed")]
    Database(#[from] vane_db::DbError),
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
        let cron = crate::scheduler::normalize_cron("prewarm cron_expr", &self.cron_expr)?;
        let policy = PrewarmPolicy::new(self.enabled, cron, self.interval_secs, self.max_items)
            .map_err(|e| e.to_string())?;
        next_schedule(&policy, OffsetDateTime::now_utc()).map_err(|e| e.to_string())?;
        Ok(policy)
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Status {
    #[default]
    Idle,
    Running,
    Waiting,
    Completed,
    Partial,
    Error,
}
impl Status {
    pub const ALL: [Self; 6] = [
        Self::Idle,
        Self::Running,
        Self::Waiting,
        Self::Completed,
        Self::Partial,
        Self::Error,
    ];
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Progress {
    pub status: Status,
    pub server_id: Option<Uuid>,
    pub offset: u32,
    pub checked: u32,
    pub warmed: u32,
    pub skipped: u32,
    pub failed: u32,
    pub retries: u32,
    pub message: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub started_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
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
            state: decode(&r.state)?,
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
fn decode(value: &Value) -> Result<Progress, PrewarmError> {
    serde_json::from_value(value.clone()).map_err(|_| PrewarmError::Protocol)
}

pub fn next_schedule(
    policy: &PrewarmPolicy,
    now: OffsetDateTime,
) -> Result<OffsetDateTime, PrewarmError> {
    let schedule: cron::Schedule = policy
        .cron_expr()
        .parse()
        .map_err(|_| PrewarmError::Schedule)?;
    let now: DateTime<Utc> = DateTime::from_timestamp(now.unix_timestamp(), now.nanosecond())
        .ok_or(PrewarmError::Schedule)?;
    let next = schedule.after(&now).next().ok_or(PrewarmError::Schedule)?;
    OffsetDateTime::from_unix_timestamp(next.timestamp()).map_err(|_| PrewarmError::Schedule)
}

pub fn client() -> Result<Client, PrewarmError> {
    Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| PrewarmError::Transport)
}

/// The scheduler owns this loop. Cancellation drops its lock guard; cursor and
/// retry deadline were persisted before submitting a probe.
pub fn spawn(app: Arc<App>, mut shutdown: watch::Receiver<bool>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Ok(client) = client() else {
            tracing::error!("prewarm HTTP client initialization failed");
            return;
        };
        loop {
            tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                () = async {
                    if let Err(e) = tick(&app, &client).await { tracing::warn!(error=%e, "prewarm poll failed"); }
                    tokio::time::sleep(Duration::from_secs(5)).await;
                } => {}
            }
        }
    })
}

pub async fn tick(app: &App, client: &Client) -> Result<(), PrewarmError> {
    for task in prewarm::due(&app.pool).await? {
        if let Err(e) = step(app, client, task).await {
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
        if let Err(e) = targeted_step(app, client, task).await {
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
    let state = serde_json::to_value(progress).map_err(|_| PrewarmError::Protocol)?;
    let terminal = matches!(
        progress.status,
        Status::Completed | Status::Partial | Status::Error
    );
    Ok(prewarm::save(&app.pool, record, Some(next), &state, terminal).await?)
}

/// Discovery reads bounded library pages; only an exact, active managed path
/// from this durable new-file queue can reach PlaybackInfo.
pub async fn targeted_step(
    app: &App,
    client: &Client,
    task_id: TaskId,
) -> Result<(), PrewarmError> {
    let Some(lock) = app
        .locks
        .try_acquire(LockDomain::Prewarm, task_id.as_uuid())
        .await?
    else {
        return Ok(());
    };
    let result = targeted_locked(app, client, task_id).await;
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
            prewarm::defer_target(&app.pool, &target, target.discovery_offset, false).await?;
            return Ok(());
        }
        prewarm::finish_target(&app.pool, &target).await?;
        return Ok(());
    }
    let bindings = media_servers::bindings_for_task(&app.pool, task_id).await?;
    let Some(binding) = bindings
        .iter()
        .find(|b| b.media_server_id == target.media_server_id)
    else {
        prewarm::finish_target(&app.pool, &target).await?;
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
        .is_some_and(|id| !vane_sync::notify::valid_library_id(id))
    {
        return Err(PrewarmError::Protocol);
    }
    let limit = record.policy()?.max_items().min(100);
    let mut query = vec![
        ("Recursive", "true".into()),
        ("Fields", "Path,MediaSources,MediaStreams".into()),
        ("MediaTypes", "Video".into()),
        ("Limit", limit.to_string()),
        ("StartIndex", target.discovery_offset.to_string()),
        ("SortBy", "SortName".into()),
        ("SortOrder", "Ascending".into()),
    ];
    if let Some(id) = &binding.library_id {
        query.push(("ParentId", id.clone()));
    }
    let result = async {
        let page = items(client, &server, &query).await?;
        if page.items.len() > limit as usize {
            return Err(PrewarmError::Protocol);
        }
        let count = page.items.len();
        let root = task.local_root().as_str().trim_end_matches('/');
        let matched = page.items.into_iter().find(|item| {
            item.path.as_deref().is_some_and(|path| {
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
            )
            .await
            .map(Some);
        }
        let offset = if count < limit as usize {
            0
        } else {
            target.discovery_offset.saturating_add(count as i32)
        };
        prewarm::defer_target(&app.pool, &target, offset, count < limit as usize).await?;
        Ok(None)
    }
    .await;
    match result {
        Ok(Some(Outcome::Skipped | Outcome::End | Outcome::Warmed { more: false })) => {
            prewarm::finish_target(&app.pool, &target).await?;
        }
        Ok(Some(Outcome::Warmed { more: true } | Outcome::Wait)) => {
            prewarm::defer_target(&app.pool, &target, target.discovery_offset, false).await?;
        }
        Ok(None) => {}
        Err(error) => {
            prewarm::defer_target(&app.pool, &target, target.discovery_offset, true).await?;
            if target.attempts >= 5 {
                prewarm::finish_target(&app.pool, &target).await?;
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

pub async fn step(app: &App, client: &Client, task_id: TaskId) -> Result<(), PrewarmError> {
    let Some(lock) = app
        .locks
        .try_acquire(LockDomain::Prewarm, task_id.as_uuid())
        .await?
    else {
        return Ok(());
    };
    let result = step_locked(app, client, task_id).await;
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
    let mut state = decode(&record.state)?;
    if !matches!(state.status, Status::Running | Status::Waiting) {
        state = Progress {
            server_id: state.server_id,
            offset: state.offset,
            status: Status::Running,
            started_at: Some(now),
            ..Progress::default()
        };
    }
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
        state.status = Status::Waiting;
        state.message = Some("等待播放空闲、后台配额或冷却结束".into());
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
        .server_id
        .and_then(|id| bindings.iter().position(|b| b.media_server_id == id))
        .unwrap_or(0);
    let Some(binding) = bindings.get(start) else {
        state.status = Status::Completed;
        state.finished_at = Some(now);
        state.server_id = None;
        state.offset = 0;
        state.message = Some("本轮扫描完成".into());
        persist(
            app,
            &record,
            &state,
            next_schedule(&policy, OffsetDateTime::now_utc())?,
        )
        .await?;
        return Ok(());
    };
    if state.server_id != Some(binding.media_server_id) {
        state.offset = 0;
        state.server_id = Some(binding.media_server_id);
    }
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
    let mut delay = i64::from(policy.interval_secs());
    match result {
        Ok(Outcome::End) => {
            state.offset = 0;
            state.retries = 0;
            state.server_id = bindings.get(start + 1).map(|b| b.media_server_id);
            if state.server_id.is_none() {
                state.status = Status::Completed;
                state.finished_at = Some(now);
            } else {
                state.status = Status::Running;
            }
            state.message = Some("本实例扫描完成".into());
            delay = 5;
        }
        Ok(Outcome::Skipped) => {
            state.checked += 1;
            state.skipped += 1;
            state.offset = state.offset.saturating_add(1);
            state.retries = 0;
            state.status = Status::Running;
            state.message = Some("信息完整或不属于可预热的托管视频，已跳过".into());
            delay = 5;
        }
        Ok(Outcome::Warmed { more }) => {
            state.checked += 1;
            state.warmed += 1;
            state.retries = 0;
            state.status = Status::Running;
            if !more {
                state.offset = state.offset.saturating_add(1);
            }
            state.message = Some("音视频轨已补齐".into());
        }
        Ok(Outcome::Wait) => {
            state.status = Status::Waiting;
            state.message = Some("播放中、配置已变化或后台配额等待".into());
        }
        Err(e) => {
            state.retries += 1;
            state.status = Status::Waiting;
            state.message = Some(e.to_string());
            delay = 300;
            if state.retries >= 3 || matches!(e, PrewarmError::Http(401 | 403)) {
                state.failed += 1;
                state.retries = 0;
                if matches!(e, PrewarmError::Incomplete) {
                    state.checked += 1;
                    state.offset = state.offset.saturating_add(1);
                    state.status = Status::Running;
                    state.message = Some("三次探测仍不完整，跳过本项；下次遍历重试".into());
                    delay = i64::from(policy.interval_secs());
                } else {
                    state.status = Status::Error;
                    state.finished_at = Some(now);
                }
            }
        }
    }
    if state.checked >= policy.max_items() && matches!(state.status, Status::Running) {
        state.status = Status::Partial;
        state.finished_at = Some(now);
        state.message = Some("达到本轮检查上限，下次从当前位置继续".into());
    }
    let next = if matches!(
        state.status,
        Status::Completed | Status::Partial | Status::Error
    ) {
        let finished = OffsetDateTime::now_utc();
        state.finished_at = Some(finished);
        // A very frequent cron must not bypass pacing at a batch boundary.
        next_schedule(&policy, finished)?.max(finished + time::Duration::seconds(delay))
    } else {
        OffsetDateTime::now_utc() + time::Duration::seconds(delay)
    };
    persist(app, &record, &state, next).await?;
    Ok(())
}

enum Outcome {
    End,
    Skipped,
    Warmed { more: bool },
    Wait,
}

#[derive(Debug, Deserialize)]
struct Page {
    #[serde(rename = "Items")]
    items: Vec<Item>,
}
#[derive(Debug, Deserialize)]
struct Item {
    #[serde(rename = "Id")]
    id: String,
    #[serde(rename = "Path")]
    path: Option<String>,
    #[serde(rename = "MediaSources", default)]
    sources: Vec<Source>,
}
#[derive(Debug, Deserialize)]
struct Source {
    #[serde(rename = "Id")]
    id: Option<String>,
    #[serde(rename = "Path")]
    path: Option<String>,
    #[serde(rename = "MediaStreams", default)]
    streams: Vec<Value>,
}

/// A silent file is conservatively retried at the next scheduled pass: we
/// cannot infer "no audio track exists" from a missing audio result.
fn complete(streams: &[Value]) -> bool {
    let video = streams
        .iter()
        .filter(|s| s["Type"] == "Video")
        .collect::<Vec<_>>();
    let audio = streams
        .iter()
        .filter(|s| s["Type"] == "Audio")
        .collect::<Vec<_>>();
    let codec = |s: &&Value| s["Codec"].as_str().is_some_and(|s| !s.is_empty());
    !video.is_empty()
        && !audio.is_empty()
        && video.iter().all(|s| {
            codec(s)
                && s["Width"].as_u64().is_some_and(|v| v > 0)
                && s["Height"].as_u64().is_some_and(|v| v > 0)
        })
        && audio.iter().all(|s| {
            codec(s)
                && s["Channels"].as_u64().is_some_and(|v| v > 0)
                && s["SampleRate"].as_u64().is_some_and(|v| v > 0)
        })
}

fn prefix(server: &MediaServer) -> &'static str {
    if server.server_kind() == ServerKind::Emby {
        "/emby"
    } else {
        ""
    }
}
fn endpoint(server: &MediaServer, path: &str) -> String {
    format!("{}{}{path}", server.upstream_url().as_str(), prefix(server))
}
async fn json_response(request: reqwest::RequestBuilder) -> Result<Value, PrewarmError> {
    let mut response = request.send().await.map_err(|_| PrewarmError::Transport)?;
    if !response.status().is_success() {
        return Err(PrewarmError::Http(response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| PrewarmError::Transport)?
    {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err(PrewarmError::Protocol);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| PrewarmError::Protocol)
}
async fn items(
    client: &Client,
    server: &MediaServer,
    query: &[(&str, String)],
) -> Result<Page, PrewarmError> {
    let value = json_response(
        client
            .get(endpoint(server, "/Items"))
            .header("X-Emby-Token", server.api_key().expose())
            .query(query),
    )
    .await?;
    serde_json::from_value(value).map_err(|_| PrewarmError::Protocol)
}
fn managed_ref(app: &App, source: &Source) -> Option<strm::PlayRef> {
    let cfg = app.cfg();
    let path = source.path.as_deref()?;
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
        .is_some_and(|t| t.enabled())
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
    if library.is_some_and(|id| !vane_sync::notify::valid_library_id(id)) {
        return Err(PrewarmError::Protocol);
    }
    let mut query = vec![
        ("Recursive", "true".into()),
        ("Fields", "Path,MediaSources,MediaStreams".into()),
        ("MediaTypes", "Video".into()),
        ("Limit", "1".into()),
        ("StartIndex", state.offset.to_string()),
        ("SortBy", "SortName".into()),
        ("SortOrder", "Ascending".into()),
    ];
    if let Some(id) = library {
        query.push(("ParentId", id.into()));
    }
    let page = items(client, server, &query).await?;
    if page.items.len() > 1 {
        return Err(PrewarmError::Protocol);
    }
    let Some(item) = page.items.into_iter().next() else {
        return Ok(Outcome::End);
    };
    inspect_loaded_item(
        app, client, task, server, library, record, state, item, false,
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
) -> Result<Outcome, PrewarmError> {
    if !vane_sync::notify::valid_library_id(&item.id) {
        return Err(PrewarmError::Protocol);
    }
    let Some(path) = item.path.as_deref() else {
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
    let owned = media_files::find_by_local_path(&app.pool, task.id(), rel).await?;
    if !owned
        .iter()
        .any(|f| f.status() == FileStatus::Active && f.category() == FileCategory::Video)
    {
        return Ok(Outcome::Skipped);
    }
    let mut candidates = Vec::new();
    for source in &item.sources {
        let Some(pref) = managed_ref(app, source) else {
            return Ok(Outcome::Skipped);
        };
        let files = media_files::find_by_play_key(&app.pool, task.id(), &pref.play_key).await?;
        if !files.iter().any(|f| {
            f.status() == FileStatus::Active
                && f.category() == FileCategory::Video
                && f.driver_kind() == pref.driver
        }) {
            return Ok(Outcome::Skipped);
        }
        if complete(&source.streams) {
            continue;
        }
        let Some(id) = source
            .id
            .as_deref()
            .filter(|id| vane_sync::notify::valid_library_id(id))
        else {
            continue;
        };
        candidates.push((id, pref));
    }
    let Some((source_id, pref)) = candidates.first() else {
        return Ok(Outcome::Skipped);
    };
    if app.proxy.playback().is_active(&pref.play_key)
        || app.governor.check_background(task.account_id()).is_err()
    {
        return Ok(Outcome::Wait);
    }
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
    if app.governor.check_background(task.account_id()).is_err() {
        return Ok(Outcome::Wait);
    }
    let files = media_files::find_by_play_key(&app.pool, task.id(), &pref.play_key).await?;
    if !files
        .iter()
        .any(|f| f.status() == FileStatus::Active && f.driver_kind() == pref.driver)
    {
        return Ok(Outcome::Skipped);
    }
    state.status = Status::Running;
    state.message = Some("正在探测音视频轨".into());
    let deadline = OffsetDateTime::now_utc()
        + time::Duration::seconds(i64::from(record.interval_secs).max(60));
    if !prewarm::pace(&app.pool, record, deadline, automatic).await? {
        return Ok(Outcome::Wait);
    }
    if !automatic && !persist(app, record, state, deadline).await? {
        return Ok(Outcome::Wait);
    }
    json_response(
        client
            .post(endpoint(
                server,
                &format!("/Items/{}/PlaybackInfo", item.id),
            ))
            .header("X-Emby-Token", server.api_key().expose())
            .json(&json!({"MediaSourceId":source_id})),
    )
    .await?;
    // The probe can outlive a disable or reconfiguration. Stop before issuing
    // another request, even though generation fencing also rejects old writes.
    if recheck_target(app, task, server, library, record, automatic)
        .await?
        .is_none()
    {
        return Ok(Outcome::Wait);
    }
    let checked = items(
        client,
        server,
        &[
            ("Ids", item.id.clone()),
            ("Fields", "Path,MediaSources,MediaStreams".into()),
        ],
    )
    .await?;
    let confirmed = checked
        .items
        .iter()
        .filter(|i| i.id == item.id)
        .flat_map(|i| &i.sources)
        .any(|s| {
            s.id.as_deref() == Some(source_id)
                && managed_ref(app, s).as_ref() == Some(pref)
                && complete(&s.streams)
        });
    if !confirmed {
        return Err(PrewarmError::Incomplete);
    }
    Ok(Outcome::Warmed {
        more: candidates.len() > 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
    #[test]
    fn sdr_and_both_measured_hdr10_dialects_are_complete() {
        for video in [
            json!({"Type":"Video","Codec":"h264","Width":640,"Height":360}),
            json!({"Type":"Video","Codec":"hevc","Width":640,"Height":360,"VideoRange":"HDR","VideoRangeType":"HDR10","ColorSpace":"bt2020nc","ColorTransfer":"smpte2084","ColorPrimaries":"bt2020","BitDepth":10}),
            json!({"Type":"Video","Codec":"hevc","Width":640,"Height":360,"VideoRange":"HDR 10","ColorSpace":"bt2020nc","ColorTransfer":"smpte2084","ColorPrimaries":"bt2020","BitDepth":10}),
        ] {
            let mut streams = vec![
                video,
                json!({"Type":"Audio","Codec":"aac","Channels":2,"SampleRate":48000}),
            ];
            assert!(complete(&streams));
            streams[0].as_object_mut().unwrap().remove("Width");
            assert!(!complete(&streams));
        }
    }
    #[test]
    fn all_audio_and_video_tracks_must_have_probe_details() {
        let streams = vec![
            json!({"Type":"Video","Codec":"hevc","Width":3840,"Height":2160}),
            json!({"Type":"Audio","Codec":"aac","Channels":6,"SampleRate":48000}),
        ];
        assert!(complete(&streams));
        assert!(!complete(&[]));
        assert!(!complete(&streams[..1]));
        for key in ["Codec", "Channels", "SampleRate"] {
            let mut partial = streams.clone();
            partial[1].as_object_mut().unwrap().remove(key);
            assert!(!complete(&partial));
        }
        let mut partial = streams;
        partial.push(json!({"Type":"Audio","Codec":"aac"}));
        assert!(
            !complete(&partial),
            "second audio track may not be hidden by first complete one"
        );
    }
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
    #[tokio::test]
    async fn error_bodies_redirects_and_large_responses_are_not_exposed() {
        let up = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("Location", "http://secret.invalid/token")
                    .set_body_string("SECRET"),
            )
            .mount(&up)
            .await;
        let error = json_response(client().unwrap().get(up.uri()))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "prewarm media server returned HTTP 302");
        up.reset().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string("x".repeat(2 * 1024 * 1024 + 1)),
            )
            .mount(&up)
            .await;
        assert!(matches!(
            json_response(client().unwrap().get(up.uri())).await,
            Err(PrewarmError::Protocol)
        ));
    }
}
