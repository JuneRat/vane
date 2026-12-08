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
    crate::prewarm::view(&state.app.pool, task)
        .await
        .map(Json)
        .map_err(|e| ApiError::internal(e.to_string()))
}

pub(super) async fn prewarm_run(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<crate::prewarm::View>)> {
    let task_id = TaskId::from_uuid(id);
    let task = sync_tasks::get(&state.app.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    if !task.enabled() {
        return Err(ApiError::conflict("enable the task before prewarming"));
    }
    let account = account_repo::get(&state.app.pool, task.account_id())
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    if account.status != AccountStatus::Active.as_str() {
        return Err(ApiError::conflict("account is not active"));
    }
    if media_servers::bindings_for_task(&state.app.pool, task_id)
        .await?
        .is_empty()
    {
        return Err(ApiError::conflict("bind a media server before prewarming"));
    }
    let queued = with_try_lock(&state.app.locks, LockDomain::Prewarm, id, async {
        let previous = crate::prewarm::view(&state.app.pool, task_id)
            .await
            .map_err(|e| ApiError::internal(e.to_string()))?;
        let config = previous.config;
        let policy = vane_media::prewarm::PrewarmPolicy::new(
            config.enabled,
            config.cron_expr,
            config.interval_secs,
            config.max_items,
        )
        .map_err(|_| ApiError::internal("invalid stored prewarm policy"))?;
        let not_before = previous
            .state
            .manual_not_before(&policy, OffsetDateTime::now_utc())
            .map_err(|_| ApiError::internal("invalid stored prewarm deadline"))?;
        let queued =
            vane_db::repos::prewarm::request_manual(&state.app.pool, task_id, not_before).await?;
        Ok(queued)
    })
    .await?;
    if !queued {
        return Err(ApiError::conflict("prewarm is already queued or running"));
    }
    let view = crate::prewarm::view(&state.app.pool, task_id)
        .await
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok((StatusCode::ACCEPTED, Json(view)))
}
