use super::*;

pub(super) async fn prewarm_get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<crate::prewarm::View>> {
    let task = TaskId::from_uuid(id);
    sync_tasks::get(&state.app.pool, task)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    crate::prewarm::view(&state.app.pool, task)
        .await
        .map(Json)
        .map_err(|e| ApiError::internal(e.to_string()))
}

pub(super) async fn prewarm_put(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<crate::prewarm::Settings>,
) -> ApiResult<Json<crate::prewarm::View>> {
    let automatic = body.auto_new;
    let policy = body.validate().map_err(ApiError::bad_request)?;
    let task = TaskId::from_uuid(id);
    with_try_lock(&state.app.locks, LockDomain::SyncTask, id, async {
        sync_tasks::get(&state.app.pool, task)
            .await?
            .ok_or_else(|| ApiError::not_found("sync task"))?;
        let next = if policy.enabled() {
            Some(
                crate::prewarm::next_schedule(&policy, OffsetDateTime::now_utc())
                    .map_err(|e| ApiError::bad_request(e.to_string()))?,
            )
        } else {
            None
        };
        vane_db::repos::prewarm::configure(&state.app.pool, task, &policy, automatic, next).await?;
        Ok(())
    })
    .await?;
    state.app.prewarm_signal.notify_one();
    crate::prewarm::view(&state.app.pool, task)
        .await
        .map(Json)
        .map_err(|e| ApiError::internal(e.to_string()))
}

#[derive(serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct RunOptions {
    all: bool,
}

pub(super) async fn prewarm_run(
    axum::extract::Query(options): axum::extract::Query<RunOptions>,
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<crate::prewarm::View>)> {
    let task_id = TaskId::from_uuid(id);
    with_try_lock(&state.app.locks, LockDomain::Prewarm, id, async {
        let store = vane_db::PgPrewarmStore::new(state.app.pool.clone(), state.app.key.clone());
        let commands = vane_media::prewarm::PrewarmCommands::new(&store);
        let now = OffsetDateTime::now_utc();
        if options.all {
            commands.backfill(task_id, now).await
        } else {
            commands.run_now(task_id, now).await
        }
        .map_err(|error| {
            use vane_media::prewarm::CommandError;
            match error {
                CommandError::MissingTask => ApiError::not_found("sync task"),
                CommandError::InvalidState | CommandError::Storage => {
                    ApiError::internal(error.to_string())
                }
                _ => ApiError::conflict(error.to_string()),
            }
        })
    })
    .await?;
    state.app.prewarm_signal.notify_one();
    let view = crate::prewarm::view(&state.app.pool, task_id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok((StatusCode::ACCEPTED, Json(view)))
}

pub(super) async fn prewarm_retry(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    let task = TaskId::from_uuid(id);
    let result = with_try_lock(&state.app.locks, LockDomain::Prewarm, id, async {
        sync_tasks::get(&state.app.pool, task)
            .await?
            .ok_or_else(|| ApiError::not_found("sync task"))?;
        let queued = vane_db::repos::prewarm::retry_failed(&state.app.pool, task).await?;
        Ok(Json(serde_json::json!({"queued":queued})))
    })
    .await?;
    state.app.prewarm_signal.notify_one();
    Ok(result)
}
