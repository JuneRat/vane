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
    ip: std::net::Ipv4Addr,
    version: Option<Uuid>,
}

pub(super) async fn get_nas(State(state): State<Arc<AdminState>>) -> Json<serde_json::Value> {
    let runtime = &state.app.operator;
    let overrides = runtime.overrides.load();
    let nas = overrides.nas.as_ref();
    Json(serde_json::json!({
        "ip": nas.map(|n| n.ip),
        "version": nas.map(|n| n.version),
        "base": overrides.effective(&runtime.startup()).internal_base.as_str()
    }))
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
    let next = format!("http://{}:19798", input.ip);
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
    ))
    .map_err(|_| ApiError::internal("无法保存 NAS 地址"))?;
    if !settings::set_nas_address(&state.app.pool, input.version, (Uuid::new_v4(), raw)).await? {
        return Err(conflict());
    }
    reload_after_save(&state.app).await?;
    Ok(get_nas(State(state)).await)
}
