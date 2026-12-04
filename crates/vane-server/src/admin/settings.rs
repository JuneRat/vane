//! Global application settings. The database override is read at session start.
use super::*;
use vane_db::repos::settings;

#[derive(Serialize)]
pub(super) struct Open115Settings {
    app_id: Option<String>,
    startup_app_id: Option<String>,
    source: &'static str,
}

pub(super) async fn effective_app_id(app: &App) -> ApiResult<Option<u64>> {
    Ok(settings::open115_app_id(&app.pool)
        .await?
        .or(app.cfg().open115_app_id))
}

pub(super) async fn get(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    let stored = settings::open115_app_id(&state.app.pool).await?;
    let startup = state.app.cfg().open115_app_id;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(Open115Settings {
            app_id: stored.or(startup).map(|id| id.to_string()),
            startup_app_id: startup.map(|id| id.to_string()),
            source: if stored.is_some() {
                "database"
            } else if startup.is_some() {
                "startup"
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
