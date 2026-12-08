use super::*;

// ------------------------------------------------------ path-trigger webhook

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TriggerPathRequest {
    /// Task to ingest into. Optional when `path` is absolute: the task is
    /// then the one whose `remote_root_path` contains it (exactly one).
    #[serde(default)]
    pub(super) task_id: Option<Uuid>,
    /// Remote directory: relative to the task's remote root, or absolute
    /// (`/media/movies/…`) and then under the task's `remote_root_path`.
    pub(super) path: String,
    #[serde(default)]
    pub(super) force: bool,
}

/// Authenticate the webhook with its own secret (never the admin token).
/// The configured value is compared byte-for-byte in constant time; a blank
/// or missing header is refused. Without a configured secret the endpoint is
/// closed — a `404`, whatever the caller presents.
pub(super) fn require_webhook_secret(
    state: &AdminState,
    headers: &header::HeaderMap,
) -> ApiResult<()> {
    let Some(secret) = state.app.cfg().webhook_secret.clone() else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "webhook_disabled",
            "sync trigger webhook is disabled: VANE_WEBHOOK_SECRET is not configured",
        ));
    };
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-vane-webhook-secret")
                .and_then(|v| v.to_str().ok())
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match presented {
        Some(p) if ct_eq(p.as_bytes(), secret.expose().as_bytes()) => Ok(()),
        _ => Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "missing or invalid webhook secret",
        )),
    }
}

/// Normalise a caller-supplied remote directory to a task-relative path.
pub(super) fn resolve_target(task: &SyncTask, raw: &str) -> ApiResult<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 1024 || raw.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "path must be 1..=1024 bytes without control characters",
        ));
    }
    // Absolute paths may carry any number of trailing slashes (`/media/x/`);
    // a relative one names a directory exactly.
    let rel = if raw.starts_with('/') {
        let absolute = raw.trim_end_matches('/');
        let root = task.remote_root_path().as_str().trim_end_matches('/');
        if absolute == root {
            return Err(ApiError::bad_request(
                "path names the task root; trigger a FULL run instead",
            ));
        }
        absolute
            .strip_prefix(root)
            .and_then(|rest| rest.strip_prefix('/'))
            .ok_or_else(|| {
                ApiError::bad_request(format!(
                    "path {raw:?} is not under the task's remote root {:?}",
                    task.remote_root_path().as_str()
                ))
            })?
    } else {
        raw
    };
    validate_relative_path(rel).map_err(|e| ApiError::bad_request(format!("path {raw:?}: {e}")))?;
    if rel.split('/').count() > 64 {
        return Err(ApiError::bad_request("path exceeds 64 components"));
    }
    Ok(rel.to_owned())
}

/// `POST /api/v1/sync/trigger-path` (architecture.md §7.3): targeted
/// ingestion of one remote subtree. Authenticated with the independent
/// `VANE_WEBHOOK_SECRET`, entry-rate-limited, non-waiting: a `PATH_TRIGGER`
/// run is spawned and `202` returned. A `PAUSED_COOLDOWN` run of the task
/// is resumed first (priority rule) and the target left to the next call.
pub(super) async fn trigger_path(
    State(state): State<Arc<AdminState>>,
    headers: header::HeaderMap,
    body: Option<Json<TriggerPathRequest>>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    // Entry limit first: a flooded endpoint must not even reach the secret
    // comparison, let alone spawn runs. `429` carries the wait.
    if let Err(wait) = state.webhook_limiter.admit() {
        vane_core::metrics::webhook("rate_limited");
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            format!(
                "too many trigger-path requests; retry in {} s",
                wait.as_secs().max(1)
            ),
        ));
    }
    require_webhook_secret(&state, &headers).inspect_err(|err| {
        if err.status == StatusCode::UNAUTHORIZED {
            vane_core::metrics::webhook("unauthorized");
        }
    })?;
    vane_db::repos::recovery::require(&state.app.pool).await?;
    let Json(body) =
        body.ok_or_else(|| ApiError::bad_request("a JSON body with `path` is required"))?;
    let task = match body.task_id {
        Some(id) => {
            let t = TaskId::from_uuid(id);
            sync_tasks::get(&state.app.pool, t)
                .await?
                .ok_or_else(|| ApiError::not_found("sync task"))?
        }
        None => {
            if !body.path.trim_start().starts_with('/') {
                return Err(ApiError::bad_request(
                    "task_id is required unless `path` is absolute",
                ));
            }
            locate_task_by_path(&state, body.path.trim()).await?
        }
    };
    let target = resolve_target(&task, &body.path)?;
    if task.retired_at().is_some() {
        return Err(SyncError::TaskRetired(task.id()).into());
    }
    if !task.enabled() && !body.force {
        return Err(ApiError::from(SyncError::TaskDisabled(task.id())));
    }
    let task_id = task.id();
    let opts = RunOptions {
        mode: SyncRunMode::PathTrigger,
        force: body.force,
        ..RunOptions::default()
    };
    let run = state
        .app
        .engine
        .try_reserve(task_id, opts, Some(&target))
        .await?;
    let resumed = run.is_resume();
    let run_id = run
        .run_id()
        .ok_or_else(|| ApiError::internal("missing admitted run"))?;
    let mut response = serde_json::json!({ "task_id": task_id.as_uuid(), "path": target, "run_id":run_id.as_uuid(), "mode":run.mode().as_str() });
    response["status"] = if resumed {
        "resumed_paused_run"
    } else {
        "started"
    }
    .into();
    if !resumed {
        response["mode"] = SyncRunMode::PathTrigger.as_str().into();
    }
    if let Err(run) = state.app.runs.spawn_with(run, move |run| async move {
        match run.run().await {
            Ok(outcome) => tracing::info!(task = %task_id, path = %target, status = ?outcome.report().status, "path-trigger run finished"),
            Err(e) => tracing::warn!(task = %task_id, path = %target, error = %e, "path-trigger run failed"),
        }
    }) {
        run.abandon().await?;
        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "shutting_down", "server is shutting down"));
    }
    Ok((StatusCode::ACCEPTED, Json(response)))
}

/// Whether a task's remote root contains the absolute remote path `abs`
/// (component-wise: `/media` covers `/media/x` but not `/media2`).
pub(super) fn root_covers(root: &str, abs: &str) -> bool {
    let root = root.trim_end_matches('/');
    let root = if root.is_empty() { "/" } else { root };
    abs == root
        || abs
            .strip_prefix(root)
            .is_some_and(|r| root == "/" || r.starts_with('/'))
}

/// Among candidate roots given by their byte length, the unique longest one
/// wins: `Ok(Some(i))`. `Err(n)` when `n` roots tie for the longest (the same
/// directory on several accounts — not tellable apart), `Ok(None)` when there
/// is no candidate.
pub(super) fn longest_root(lengths: &[usize]) -> std::result::Result<Option<usize>, usize> {
    let Some(&max) = lengths.iter().max() else {
        return Ok(None);
    };
    let mut best = None;
    let mut ties = 0usize;
    for (i, &len) in lengths.iter().enumerate() {
        if len != max {
            continue;
        }
        if best.is_none() {
            best = Some(i);
        } else {
            ties += 1;
        }
    }
    match (best, ties) {
        (Some(i), 0) => Ok(Some(i)),
        (Some(_), n) => Err(n + 1),
        (None, _) => Ok(None),
    }
}

/// The task an absolute remote path belongs to: every task whose remote
/// root contains it is a candidate, and the one with the **longest** root
/// wins ([`longest_root`]) — a task rooted at `/media/movies` owns
/// `/media/movies/x` more precisely than one rooted at `/media` or `/`.
/// Several tasks sharing that longest root cannot be told apart: the caller
/// must name `task_id` (`400`). No candidate is a `404`.
pub(super) async fn locate_task_by_path(state: &AdminState, abs: &str) -> ApiResult<SyncTask> {
    let abs = abs.trim_end_matches('/');
    let abs = if abs.is_empty() { "/" } else { abs };
    let tasks = sync_tasks::list(&state.app.pool).await?;
    let mut candidates: Vec<SyncTask> = tasks
        .into_iter()
        .filter(|t| root_covers(t.remote_root_path().as_str(), abs))
        .collect();
    let lengths: Vec<usize> = candidates
        .iter()
        .map(|t| t.remote_root_path().as_str().trim_end_matches('/').len())
        .collect();
    match longest_root(&lengths) {
        Ok(Some(i)) => Ok(candidates.remove(i)),
        Ok(None) => Err(ApiError::not_found(format!("no sync task covers {abs:?}"))),
        Err(n) => Err(ApiError::bad_request(format!(
            "{n} sync tasks are rooted at the same directory covering {abs:?}; name one with task_id"
        ))),
    }
}
