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
