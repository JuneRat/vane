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
    resolver_port: Option<std::num::NonZeroU16>,
    ip: std::net::Ipv4Addr,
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
        "strict":state.app.cfg().resolver_isolation_mode==vane_core::config::ResolverIsolationMode::Strict,
        "proxy_port":state.app.cfg().proxy_listen.port(),
        "ip": nas.map(|n| n.ip),
        "version": nas.map(|n| n.version),
        "base": overrides.effective(&runtime.startup()).internal_base.as_str()
    })))
}

pub(super) async fn put_nas(
    State(state): State<Arc<AdminState>>,
    Json(input): Json<NasInput>,
) -> ApiResult<Json<serde_json::Value>> {
    if !input.ip.is_private() {
        return Err(ApiError::bad_request("请输入 NAS 的私有局域网 IPv4 地址"));
    }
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
    let next = format!("http://{}:{port}", input.ip);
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
    let raw = serde_json::to_string(&(
        input.ip,
        history.iter().map(|b| b.as_str()).collect::<Vec<_>>(),
        port,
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

pub(super) async fn migrate_strm(
    State(state): State<Arc<AdminState>>,
    Json(input): Json<StrmMigrationInput>,
) -> ApiResult<Json<vane_library_adapter::StrmMigrationReport>> {
    let report = state
        .app
        .engine
        .migrate_strm_base(vane_library_adapter::StrmMigrationRequest {
            task_id: input.task_id.map(TaskId::from_uuid),
            dry_run: input.dry_run,
        })
        .await?;
    Ok(Json(report))
}
