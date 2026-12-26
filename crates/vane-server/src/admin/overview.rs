use super::*;

pub(super) async fn overview(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut view = vane_db::repos::console::overview(&state.app.pool).await?;
    view["health"] = serde_json::json!({"status":"ok","database":"up","version":env!("CARGO_PKG_VERSION"),"revision":crate::BUILD_REVISION,"uptime_secs":(OffsetDateTime::now_utc()-state.app.started_at).whole_seconds()});
    view["recovery"] =
        serde_json::to_value(vane_db::repos::recovery::status(&state.app.pool).await?)
            .map_err(|_| ApiError::internal("recovery status unavailable"))?;
    Ok(Json(view))
}

pub(super) async fn home_metrics(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    let mut metrics = vane_db::repos::console::home_metrics(&state.app.pool).await?;
    let (redirects, transcodes) = state.app.proxy.usage().playback_totals();
    metrics["redirects"] = redirects.to_string().into();
    metrics["transcodes"] = transcodes.to_string().into();
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(metrics)).into_response())
}

/// Shared by the home and activity pages. Never refresh a provider on a read.
pub(super) async fn home_recent(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    use vane_db::repos::console;
    let app = &state.app;
    let videos = console::recent_videos(&app.pool).await?;
    let organizing = console::recent_organizing(&app.pool).await?;
    let downloads = app.offline_tasks.recent(&app.pool).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "videos": videos, "organizing": organizing, "downloads": downloads
        })),
    )
        .into_response())
}
