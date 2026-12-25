use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Page {
    after: Option<Uuid>,
}

pub(super) async fn get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Query(page): Query<Page>,
) -> ApiResult<Response> {
    let task = TaskId::from_uuid(id);
    if sync_tasks::get_row(&state.app.pool, task).await?.is_none() {
        return Err(ApiError::not_found("sync task"));
    }
    let snapshot = vane_db::PgRefreshStore::new(state.app.pool.clone(), state.app.key.clone())
        .status_page(task, page.after)
        .await
        .map_err(|_| ApiError::internal("媒体刷新状态无法读取，请稍后重试或检查保存的配置"))?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(snapshot)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    media_server_id: Uuid,
    library_id: String,
}

pub(super) async fn request(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(target): Json<Target>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    if !vane_media::control::valid_library_id(&target.library_id) {
        return Err(ApiError::bad_request("请选择具体媒体库"));
    }
    if !vane_db::repos::media_refresh::enqueue_bound(
        &state.app.pool,
        TaskId::from_uuid(id),
        MediaServerId::from_uuid(target.media_server_id),
        &target.library_id,
    )
    .await?
    {
        return Err(ApiError::conflict(
            "请核对绑定和启用状态，已有待处理或结果未知的刷新不能重复提交",
        ));
    }
    state.app.refresh_signal.notify_one();
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"queued":true})),
    ))
}
