use super::*;

pub(super) async fn run_cancel(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    use vane_library::Store;
    let requests = vane_db::repos::library_requests::PgStore(state.app.pool.clone());
    if requests
        .get(id)
        .await
        .map_err(|_| ApiError::internal("request store unavailable"))?
        .is_some()
    {
        vane_db::repos::library_requests::cancel(&state.app.pool, id)
            .await
            .map_err(|_| ApiError::internal("request store unavailable"))?;
        state.app.wake_library();
        return Ok((
            StatusCode::ACCEPTED,
            Json(serde_json::json!({"status":"cancelling", "run_id":id, "request_id":id})),
        ));
    }
    let run_id = vane_core::ids::SyncRunId::from_uuid(id);
    let run = sync_runs::get(&state.app.pool, run_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync run"))?;
    if !sync_runs::request_cancel(&state.app.pool, run_id).await? {
        return Err(ApiError::conflict("sync run already finished"));
    }
    // The engine observes the persisted flag at safe boundaries. This waiter
    // also settles paused runs and the race between pause and lock release.
    let pool = state.app.pool.clone();
    let locks = state.app.locks.clone();
    state.app.runs.spawn(async move {
        let result = async {
            loop {
                let Some(current) = sync_runs::get(&pool, run_id).await? else {
                    return Ok::<_, DbError>(());
                };
                if !matches!(
                    current.status()?,
                    SyncRunStatus::Running | SyncRunStatus::PausedCooldown
                ) {
                    return Ok(());
                }
                // Never pin a pool connection while waiting for a live run:
                // its executor still needs database access to finish safely.
                if let Some(lock) = locks.try_acquire(LockDomain::SyncTask, run.task_id).await? {
                    let result = sync_runs::finish_cancelled(&pool, run_id).await;
                    lock.unlock().await?;
                    result?;
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
        .await;
        if let Err(e) = result {
            tracing::warn!(error=%e, "could not settle cancelled sync run");
        }
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"status":"cancelling", "run_id":id})),
    ))
}

#[derive(Deserialize, Default)]
pub(super) struct RunsQuery {
    pub(super) task_id: Option<Uuid>,
    #[serde(default)]
    pub(super) limit: Option<i64>,
    pub(super) status: Option<String>,
    pub(super) mode: Option<String>,
    pub(super) before: Option<Uuid>,
}

#[derive(Serialize)]
pub(super) struct SyncRunOut {
    pub(super) request_owned: bool,
    pub(super) scope_path: Option<String>,
    pub(super) progress: Option<vane_library_adapter::progress::RunProgress>,
    pub(super) cancel_requested: bool,
    pub(super) id: Uuid,
    pub(super) task_id: Uuid,
    pub(super) run_seq: i64,
    pub(super) mode: String,
    pub(super) status: String,
    pub(super) failed_dirs: i32,
    pub(super) baseline_video_count: i32,
    pub(super) baseline_meta_count: i32,
    pub(super) stats: serde_json::Value,
    pub(super) error_summary: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    pub(super) started_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    pub(super) finished_at: Option<OffsetDateTime>,
}

pub(super) fn run_out(r: SyncRunRow) -> SyncRunOut {
    SyncRunOut {
        request_owned: r.requested_target_id.is_some(),
        scope_path: r.scope_path,
        progress: if r.progress.as_object().is_some_and(|v| !v.is_empty()) {
            serde_json::from_value(r.progress).ok()
        } else {
            None
        },
        cancel_requested: r.cancel_requested,
        id: r.id,
        task_id: r.task_id,
        run_seq: r.run_seq,
        mode: r.mode,
        status: r.status,
        failed_dirs: r.failed_dirs,
        baseline_video_count: r.baseline_video_count,
        baseline_meta_count: r.baseline_meta_count,
        stats: r.stats,
        error_summary: r.error_summary,
        started_at: r.started_at,
        finished_at: r.finished_at,
    }
}

pub(super) async fn run_get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<SyncRunOut>> {
    let row = sync_runs::get(&state.app.pool, vane_core::ids::SyncRunId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("sync run not found"))?;
    Ok(Json(run_out(row)))
}

pub(super) async fn runs_list(
    State(state): State<Arc<AdminState>>,
    Query(q): Query<RunsQuery>,
) -> ApiResult<Json<Vec<SyncRunOut>>> {
    let limit = q.limit.unwrap_or(20).clamp(1, 200);
    let status = q
        .status
        .as_deref()
        .map(parse_enum::<SyncRunStatus>)
        .transpose()?;
    let mode = q
        .mode
        .as_deref()
        .map(parse_enum::<SyncRunMode>)
        .transpose()?;
    let rows = sync_runs::list_page(
        &state.app.pool,
        q.task_id.map(TaskId::from_uuid),
        status,
        mode,
        q.before.map(vane_core::ids::SyncRunId::from_uuid),
        limit,
    )
    .await?;
    Ok(Json(rows.into_iter().map(run_out).collect()))
}
