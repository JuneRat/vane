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
    state.app.wake_library();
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
    sync_tasks::get(&state.app.pool, TaskId::from_uuid(task))
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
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
    super::tasks::require_sync(
        &state.app,
        reader.driver_kind().as_str(),
        mode == ManualMode::Incremental,
    )?;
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
    state.app.wake_library();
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
    state.app.wake_library();
    Ok((
        StatusCode::ACCEPTED,
        Json(view(&admin_owned(&state, task, id).await?)),
    ))
}
async fn accept_webhook(
    state: &AdminState,
    caller: repo::Client,
    key: &str,
    path: &str,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    vane_library::validate_key(key).map_err(error)?;
    let store = repo::PgStore(state.app.pool.clone());
    if let Some(request) = store.find(caller.id, key).await.map_err(error)? {
        request.replay(path).map_err(error)?;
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
        vane_library::accept(&store, &reader, caller.id, key, binding, path),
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
    state.app.wake_library();
    Ok((StatusCode::ACCEPTED, Json(view(&request))))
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
    let Json(body) =
        body.ok_or_else(|| ApiError::bad_request("a JSON body with path is required"))?;
    accept_webhook(&state, caller, key, &body.path).await
}

/// Ecosystem-friendly webhook endpoint (`POST /api/v1/library/webhook`):
/// accepts extra JSON fields from MoviePilot / CloudSaver / custom download
/// hooks, extracts directory (or parent-of-file) paths, and automatically
/// deduplicates when `Idempotency-Key` is omitted:
/// - payloads carrying a specific file path (e.g. `data.transferinfo.target_item.path`
///   or `file_path`) include it in the 5-minute window key so consecutive episodes
///   in the same season folder are not swallowed while retries of the same file
///   still deduplicate;
/// - auto-keyed callbacks coalesce into an existing unstarted (`waiting`, no run
///   bound, not cancelled) webhook request for the same directory, and otherwise
///   create a fresh request once the previous scan has already started observing
///   or settled.
///
/// All task-scope, path-boundary, body-limit (256 KiB), and rate-limit rules apply.
pub(super) async fn submit_compat(
    State(state): State<Arc<AdminState>>,
    req: Request,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let caller = caller(&state, req.headers()).await?;
    let explicit_header_key = req
        .headers()
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let payload = extract_compat_json(req, &state).await?;
    let target = extract_compat_target(&payload)
        .ok_or_else(|| ApiError::bad_request("missing valid path field in webhook payload"))?;
    if let Some(explicit) = explicit_header_key.or_else(|| extract_compat_key(&payload)) {
        return accept_webhook(&state, caller, &explicit, &target.dir_path).await;
    }
    accept_compat_auto(&state, caller, &target).await
}

async fn extract_compat_json<S: Send + Sync>(
    req: Request,
    state: &S,
) -> ApiResult<serde_json::Value> {
    use axum::extract::FromRequest;
    Json::<serde_json::Value>::from_request(req, state)
        .await
        .map(|Json(v)| v)
        .map_err(|rej| match rej {
            axum::extract::rejection::JsonRejection::BytesRejection(bytes)
                if bytes.status() == StatusCode::PAYLOAD_TOO_LARGE =>
            {
                ApiError::new(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "payload_too_large",
                    "webhook payload exceeds 256 KiB limit",
                )
            }
            _ => ApiError::bad_request("a JSON payload with path is required"),
        })
}

async fn accept_compat_auto(
    state: &AdminState,
    caller: repo::Client,
    target: &CompatTarget,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let (binding, enabled) = repo::binding(
        &state.app.pool,
        caller.task_id,
        crate::library::revision(&state.app),
    )
    .await
    .map_err(error)?;
    let relative_dir = binding.relative(&target.dir_path).map_err(error)?;
    let now = OffsetDateTime::now_utc().unix_timestamp();

    let item_key = target.item_path.as_deref().map(|raw_item| {
        let normalized_item = binding
            .relative(raw_item)
            .unwrap_or_else(|_| normalize_compat_path(raw_item).to_owned());
        derive_item_window_key(&relative_dir, &normalized_item, now)
    });
    if let Some(key) = &item_key {
        let store = repo::PgStore(state.app.pool.clone());
        if let Some(existing) = store.find(caller.id, key).await.map_err(error)? {
            existing.replay(&target.dir_path).map_err(error)?;
            return Ok((StatusCode::ACCEPTED, Json(view(&existing))));
        }
    }

    vane_db::repos::recovery::require(&state.app.pool).await?;
    if !enabled {
        return Err(error(Error::Changed));
    }

    if let Some(waiting) =
        repo::find_waiting_webhook(&state.app.pool, caller.id, caller.task_id, &relative_dir)
            .await
            .map_err(error)?
        && waiting.target().binding == binding
    {
        return Ok((StatusCode::ACCEPTED, Json(view(&waiting))));
    }

    let key = match item_key {
        Some(key) => key,
        None => {
            let base = derive_dir_window_key(&relative_dir, now);
            let seq = repo::max_auto_window_seq(&state.app.pool, caller.id, &base)
                .await
                .map_err(error)?;
            next_window_key(&base, seq)
        }
    };
    accept_webhook(state, caller, &key, &target.dir_path).await
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CompatTarget {
    dir_path: String,
    item_path: Option<String>,
}

fn normalize_compat_path(raw: &str) -> &str {
    raw.trim().trim_end_matches('/')
}

fn parent_directory(raw: &str) -> Option<String> {
    let trimmed = normalize_compat_path(raw);
    if trimmed.is_empty() || trimmed.contains('\\') {
        return None;
    }
    let (parent, leaf) = trimmed.rsplit_once('/')?;
    if leaf.is_empty() || leaf == "." || leaf == ".." {
        return None;
    }
    if parent.is_empty() {
        return None; // parent is root `/`, which webhook requests refuse
    }
    Some(parent.to_owned())
}

fn json_str<'a>(value: &'a serde_json::Value, keys: &[&str]) -> Option<&'a str> {
    let mut cur = value;
    for key in keys {
        cur = cur.get(*key)?;
    }
    cur.as_str().map(str::trim).filter(|s| !s.is_empty())
}

fn extract_compat_target(payload: &serde_json::Value) -> Option<CompatTarget> {
    let force_parent = payload
        .get("parent_of_file")
        .or_else(|| payload.get("is_file"))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let file_candidates: &[&[&str]] = &[
        &["file_path"],
        &["data", "file_path"],
        &["data", "transferinfo", "target_item", "path"],
    ];
    let explicit_file = file_candidates
        .iter()
        .find_map(|keys| json_str(payload, keys));

    // Explicit directory fields (taken verbatim unless `parent_of_file`/`is_file` is set).
    let dir_candidates: &[&[&str]] = &[
        &["path"],
        &["dir"],
        &["directory"],
        &["target_dir"],
        &["target_path"],
        &["data", "path"],
        &["data", "dir"],
        &["data", "directory"],
        &["data", "target_dir"],
        &["data", "target_path"],
        &["data", "transferinfo", "target_diritem", "path"],
    ];
    for keys in dir_candidates {
        if let Some(raw) = json_str(payload, keys) {
            if force_parent {
                return Some(CompatTarget {
                    dir_path: parent_directory(raw)?,
                    item_path: Some(raw.to_owned()),
                });
            }
            let norm_dir = normalize_compat_path(raw);
            let item_path = explicit_file
                .filter(|item| normalize_compat_path(item) != norm_dir)
                .map(str::to_owned);
            return Some(CompatTarget {
                dir_path: raw.to_owned(),
                item_path,
            });
        }
    }

    // File-path fields (always resolve to parent directory and keep item identity).
    if let Some(raw) = explicit_file {
        return Some(CompatTarget {
            dir_path: parent_directory(raw)?,
            item_path: Some(raw.to_owned()),
        });
    }
    None
}

fn extract_compat_key(payload: &serde_json::Value) -> Option<String> {
    let candidates: &[&[&str]] = &[&["idempotency_key"], &["event_id"], &["data", "event_id"]];
    for keys in candidates {
        if let Some(raw) = json_str(payload, keys)
            && vane_library::validate_key(raw).is_ok()
        {
            return Some(raw.to_owned());
        }
    }
    None
}

fn derive_dir_window_key(relative_dir: &str, unix_secs: i64) -> String {
    let bucket = unix_secs.div_euclid(300);
    let normalized = normalize_compat_path(relative_dir);
    let hash = blake3::hash(normalized.as_bytes()).to_hex();
    format!("auto:d:{bucket}:{}", &hash[..16])
}

fn derive_item_window_key(relative_dir: &str, item_path: &str, unix_secs: i64) -> String {
    let bucket = unix_secs.div_euclid(300);
    let mut hasher = blake3::Hasher::new();
    hasher.update(normalize_compat_path(relative_dir).as_bytes());
    hasher.update(&[0]);
    hasher.update(normalize_compat_path(item_path).as_bytes());
    let hash = hasher.finalize().to_hex();
    format!("auto:f:{bucket}:{}", &hash[..16])
}

fn next_window_key(base: &str, existing_max_seq: u64) -> String {
    if existing_max_seq == 0 {
        base.to_owned()
    } else {
        format!("{base}:{}", existing_max_seq.saturating_add(1))
    }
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
        state.app.wake_library();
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
    state.app.wake_library();
    Ok((StatusCode::ACCEPTED, Json(view(&next))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use serde_json::json;
    use tower::ServiceExt;

    #[test]
    fn compat_target_supports_flat_moviepilot_and_retains_item_path() {
        assert_eq!(
            extract_compat_target(&json!({"path": "Shows/Series/Season 1", "extra": 1})),
            Some(CompatTarget {
                dir_path: "Shows/Series/Season 1".into(),
                item_path: None,
            })
        );
        assert_eq!(
            extract_compat_target(&json!({
                "type": "transfer.complete",
                "data": {
                    "transferinfo": {
                        "target_diritem": {"path": "/Media/Shows/Series/Season 1"},
                        "target_item": {"path": "/Media/Shows/Series/Season 1/S01E01.mkv"}
                    }
                }
            })),
            Some(CompatTarget {
                dir_path: "/Media/Shows/Series/Season 1".into(),
                item_path: Some("/Media/Shows/Series/Season 1/S01E01.mkv".into()),
            })
        );
        // When MoviePilot reports a directory transfer where target_item == target_diritem,
        // do not treat the directory path as a distinct file item.
        assert_eq!(
            extract_compat_target(&json!({
                "data": {
                    "transferinfo": {
                        "target_diritem": {"path": "/Media/Shows/Series/Season 1/"},
                        "target_item": {"path": "/Media/Shows/Series/Season 1"}
                    }
                }
            })),
            Some(CompatTarget {
                dir_path: "/Media/Shows/Series/Season 1/".into(),
                item_path: None,
            })
        );
        assert_eq!(
            extract_compat_target(&json!({
                "file_path": "/Media/Movies/Film (2024)/Film.mkv"
            })),
            Some(CompatTarget {
                dir_path: "/Media/Movies/Film (2024)".into(),
                item_path: Some("/Media/Movies/Film (2024)/Film.mkv".into()),
            })
        );
        assert_eq!(
            extract_compat_target(&json!({
                "path": "/Media/Movies/Film (2024)/Film.mkv",
                "parent_of_file": true
            })),
            Some(CompatTarget {
                dir_path: "/Media/Movies/Film (2024)".into(),
                item_path: Some("/Media/Movies/Film (2024)/Film.mkv".into()),
            })
        );
        // File directly under `/` would resolve to root `/` and must be rejected.
        assert_eq!(
            extract_compat_target(&json!({"file_path": "/Film.mkv"})),
            None
        );
        assert_eq!(extract_compat_target(&json!({"unrelated": true})), None);
    }

    #[test]
    fn compat_key_distinguishes_consecutive_episodes_and_generations_within_same_window() {
        assert_eq!(
            extract_compat_key(&json!({"event_id": "mp-event-42"})).as_deref(),
            Some("mp-event-42")
        );
        let d1 = derive_dir_window_key("Shows/Series/Season 1/", 1_700_000_100);
        let d2 = derive_dir_window_key("Shows/Series/Season 1", 1_700_000_299);
        let d3 = derive_dir_window_key("Shows/Series/Season 1", 1_700_000_400);
        assert_eq!(d1, d2);
        assert_ne!(d1, d3);
        assert!(vane_library::validate_key(&d1).is_ok());

        let gen1 = next_window_key(&d1, 0);
        let gen2 = next_window_key(&d1, 1);
        let gen10 = next_window_key(&d1, 9);
        assert_eq!(gen1, d1);
        assert_eq!(gen2, format!("{d1}:2"));
        assert_eq!(gen10, format!("{d1}:10"));
        assert!(vane_library::validate_key(&gen2).is_ok());
        assert!(vane_library::validate_key(&gen10).is_ok());

        // Consecutive episodes in the same season folder within one 5-minute window
        // produce distinct item-scoped keys, while retries of the same episode match.
        let ep1_first = derive_item_window_key(
            "Shows/Series/Season 1",
            "Shows/Series/Season 1/S01E01.mkv",
            1_700_000_105,
        );
        let ep1_retry = derive_item_window_key(
            "Shows/Series/Season 1/",
            "Shows/Series/Season 1/S01E01.mkv",
            1_700_000_120,
        );
        let ep2 = derive_item_window_key(
            "Shows/Series/Season 1",
            "Shows/Series/Season 1/S01E02.mkv",
            1_700_000_125,
        );
        assert_eq!(ep1_first, ep1_retry);
        assert_ne!(ep1_first, ep2);
        assert_ne!(ep1_first, d1);
        assert!(vane_library::validate_key(&ep1_first).is_ok());
        assert!(vane_library::validate_key(&ep2).is_ok());
    }

    #[tokio::test]
    async fn compat_webhook_body_limit_rejects_payloads_over_256_kib() {
        async fn echo(req: Request) -> ApiResult<StatusCode> {
            let _ = extract_compat_json(req, &()).await?;
            Ok(StatusCode::ACCEPTED)
        }
        let app = Router::new().route(
            "/api/v1/library/webhook",
            post(echo).layer(axum::extract::DefaultBodyLimit::max(256 * 1024)),
        );

        let oversized = format!(
            "{{\"path\":\"/Movies/A\",\"pad\":\"{}\"}}",
            "x".repeat(256 * 1024)
        );
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/library/webhook")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(oversized))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

        let within = format!(
            "{{\"path\":\"/Movies/A\",\"pad\":\"{}\"}}",
            "x".repeat(1024)
        );
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/library/webhook")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(within))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
    }
}
