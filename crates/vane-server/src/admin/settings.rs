//! Global application settings. The saved App ID is read at session start.
use super::*;
use vane_db::repos::settings;

#[derive(Serialize)]
pub(super) struct Open115Settings {
    app_id: Option<String>,
    source: &'static str,
}

pub(super) async fn effective_app_id(app: &App) -> ApiResult<Option<u64>> {
    Ok(settings::open115_app_id(&app.pool).await?)
}

pub(super) async fn get(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    let stored = settings::open115_app_id(&state.app.pool).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(Open115Settings {
            app_id: stored.map(|id| id.to_string()),
            source: if stored.is_some() {
                "database"
            } else {
                "unconfigured"
            },
        }),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SetOpen115 {
    app_id: String,
}

pub(super) async fn put(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<SetOpen115>,
) -> ApiResult<Response> {
    let id = settings::parse_app_id(&body.app_id).map_err(|_| {
        ApiError::bad_request("App ID 必须是 1 到 18446744073709551615 之间的十进制整数字符串")
    })?;
    settings::set_open115_app_id(&state.app.pool, Some(id)).await?;
    get(State(state)).await
}

pub(super) async fn reset(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    settings::set_open115_app_id(&state.app.pool, None).await?;
    get(State(state)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NasInput {
    confirmed_videos: Option<i64>,
    resolver_sources: Option<Vec<String>>,
    resolver_port: Option<std::num::NonZeroU16>,
    #[serde(default)]
    ip: Option<String>,
    #[serde(default)]
    host: Option<String>,
    version: Option<Uuid>,
}

async fn managed_videos(state: &AdminState) -> ApiResult<i64> {
    sqlx::query_scalar("SELECT count(*) FROM media_files WHERE file_category='VIDEO' AND status IN ('ACTIVE','CONFLICT_MOVE')").fetch_one(&state.app.pool).await.map_err(|_|ApiError::internal("无法统计已有 STRM"))
}
pub(super) async fn get_nas(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
    let videos = managed_videos(&state).await?;
    let runtime = &state.app.operator;
    let overrides = runtime.overrides.load();
    let nas = overrides.nas.as_ref();
    let default_port = state.app.cfg().default_resolver_port();
    Ok(Json(serde_json::json!({
        "managed_videos":videos,
        "resolver_port":nas.map_or(default_port, |n| n.resolver_port),
        "resolver_sources": nas.map(|n|n.sources.as_slice()).unwrap_or_default(),
        "proxy_port":state.app.cfg().proxy_listen.port(),
        "ip": nas.map(|n| n.host.as_str()),
        "host": nas.map(|n| n.host.as_str()),
        "version": nas.map(|n| n.version),
        "base": overrides.effective(&runtime.startup()).internal_base.as_str()
    })))
}

pub(super) async fn put_nas(
    State(state): State<Arc<AdminState>>,
    Json(input): Json<NasInput>,
) -> ApiResult<Json<serde_json::Value>> {
    let raw_host = match (input.host.as_deref(), input.ip.as_deref()) {
        (Some(h), Some(ip)) if h.trim() != ip.trim() => {
            return Err(ApiError::bad_request("host 与 ip 字段不一致"));
        }
        (Some(h), _) => h,
        (None, Some(ip)) => ip,
        (None, None) => return Err(ApiError::bad_request("请填写 NAS IP 或内网主机名")),
    };
    let host = crate::operator::validate_nas_host(raw_host).map_err(ApiError::bad_request)?;
    let runtime = &state.app.operator;
    let overrides = runtime.overrides.load_full();
    let previous = overrides.nas.as_ref();
    let conflict = || ApiError::conflict("NAS 地址已更新，请刷新后重试");
    if previous.map(|n| n.version) != input.version {
        return Err(conflict());
    }
    let mut history = previous.map(|n| n.history.clone()).unwrap_or_default();
    let startup = runtime.startup();
    let current = overrides.effective(&startup).internal_base;
    let port = input
        .resolver_port
        .or_else(|| previous.map(|n| n.resolver_port))
        .unwrap_or_else(|| state.app.cfg().default_resolver_port());
    let next = crate::operator::format_nas_base(&host, port);
    if current.as_str() != next {
        let count = managed_videos(&state).await?;
        if count > 0 && input.confirmed_videos != Some(count) {
            return Err(ApiError::conflict(
                "已有受管 STRM，请刷新并确认地址变更影响",
            ));
        }
    }
    history.retain(|base| base.as_str() != next);
    if current.as_str() != next && !history.contains(&current) {
        history.push(current);
    }
    if history.len() > 32 || history.len() + startup.internal_base_aliases.len() + 2 > 128 {
        return Err(ApiError::bad_request("历史解析地址过多，请先检查旧 STRM"));
    }
    let sources = match input.resolver_sources {
        None => previous.map(|n| n.sources.clone()).unwrap_or_default(),
        Some(values) if values.len() <= 64 => values
            .into_iter()
            .map(|v| {
                let v = v.trim();
                let normalized = match v.parse::<std::net::IpAddr>() {
                    Ok(ip) => format!("{ip}/{}", if ip.is_ipv4() { 32 } else { 128 }),
                    Err(_) => v.to_owned(),
                };
                vane_core::isolation::ResolverCidr::new(&normalized)
                    .map_err(|_| ApiError::bad_request("请填写有效的 IP 或 CIDR"))
            })
            .collect::<ApiResult<Vec<_>>>()?,
        _ => return Err(ApiError::bad_request("最多允许 64 个内部来源")),
    };
    let raw = serde_json::to_string(&(
        &host,
        history.iter().map(|b| b.as_str()).collect::<Vec<_>>(),
        port,
        sources,
    ))
    .map_err(|_| ApiError::internal("无法保存 NAS 地址"))?;
    if !settings::set_nas_address(&state.app.pool, input.version, (Uuid::new_v4(), raw)).await? {
        return Err(conflict());
    }
    reload_after_save(&state.app).await?;
    get_nas(State(state)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StrmMigrationInput {
    dry_run: bool,
    task_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct StrmMigrationJob {
    pub job_id: Uuid,
    /// `"running"` | `"completed"` | `"failed"`.
    pub status: &'static str,
    pub dry_run: bool,
    pub target_base: String,
    pub progress: vane_library_adapter::StrmMigrationProgress,
    pub report: Option<vane_library_adapter::StrmMigrationReport>,
    pub error: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub finished_at: Option<OffsetDateTime>,
}

#[derive(Clone, Default)]
pub(crate) struct StrmMigrationJobs {
    current: Arc<std::sync::Mutex<Option<StrmMigrationJob>>>,
}

struct ActiveMigrationGuard {
    current: Arc<std::sync::Mutex<Option<StrmMigrationJob>>>,
    job_id: Uuid,
    previous: Option<StrmMigrationJob>,
    settled: bool,
}

impl ActiveMigrationGuard {
    fn progress_sink(
        &self,
    ) -> impl FnMut(vane_library_adapter::StrmMigrationProgress) + Send + 'static {
        let current = Arc::clone(&self.current);
        let job_id = self.job_id;
        move |progress| {
            let mut guard = current.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(job) = guard.as_mut()
                && job.job_id == job_id
            {
                job.progress = progress;
            }
        }
    }

    fn finish(
        mut self,
        outcome: &vane_library_adapter::Result<vane_library_adapter::StrmMigrationReport>,
    ) {
        self.settled = true;
        let finished_at = OffsetDateTime::now_utc();
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = guard.as_mut()
            && job.job_id == self.job_id
        {
            job.finished_at = Some(finished_at);
            match outcome {
                Ok(report) => {
                    job.status = "completed";
                    job.report = Some(report.clone());
                }
                Err(err) => {
                    job.status = "failed";
                    job.error = Some(err.to_string());
                }
            }
        }
    }

    fn rollback(mut self) {
        self.settled = true;
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|job| job.job_id == self.job_id) {
            *guard = self.previous.take();
        }
    }
}

impl Drop for ActiveMigrationGuard {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        let finished_at = OffsetDateTime::now_utc();
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(job) = guard.as_mut()
            && job.job_id == self.job_id
            && job.status == "running"
        {
            job.status = "failed";
            job.finished_at = Some(finished_at);
            job.error = Some("迁移任务已中断".to_owned());
        }
    }
}

impl StrmMigrationJobs {
    pub(crate) fn latest(&self) -> Option<StrmMigrationJob> {
        self.current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn try_start(
        &self,
        dry_run: bool,
        target_base: String,
    ) -> ApiResult<(StrmMigrationJob, ActiveMigrationGuard)> {
        let job_id = Uuid::now_v7();
        let initial = StrmMigrationJob {
            job_id,
            status: "running",
            dry_run,
            target_base,
            progress: vane_library_adapter::StrmMigrationProgress::default(),
            report: None,
            error: None,
            started_at: OffsetDateTime::now_utc(),
            finished_at: None,
        };
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if guard.as_ref().is_some_and(|job| job.status == "running") {
            return Err(ApiError::conflict(
                "已有 STRM 地址迁移任务正在运行，请等待完成",
            ));
        }
        let previous = guard.replace(initial.clone());
        Ok((
            initial,
            ActiveMigrationGuard {
                current: Arc::clone(&self.current),
                job_id,
                previous,
                settled: false,
            },
        ))
    }
}

fn shutting_down_migration_error() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "shutting_down",
        "服务正在停止，未受理 STRM 迁移请求",
    )
}

pub(super) async fn migrate_strm(
    State(state): State<Arc<AdminState>>,
    Json(input): Json<StrmMigrationInput>,
) -> ApiResult<Json<vane_library_adapter::StrmMigrationReport>> {
    if !input.dry_run {
        vane_db::repos::recovery::require(&state.app.pool).await?;
    }
    if state.app.runs.is_closed() {
        return Err(shutting_down_migration_error());
    }
    let target_base = state.app.engine.policy().internal_base.as_str().to_owned();
    let (_initial, guard) = state
        .app
        .strm_migration
        .try_start(input.dry_run, target_base)?;
    let request = vane_library_adapter::StrmMigrationRequest {
        task_id: input.task_id.map(TaskId::from_uuid),
        dry_run: input.dry_run,
    };
    let progress = guard.progress_sink();
    let outcome = state
        .app
        .engine
        .migrate_strm_base_with_progress(request, progress)
        .await;
    guard.finish(&outcome);
    Ok(Json(outcome?))
}

pub(super) async fn start_migrate_strm_job(
    State(state): State<Arc<AdminState>>,
    Json(input): Json<StrmMigrationInput>,
) -> ApiResult<(StatusCode, Json<StrmMigrationJob>)> {
    if !input.dry_run {
        vane_db::repos::recovery::require(&state.app.pool).await?;
    }
    if state.app.runs.is_closed() {
        return Err(shutting_down_migration_error());
    }
    let target_base = state.app.engine.policy().internal_base.as_str().to_owned();
    let (initial, guard) = state
        .app
        .strm_migration
        .try_start(input.dry_run, target_base)?;

    let app = Arc::clone(&state.app);
    let request = vane_library_adapter::StrmMigrationRequest {
        task_id: input.task_id.map(TaskId::from_uuid),
        dry_run: input.dry_run,
    };
    if let Err((_, guard)) =
        state
            .app
            .runs
            .spawn_with((app, guard), move |(app, guard)| async move {
                let progress = guard.progress_sink();
                let outcome = app
                    .engine
                    .migrate_strm_base_with_progress(request, progress)
                    .await;
                guard.finish(&outcome);
            })
    {
        guard.rollback();
        return Err(shutting_down_migration_error());
    }

    Ok((StatusCode::ACCEPTED, Json(initial)))
}

pub(super) async fn latest_migrate_strm_job(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(serde_json::json!({
        "job": state.app.strm_migration.latest()
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report(
        dry_run: bool,
        target_base: &str,
    ) -> vane_library_adapter::StrmMigrationReport {
        vane_library_adapter::StrmMigrationReport {
            dry_run,
            target_base: target_base.to_owned(),
            tasks: Vec::new(),
            total_scanned: 3,
            already_current: 2,
            eligible: 1,
            rewritten: usize::from(!dry_run) as u64,
            missing: 0,
            conflicts: 0,
            errors: 0,
        }
    }

    #[test]
    fn strm_migration_jobs_enforce_single_active_slot_and_clean_release() {
        let jobs = StrmMigrationJobs::default();
        let (first, guard) = jobs
            .try_start(true, "http://10.0.0.5:20001".into())
            .unwrap();
        assert_eq!(first.status, "running");

        // Concurrent sync or async caller is rejected with 409 Conflict.
        let conflict = jobs
            .try_start(false, "http://10.0.0.5:20001".into())
            .err()
            .unwrap();
        assert_eq!(conflict.status, StatusCode::CONFLICT);

        guard.finish(&Ok(sample_report(true, "http://10.0.0.5:20001")));
        let completed = jobs.latest().unwrap();
        assert_eq!(completed.job_id, first.job_id);
        assert_eq!(completed.status, "completed");
        assert!(completed.finished_at.is_some());

        // Rollback on rejected shutdown spawn restores previous completed snapshot.
        let (_, pending) = jobs
            .try_start(false, "http://10.0.0.5:20001".into())
            .unwrap();
        pending.rollback();
        let restored = jobs.latest().unwrap();
        assert_eq!(restored.job_id, first.job_id);
        assert_eq!(restored.status, "completed");

        // Dropping an unsettled guard (disconnect/abort/panic) marks failed and frees slot.
        let (aborted, unsettled) = jobs
            .try_start(false, "http://10.0.0.5:20001".into())
            .unwrap();
        drop(unsettled);
        let failed = jobs.latest().unwrap();
        assert_eq!(failed.job_id, aborted.job_id);
        assert_eq!(failed.status, "failed");
        assert!(failed.error.is_some());
        assert!(jobs.try_start(true, "http://10.0.0.5:20001".into()).is_ok());
    }

    #[tokio::test]
    async fn strm_migration_job_tracks_shutdown_via_run_registry() {
        let jobs = StrmMigrationJobs::default();
        let registry = vane_jobs::RunRegistry::default();
        let (_, guard) = jobs
            .try_start(true, "http://10.0.0.5:20001".into())
            .unwrap();
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let started_tx = Arc::clone(&started);
        let release_rx = Arc::clone(&release);

        registry
            .spawn_with(guard, move |guard| async move {
                started_tx.notify_one();
                release_rx.notified().await;
                guard.finish(&Ok(sample_report(true, "http://10.0.0.5:20001")));
            })
            .ok()
            .unwrap();

        started.notified().await;
        assert_eq!(registry.active(), 1);
        let drain = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            release.notify_one();
        });
        assert_eq!(registry.drain(Duration::from_secs(2)).await, 0);
        drain.await.unwrap();
        assert_eq!(jobs.latest().unwrap().status, "completed");

        // Once closed, new spawns fail and rollback leaves previous completed state intact.
        let prev_id = jobs.latest().unwrap().job_id;
        let (_, guard) = jobs
            .try_start(false, "http://10.0.0.5:20001".into())
            .unwrap();
        if let Err(guard) = registry.spawn_with(guard, |_| async {}) {
            guard.rollback();
        } else {
            panic!("closed RunRegistry must reject new migration spawns");
        }
        assert_eq!(jobs.latest().unwrap().job_id, prev_id);
        assert_eq!(jobs.latest().unwrap().status, "completed");
    }
}
