//! Managed-file catalog and task-scoped repair admission. All routes use Admin Bearer.
use super::*;
use vane_core::ids::MediaFileId;
use vane_db::repos::media_files;
use vane_library::{
    entity::MediaFile,
    enums::{FileCategory, FileStatus},
};
use vane_library_adapter::{
    materialize::{LocalFileState, inspect_local},
    repair::{RepairAction, RepairFile, RepairRequest},
};

fn rfc3339(date: OffsetDateTime) -> String {
    date.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

#[derive(Default, Deserialize)]
pub(super) struct FileQuery {
    task_id: Option<Uuid>,
    status: Option<String>,
    #[serde(default)]
    attention: bool,
    category: Option<String>,
    #[serde(default)]
    q: String,
    after: Option<Uuid>,
    limit: Option<i64>,
}

fn file_out(file: &MediaFile) -> serde_json::Value {
    serde_json::json!({
        "id": file.id().as_uuid(), "task_id": file.task_id().as_uuid(),
        "file_id": file.file_id().as_str(), "category": file.category().as_str(),
        "status": file.status().as_str(), "remote_rel_path": file.remote_rel_path(),
        "local_rel_path": file.local_rel_path(), "pending_target_path": file.pending_target_path(),
        "size_bytes": file.size_bytes().to_string(), "sha1": file.sha1().map(|v| v.as_str()),
        "remote_mtime": file.remote_mtime().map(rfc3339),
        "last_seen_at": rfc3339(file.last_seen_at()),
        "row_version": file.row_version().to_string(),
        "delete_protected": file.delete_protected(),
        "can_retry": !matches!(file.status(), FileStatus::Deleted | FileStatus::DeleteFrozen),
        "can_rebuild_strm": file.status() == FileStatus::Active && file.category() == FileCategory::Video})
}

pub(super) async fn list(
    State(state): State<Arc<AdminState>>,
    Query(query): Query<FileQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit)
        || query.q.chars().count() > 256
        || query.q.chars().any(char::is_control)
    {
        return Err(ApiError::bad_request(
            "limit must be 1..=200 and search text at most 256 characters without controls",
        ));
    }
    let filter = media_files::CatalogFilter {
        task: query.task_id.map(TaskId::from_uuid),
        status: None,
        statuses: if let Some(status) = query.status.as_deref() {
            status
                .split(',')
                .map(str::parse::<FileStatus>)
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| ApiError::bad_request("invalid file status"))?
        } else if query.attention {
            vec![
                FileStatus::ConflictCreate,
                FileStatus::ConflictMove,
                FileStatus::Writing,
                FileStatus::Moving,
                FileStatus::DeleteFrozen,
            ]
        } else {
            vec![]
        },
        category: query
            .category
            .as_deref()
            .map(str::parse::<FileCategory>)
            .transpose()
            .map_err(|_| ApiError::bad_request("invalid file category"))?,
        query: query.q.trim(),
        after: query.after,
    };
    let mut rows = media_files::catalog_page(&state.app.pool, &filter, limit + 1).await?;
    let next = if rows.len() > limit as usize {
        rows.pop();
        rows.last().map(|r| r.id().as_uuid())
    } else {
        None
    };
    Ok(Json(
        serde_json::json!({"items": rows.iter().map(file_out).collect::<Vec<_>>(), "next": next}),
    ))
}

pub(super) async fn recent(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<Vec<serde_json::Value>>> {
    Ok(Json(
        vane_db::repos::console::recent_videos(&state.app.pool).await?,
    ))
}

pub(super) async fn detail(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    let app = &state.app;
    let file = media_files::get(&app.pool, MediaFileId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("managed file"))?;
    inspect(&state, file).await
}

#[derive(Deserialize)]
pub(super) struct RemoteFile {
    task_id: Uuid,
    file_id: String,
}

/// Run issues carry a provider ID, scoped to one output. Never match by path.
pub(super) async fn by_remote(
    State(state): State<Arc<AdminState>>,
    Query(query): Query<RemoteFile>,
) -> ApiResult<Json<serde_json::Value>> {
    let remote = vane_core::ids::FileId::new(&query.file_id)
        .map_err(|_| ApiError::bad_request("invalid remote file id"))?;
    let file = media_files::get_by_file_id(
        &state.app.pool,
        TaskId::from_uuid(query.task_id),
        remote.as_str(),
    )
    .await?
    .ok_or_else(|| ApiError::not_found("managed file"))?;
    inspect(&state, file).await
}

async fn inspect(state: &AdminState, file: MediaFile) -> ApiResult<Json<serde_json::Value>> {
    let app = &state.app;
    let id = file.id().as_uuid();
    let task = sync_tasks::get(&app.pool, file.task_id())
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let mut output = file_out(&file);
    let mut version = file.row_version();
    let local = match Arc::clone(&state.file_inspections).try_acquire_owned() {
        Err(_) => "BUSY".to_owned(),
        Ok(permit) => match app
            .locks
            .try_acquire(LockDomain::SyncTask, task.id().as_uuid())
            .await?
        {
            None => "BUSY".to_owned(),
            Some(guard) => {
                let result = media_files::get(&app.pool, file.id())
                    .await
                    .map_err(ApiError::from)
                    .and_then(|file| file.ok_or_else(|| ApiError::not_found("managed file")));
                let file = match result {
                    Ok(current)
                        if current.task_id() == file.task_id()
                            && current.file_id() == file.file_id() =>
                    {
                        current
                    }
                    Ok(_) => {
                        guard.unlock().await?;
                        return Err(ApiError::conflict("managed file identity changed"));
                    }
                    Err(error) => {
                        guard.unlock().await?;
                        return Err(error);
                    }
                };
                output = file_out(&file);
                version = file.row_version();
                let root = app
                    .engine
                    .open_task_root(task.id(), task.local_root().as_str())
                    .await;
                let policy = app.engine.policy();
                let identity =
                    vane_db::repos::account_auth::required_identity(&app.pool, file.account_id())
                        .await;
                let (inspected, guard) = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let result = root.map_or(LocalFileState::Unavailable, |root| {
                        identity.map_or(LocalFileState::Unavailable, |uid| {
                            inspect_local(&root, &file, &policy, &uid)
                        })
                    });
                    (result, guard)
                })
                .await
                .map_err(|_| ApiError::internal("local inspection failed"))?;
                guard.unlock().await?;
                serde_json::to_value(inspected)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| "UNAVAILABLE".to_owned())
            }
        },
    };
    Ok(Json(serde_json::json!({
        "file": output,
        "same_path": media_files::same_path_videos(&app.pool,file.id()).await?.iter().map(file_out).collect::<Vec<_>>(),
        "observation": vane_db::repos::console::file_observation(&app.pool,id,i64::try_from(version).map_err(|_| ApiError::internal("invalid file version"))?).await?,
        "task": {"id": task.id().as_uuid(), "name": task.name(), "local_root": task.local_root().as_str(), "remote_root_path": task.remote_root_path().as_str()},
        "local": {"state": local, "checked_at": rfc3339(OffsetDateTime::now_utc())}})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RepairIn {
    action: RepairAction,
    files: Vec<RepairFileIn>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepairFileIn {
    id: Uuid,
    row_version: String,
}

pub(super) async fn repair(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<RepairIn>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let task_id = TaskId::from_uuid(id);
    let files = body
        .files
        .into_iter()
        .map(|f| {
            let version = f.row_version.parse::<u64>().map_err(|_| {
                ApiError::bad_request("row_version must be a positive integer string")
            })?;
            Ok(RepairFile {
                id: f.id,
                row_version: version,
            })
        })
        .collect::<ApiResult<Vec<_>>>()?;
    let count = files.len();
    let request = RepairRequest::new(body.action, files)
        .map_err(|_| ApiError::bad_request("select 1..=100 distinct files with valid versions"))?;
    let reserved = state
        .app
        .engine
        .try_reserve_repair(task_id, request)
        .await?;
    let run_id = reserved.run_id().map(|id| id.as_uuid());
    if let Err(reserved) = state.app.runs.spawn_with(reserved, move |reserved| async move {
        match reserved.run().await {
            Ok(outcome) => tracing::info!(task = %task_id, status = ?outcome.report().status, "selected file repair finished"),
            Err(_) => tracing::warn!(task = %task_id, "selected file repair failed; inspect run issues")}
    }) {
        reserved.abandon().await?;
        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "shutting_down", "server is shutting down"));
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(
            serde_json::json!({"status": "started", "task_id": id, "run_id": run_id, "mode": "FILE_REPAIR", "selected": count}),
        ),
    ))
}
