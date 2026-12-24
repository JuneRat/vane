//! 115 authorization and application settings. The saved App ID is read at session start.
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

// ------------------------------------------------------- 115 device flow

#[derive(Deserialize)]
pub(super) struct DeviceCodeRequest {
    pub(super) account_name: String,
    #[serde(default)]
    pub(super) target_account_id: Option<Uuid>,
}

#[derive(Serialize)]
pub(super) struct DeviceCodeResponse {
    pub(super) session_id: String,
    pub(super) qrcode_content: String,
    #[serde(with = "time::serde::rfc3339")]
    pub(super) expires_at: OffsetDateTime,
}

pub(super) async fn device_code(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<DeviceCodeRequest>,
) -> ApiResult<Json<DeviceCodeResponse>> {
    if body.account_name.trim().is_empty() {
        return Err(ApiError::bad_request("account_name must not be empty"));
    }
    let app_id = effective_app_id(&state.app).await?.ok_or_else(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "app_id_required",
            "请先在全局设置中配置 115 App ID",
        )
    })?;
    let driver = state
        .app
        .provider(vane_core::enums::DriverKind::Open115.as_str())
        .device
        .ok_or_else(|| ApiError::bad_request("当前驱动不支持扫码登录"))?;
    let view = state
        .app
        .sessions
        .start(
            Arc::clone(driver),
            state.app.pool.clone(),
            Arc::clone(&state.app.key),
            app_id,
            body.account_name,
            body.target_account_id.map(AccountId::from_uuid),
        )
        .await?;
    Ok(Json(DeviceCodeResponse {
        session_id: view.session_id,
        qrcode_content: view
            .qrcode_content
            .ok_or_else(|| ApiError::internal("session without QR content"))?,
        expires_at: view.expires_at,
    }))
}

pub(super) async fn cancel(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    if !state.app.sessions.cancel(&id) {
        return Err(ApiError::conflict("授权正在保存，请稍后重试"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct PollRequest {
    pub(super) session_id: String,
}

pub(super) async fn device_poll(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<PollRequest>,
) -> ApiResult<Json<SessionView>> {
    state
        .app
        .sessions
        .get(&body.session_id)
        .map(Json)
        .ok_or_else(|| ApiError::not_found("session expired or unknown"))
}
