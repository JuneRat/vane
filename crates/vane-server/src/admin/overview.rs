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
