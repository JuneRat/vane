use super::*;
use vane_db::repos::library_requests as repo;
use vane_library::{Error, ManualMode, ManualOptions, ManualStore, Store};

fn error(error: Error) -> ApiError {
    let (status, code) = match error {
        Error::Invalid => (StatusCode::BAD_REQUEST, "invalid_library_request"),
        Error::Conflict => (StatusCode::CONFLICT, "idempotency_conflict"),
        Error::Capacity => (StatusCode::TOO_MANY_REQUESTS, "request_capacity"),
        Error::Changed => (StatusCode::CONFLICT, "binding_changed"),
        Error::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "request_store_unavailable"),
    };
    ApiError::new(status, code, error.to_string())
}
fn limit(state: &AdminState) -> ApiResult<()> {
    state.webhook_limiter.admit().map_err(|_| {
        ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "request rate exceeded",
        )
    })
}
async fn caller(state: &AdminState, headers: &header::HeaderMap) -> ApiResult<repo::Client> {
    limit(state)?;
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() <= 256)
        .ok_or_else(ApiError::unauthorized)?;
    let hash = blake3::hash(token.as_bytes()).to_hex().to_string();
    repo::authenticate(&state.app.pool, &hash)
        .await
        .map_err(error)?
        .ok_or_else(ApiError::unauthorized)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateClient {
    name: String,
}
pub(super) async fn create_client(
    State(state): State<Arc<AdminState>>,
    Path(task): Path<Uuid>,
    Json(body): Json<CreateClient>,
) -> ApiResult<Response> {
    if sync_tasks::get(&state.app.pool, TaskId::from_uuid(task))
        .await?
        .is_none()
    {
        return Err(ApiError::not_found("sync task"));
    }
    let id = Uuid::now_v7();
    let random: [u8; 32] = rand::random();
    let token = format!(
        "vane_{}",
        random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    repo::create_client(
        &state.app.pool,
        id,
        task,
        &body.name,
        &blake3::hash(token.as_bytes()).to_hex(),
    )
    .await
    .map_err(error)?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({"id":id,"task_id":task,"token":token})),
    )
        .into_response())
}
pub(super) async fn clients(
    State(state): State<Arc<AdminState>>,
    Path(task): Path<Uuid>,
) -> ApiResult<Json<Vec<repo::Client>>> {
    Ok(Json(
        repo::clients(&state.app.pool, task).await.map_err(error)?,
    ))
}
pub(super) async fn revoke(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    if !repo::revoke(&state.app.pool, id).await.map_err(error)? {
        return Err(ApiError::not_found("webhook client"));
    }
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Submit {
    path: String,
}
fn view(request: &vane_library::Request) -> serde_json::Value {
    serde_json::json!({"request_id":request.id(),"run_id":request.id(),"task_id":request.target().binding.task_id,
        "path":request.target().relative_path,"directory_id":request.target().directory_id,
        "source":match request.origin() { vane_library::Origin::Webhook(_)=>"webhook",vane_library::Origin::Organizer=>"organizer",vane_library::Origin::Scheduled=>"scheduled",vane_library::Origin::Event=>"event",vane_library::Origin::Manual=>"manual",vane_library::Origin::Cron=>"cron",vane_library::Origin::EventBatch=>"event_batch" },"scope":request.scope(),"actions":request.actions(),"manual":request.manual(),"cron":request.cron(),"events":request.events(),
        "retry_supported":vane_library::retry::supported(request),"state":request.state(),"issue":request.issue(),"cancel_requested":request.cancelled()})
}

pub(super) async fn submit_manual(
    state: &AdminState,
    task: Uuid,
    body: RunRequest,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let mode = match parse_run_mode(body.mode.as_deref())? {
        SyncRunMode::Full => ManualMode::Full,
        SyncRunMode::Incremental => ManualMode::Incremental,
        _ => return Err(error(Error::Invalid)),
    };
    let options = ManualOptions {
        mode,
        force: body.force,
    };
    let relative = options.relative(body.directory.as_deref()).map_err(error)?;
    let key = body
        .idempotency_key
        .unwrap_or_else(|| Uuid::now_v7().to_string());
    vane_library::validate_key(&key).map_err(error)?;
    let store = repo::PgStore(state.app.pool.clone());
    if let Some(request) = store.find_manual(task, &key).await.map_err(error)? {
        request.replay_manual(options, &relative).map_err(error)?;
        return Ok((StatusCode::ACCEPTED, Json(view(&request))));
    }
    vane_db::repos::recovery::require(&state.app.pool).await?;
    let task_row = sync_tasks::get(&state.app.pool, TaskId::from_uuid(task))
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    if task_row.retired_at().is_some() {
        return Err(AdapterError::TaskRetired(task_row.id()).into());
    }
    let (binding, _) = repo::binding(&state.app.pool, task, crate::library::revision(&state.app))
        .await
        .map_err(error)?;
    let reader = crate::library::CloudReader::new(&state.app, binding.account_id)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "cloud_unavailable",
                "cloud access unavailable",
            )
        })?;
    let request = tokio::time::timeout(
        Duration::from_secs(30),
        vane_library::accept_manual(&store, &reader, &key, binding, relative, options),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "observation_timeout",
            "directory observation timed out",
        )
    })?
    .map_err(|e| match e {
        vane_library::AdmissionError::Request(e) => error(e),
        vane_library::AdmissionError::Cloud(vane_cloud::Error::NotFound) => {
            ApiError::not_found("remote directory")
        }
        vane_library::AdmissionError::Cloud(_) => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "observation_unavailable",
            "complete directory observation unavailable",
        ),
    })?;
    Ok((StatusCode::ACCEPTED, Json(view(&request))))
}

#[derive(Deserialize)]
pub(super) struct RequestPage {
    after: Option<Uuid>,
    #[serde(default)]
    newest_first: bool,
}
#[derive(Deserialize)]
pub(super) struct CoveragePage {
    after: Option<String>,
}
pub(super) async fn admin_list(
    State(state): State<Arc<AdminState>>,
    Path(task): Path<Uuid>,
    Query(query): Query<RequestPage>,
) -> ApiResult<Json<serde_json::Value>> {
    let requests = if query.newest_first {
        repo::recent_page(&state.app.pool, task, query.after).await
    } else {
        repo::page(&state.app.pool, task, query.after).await
    }
    .map_err(error)?;
    Ok(Json(
        serde_json::json!({"items":requests.iter().map(view).collect::<Vec<_>>(),"next_cursor":requests.last().filter(|_|requests.len()==100).map(|r|r.id())}),
    ))
}
pub(super) async fn coverage(
    State(state): State<Arc<AdminState>>,
    Path(task): Path<Uuid>,
    Query(query): Query<CoveragePage>,
) -> ApiResult<Json<serde_json::Value>> {
    if query
        .after
        .as_ref()
        .is_some_and(|v| v.len() > 64 || FileId::new(v).is_err())
    {
        return Err(ApiError::bad_request("invalid coverage cursor"));
    }
    let items =
        vane_db::repos::library_observations::coverage_page(&state.app.pool, task, query.after)
            .await?;
    Ok(Json(
        serde_json::json!({"next_cursor":items.last().filter(|_|items.len()==100).map(|c|&c.directory_id),"items":items}),
    ))
}
async fn admin_owned(state: &AdminState, task: Uuid, id: Uuid) -> ApiResult<vane_library::Request> {
    repo::PgStore(state.app.pool.clone())
        .get(id)
        .await
        .map_err(error)?
        .filter(|r| r.target().binding.task_id == task)
        .ok_or_else(|| ApiError::not_found("library request"))
}
pub(super) async fn admin_get(
    State(state): State<Arc<AdminState>>,
    Path((task, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<serde_json::Value>> {
    let request = admin_owned(&state, task, id).await?;
    let run = sync_runs::get(&state.app.pool, vane_core::ids::SyncRunId::from_uuid(id))
        .await?
        .map(run_out);
    Ok(Json(
        serde_json::json!({"request":view(&request),"retry_of":repo::retry_parent(&state.app.pool,id).await.map_err(error)?,"organizer_execution_id":repo::organizer_execution(&state.app.pool,id).await.map_err(error)?,"run":run,"observation":vane_db::repos::library_observations::get(&state.app.pool,id).await?}),
    ))
}
pub(super) async fn admin_cancel(
    State(state): State<Arc<AdminState>>,
    Path((task, id)): Path<(Uuid, Uuid)>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    admin_owned(&state, task, id).await?;
    repo::cancel(&state.app.pool, id).await.map_err(error)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(view(&admin_owned(&state, task, id).await?)),
    ))
}
pub(super) async fn submit(
    State(state): State<Arc<AdminState>>,
    headers: header::HeaderMap,
    body: Option<Json<Submit>>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let caller = caller(&state, &headers).await?;
    let key = headers
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::bad_request("Idempotency-Key is required"))?;
    vane_library::validate_key(key).map_err(error)?;
    let Json(body) =
        body.ok_or_else(|| ApiError::bad_request("a JSON body with path is required"))?;
    let store = repo::PgStore(state.app.pool.clone());
    if let Some(request) = store.find(caller.id, key).await.map_err(error)? {
        request.replay(&body.path).map_err(error)?;
        return Ok((StatusCode::ACCEPTED, Json(view(&request))));
    }
    vane_db::repos::recovery::require(&state.app.pool).await?;
    let (binding, enabled) = repo::binding(
        &state.app.pool,
        caller.task_id,
        crate::library::revision(&state.app),
    )
    .await
    .map_err(error)?;
    if !enabled {
        return Err(error(Error::Changed));
    }
    let reader = crate::library::CloudReader::new(&state.app, binding.account_id)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "cloud_unavailable",
                "cloud access unavailable",
            )
        })?;
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        vane_library::accept(&store, &reader, caller.id, key, binding, &body.path),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "observation_timeout",
            "directory observation timed out",
        )
    })?;
    let request = result.map_err(|e| match e {
        vane_library::AdmissionError::Request(e) => error(e),
        vane_library::AdmissionError::Cloud(vane_cloud::Error::NotFound) => {
            ApiError::not_found("remote directory")
        }
        vane_library::AdmissionError::Cloud(_) => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "observation_unavailable",
            "complete directory observation unavailable",
        ),
    })?;
    Ok((StatusCode::ACCEPTED, Json(view(&request))))
}
async fn owned(
    state: &AdminState,
    headers: &header::HeaderMap,
    id: Uuid,
) -> ApiResult<vane_library::Request> {
    let caller = caller(state, headers).await?;
    repo::PgStore(state.app.pool.clone())
        .get(id)
        .await
        .map_err(error)?
        .filter(|r| {
            r.caller_id() == Some(caller.id) && r.target().binding.task_id == caller.task_id
        })
        .ok_or_else(|| ApiError::not_found("library request"))
}
pub(super) async fn get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    headers: header::HeaderMap,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(view(&owned(&state, &headers, id).await?)))
}
pub(super) async fn cancel(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    headers: header::HeaderMap,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let request = owned(&state, &headers, id).await?;
    if !request.state().terminal() {
        repo::cancel(&state.app.pool, id).await.map_err(error)?;
    }
    let request = owned(&state, &headers, id).await?;
    Ok((StatusCode::ACCEPTED, Json(view(&request))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RetryRequest {
    key: String,
}
pub(super) async fn admin_retry(
    State(state): State<Arc<AdminState>>,
    Path((task, id)): Path<(Uuid, Uuid)>,
    Json(body): Json<RetryRequest>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    use vane_library::retry::RetryStore;
    let original = admin_owned(&state, task, id).await?;
    vane_library::validate_key(&body.key).map_err(error)?;
    let store = repo::PgStore(state.app.pool.clone());
    // Replay is observable even if binding, credentials or recovery admission changed.
    if let Some((parent, next)) = store.find_retry(task, &body.key).await.map_err(error)? {
        if parent != id {
            return Err(error(Error::Conflict));
        }
        return Ok((StatusCode::ACCEPTED, Json(view(&next))));
    }
    vane_db::repos::recovery::require(&state.app.pool).await?;
    let (binding, _) = repo::binding(&state.app.pool, task, crate::library::revision(&state.app))
        .await
        .map_err(error)?;
    vane_library::retry::plan(&original, &body.key, &binding).map_err(error)?;
    let reader = crate::library::CloudReader::new(&state.app, binding.account_id)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "cloud_unavailable",
                "cloud access unavailable",
            )
        })?;
    let next = tokio::time::timeout(
        Duration::from_secs(30),
        vane_library::retry::accept(&store, &reader, &original, &body.key, &binding),
    )
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "observation_timeout",
            "directory verification timed out",
        )
    })?
    .map_err(|e| match e {
        vane_library::AdmissionError::Request(e) => error(e),
        vane_library::AdmissionError::Cloud(
            vane_cloud::Error::Unavailable
            | vane_cloud::Error::Incomplete
            | vane_cloud::Error::Budget,
        ) => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "observation_unavailable",
            "complete directory observation unavailable",
        ),
        vane_library::AdmissionError::Cloud(_) => ApiError::new(
            StatusCode::CONFLICT,
            "retry_target_changed",
            "original directory identity or location changed",
        ),
    })?;
    Ok((StatusCode::ACCEPTED, Json(view(&next))))
}
