use super::*;

#[derive(Deserialize, Default)]
pub(super) struct PendingQuery {
    pub(super) task_id: Option<Uuid>,
    pub(super) after: Option<Uuid>,
    pub(super) limit: Option<i64>,
}

#[derive(Serialize)]
pub(super) struct PendingDeleteOut {
    pub(super) id: Uuid,
    pub(super) task_id: Uuid,
    pub(super) sync_run_id: Uuid,
    pub(super) sync_run_seq: i64,
    pub(super) media_file_id: Uuid,
    pub(super) file_id: String,
    pub(super) file_category: String,
    pub(super) local_rel_path: String,
    pub(super) expected_row_version: String,
    pub(super) resolution: String,
}

pub(super) fn pending_out(r: PendingDeleteRow) -> PendingDeleteOut {
    PendingDeleteOut {
        id: r.id,
        task_id: r.task_id,
        sync_run_id: r.sync_run_id,
        sync_run_seq: r.sync_run_seq,
        media_file_id: r.media_file_id,
        file_id: r.file_id,
        file_category: r.file_category,
        local_rel_path: r.local_rel_path,
        expected_row_version: r.expected_row_version.to_string(),
        resolution: r.resolution,
    }
}

pub(super) async fn pending_list(
    State(state): State<Arc<AdminState>>,
    Query(q): Query<PendingQuery>,
) -> ApiResult<Json<Vec<PendingDeleteOut>>> {
    Ok(Json(
        vane_db::repos::console::pending(
            &state.app.pool,
            q.task_id,
            q.after,
            q.limit.unwrap_or(200),
        )
        .await?
        .into_iter()
        .map(pending_out)
        .collect(),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApprovalRequest {
    pub(super) task_id: Uuid,
    #[serde(default)]
    pub(super) ids: Option<Vec<Uuid>>,
    #[serde(default)]
    pub(super) skip_remote_recheck: bool,
}

pub(super) fn selection(ids: Option<Vec<Uuid>>) -> ApiResult<ApprovalSelection> {
    match ids {
        None => Ok(ApprovalSelection::All),
        // An explicit empty list selects nothing. Treating it as "all" would
        // let a client whose filter matched no entry approve every frozen
        // deletion of the task; the whole batch must be asked for explicitly
        // by omitting `ids`.
        Some(ids) if ids.is_empty() => Err(ApiError::bad_request(
            "ids must name at least one pending entry; omit it to select all",
        )),
        Some(ids) => Ok(ApprovalSelection::Only(
            ids.into_iter()
                .map(vane_core::ids::PendingDeleteId::from_uuid)
                .collect(),
        )),
    }
}

pub(super) async fn pending_approve(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<ApprovalRequest>,
) -> ApiResult<Json<vane_sync::ApprovalReport>> {
    let task_id = TaskId::from_uuid(body.task_id);
    let report = state
        .app
        .engine
        .approve_pending(
            task_id,
            selection(body.ids)?,
            ApprovalOptions {
                skip_remote_recheck: body.skip_remote_recheck,
            },
        )
        .await?;
    if !report.resolved.is_empty() {
        state.app.notifier.schedule(task_id);
    }
    Ok(Json(report))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RejectRequest {
    pub(super) task_id: Uuid,
    #[serde(default)]
    pub(super) ids: Option<Vec<Uuid>>,
}

pub(super) async fn pending_reject(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<RejectRequest>,
) -> ApiResult<Json<vane_sync::ApprovalReport>> {
    let report = state
        .app
        .engine
        .reject_pending(TaskId::from_uuid(body.task_id), selection(body.ids)?)
        .await?;
    Ok(Json(report))
}
