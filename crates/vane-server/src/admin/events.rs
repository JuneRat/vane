//! Generic event queue administration. Account authorization is provider-specific.
use super::*;
use vane_db::repos::events as repo;

pub(super) async fn jobs(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    let task = TaskId::from_uuid(id);
    let rows = repo::jobs(&state.app.pool, task).await?;
    let metrics = metrics(&state.app, None, Some(task)).await?;
    Ok(Json(
        serde_json::json!({"items":rows.into_iter().map(|r|serde_json::json!({"id":r.id,"file_id":r.file_id,"name":r.hint.get("name"),"parent_id":r.hint.get("parent_id"),"pending":r.pending,"needs_review":r.needs_review,"issue_code":r.issue_code,"last_run_id":r.last_run_id})).collect::<Vec<_>>(),"limit":100,"metrics":metrics}),
    ))
}
pub(super) async fn retry(
    State(state): State<Arc<AdminState>>,
    Path((id, job)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    if !repo::retry(&state.app.pool, TaskId::from_uuid(id), job).await? {
        return Err(ApiError::not_found("event job"));
    }
    Ok(StatusCode::NO_CONTENT)
}
pub(super) async fn dismiss(
    State(state): State<Arc<AdminState>>,
    Path((id, job)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    if !repo::dismiss(&state.app.pool, TaskId::from_uuid(id), job).await? {
        return Err(ApiError::conflict("事件仍待处理，或已经不存在"));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn directory(
    State(state): State<Arc<AdminState>>,
    Path((id, job)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<serde_json::Value>> {
    let task_id = TaskId::from_uuid(id);
    let task = sync_tasks::get(&state.app.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("task"))?;
    let hint = repo::job(&state.app.pool, task_id, job)
        .await?
        .ok_or_else(|| ApiError::not_found("event job"))?;
    let parent = hint
        .hint
        .get("parent_id")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ApiError::conflict("事件没有可信父目录，请手动选择目录"))?;
    let parent = vane_core::ids::FileId::new(parent)
        .map_err(|_| ApiError::conflict("父目录不可解析，请手动选择目录"))?;
    let chain = super::directories::resolve(&state.app, task.account_id(), &parent).await?;
    let root = chain
        .iter()
        .position(|d| d.id == task.remote_root_id().as_str())
        .ok_or_else(|| ApiError::conflict("父目录当前不在任务根内，请手动核对"))?;
    let relative = chain[root + 1..]
        .iter()
        .map(|d| d.name.as_str())
        .collect::<Vec<_>>()
        .join("/");
    let directory = if relative.is_empty() { "/" } else { &relative };
    Ok(Json(
        serde_json::json!({"directory":directory,"parent_id":parent.as_str()}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Batch {
    ids: Vec<Uuid>,
    action: String,
}
pub(super) async fn batch(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(mut body): Json<Batch>,
) -> ApiResult<Json<serde_json::Value>> {
    if body.ids.is_empty()
        || body.ids.len() > 100
        || !matches!(body.action.as_str(), "retry" | "dismiss")
    {
        return Err(ApiError::bad_request(
            "select 1..100 event jobs and retry or dismiss",
        ));
    }
    body.ids.sort();
    body.ids.dedup();
    let changed = repo::batch(
        &state.app.pool,
        TaskId::from_uuid(id),
        &body.ids,
        body.action == "retry",
    )
    .await?;
    Ok(Json(
        serde_json::json!({"changed":changed,"skipped":body.ids.len() as u64-changed}),
    ))
}

pub(super) async fn metrics(
    app: &App,
    account: Option<AccountId>,
    task: Option<TaskId>,
) -> ApiResult<serde_json::Value> {
    let (queue, runs) = repo::metrics(&app.pool, account, task).await?;
    let oldest = queue.oldest_pending_at.and_then(|t| {
        t.format(&time::format_description::well_known::Rfc3339)
            .ok()
    });
    Ok(
        serde_json::json!({"pending":queue.pending.to_string(),"needs_review":queue.needs_review.to_string(),
        "oldest_pending_at":oldest,"batches":runs.batches,"directory_requests":runs.directory_requests,
        "merged_reconciliations":runs.merged_reconciliations,
        "quiet_seconds":15,"max_wait_seconds":120,"batch_max_hints":64}),
    )
}

pub(super) async fn status(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    account_repo::get(&state.app.pool, AccountId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    Ok(Json(view(&state.app, id).await?))
}
pub(super) async fn view(app: &App, id: Uuid) -> ApiResult<serde_json::Value> {
    let account = AccountId::from_uuid(id);
    let row = repo::source(&app.pool, account).await?;
    let metrics = metrics(app, Some(account), None).await?;
    let pending = &metrics["pending"];
    let review = &metrics["needs_review"];
    let date = |t: Option<OffsetDateTime>| {
        t.and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
    };
    Ok(match row {
        None => {
            serde_json::json!({"configured":false,"enabled":false,"pending":pending,"needs_review":review,"metrics":metrics})
        }
        Some(r) => {
            serde_json::json!({"configured":true,"enabled":r.enabled,"coverage_gap":r.coverage_gap,"gap_start":date(r.gap_start),"gap_end":date(r.gap_end),"last_poll_at":date(r.last_poll_at),"last_success_at":date(r.last_success_at),"next_poll_at":date(Some(r.next_poll_at)),"issue_code":r.issue_code,"pending":pending,"needs_review":review,"metrics":metrics})
        }
    })
}
