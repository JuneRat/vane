use super::*;

// ------------------------------------------------------------- sync tasks

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub(super) struct ThresholdsJson {
    pub(super) max_count: u32,
    pub(super) min_count: u32,
    pub(super) percent: u32,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub(super) struct BudgetJson {
    #[serde(default = "default_video_thresholds")]
    pub(super) video: ThresholdsJson,
    #[serde(default = "default_meta_thresholds")]
    pub(super) meta: ThresholdsJson,
}

pub(super) fn default_video_thresholds() -> ThresholdsJson {
    let t = BudgetThresholds::VIDEO_DEFAULT;
    ThresholdsJson {
        max_count: t.max_count(),
        min_count: t.min_count(),
        percent: t.percent(),
    }
}

pub(super) fn default_meta_thresholds() -> ThresholdsJson {
    let t = BudgetThresholds::META_DEFAULT;
    ThresholdsJson {
        max_count: t.max_count(),
        min_count: t.min_count(),
        percent: t.percent(),
    }
}

pub(super) fn budget_from(j: BudgetJson) -> Result<DeleteBudget, CoreError> {
    Ok(DeleteBudget {
        video: BudgetThresholds::new(j.video.max_count, j.video.min_count, j.video.percent)?,
        meta: BudgetThresholds::new(j.meta.max_count, j.meta.min_count, j.meta.percent)?,
    })
}

pub(super) fn budget_to(b: DeleteBudget) -> BudgetJson {
    let f = |t: BudgetThresholds| ThresholdsJson {
        max_count: t.max_count(),
        min_count: t.min_count(),
        percent: t.percent(),
    };
    BudgetJson {
        video: f(b.video),
        meta: f(b.meta),
    }
}

#[derive(Serialize)]
pub(super) struct SyncTaskOut {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) account_id: Uuid,
    pub(super) remote_root_id: String,
    pub(super) remote_root_path: String,
    pub(super) local_root: String,
    pub(super) delete_budget: BudgetJson,
    pub(super) soft_delete_scans: u32,
    pub(super) max_component_bytes: usize,
    pub(super) fsync_files: bool,
    pub(super) sync_options: vane_core::sync_options::SyncOptionsParams,
    pub(super) cron_expr: Option<String>,
    /// Incremental-run schedule (P2-1.3); normalised like `cron_expr`.
    pub(super) incremental_cron_expr: Option<String>,
    pub(super) enabled: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub(super) retired_at: Option<OffsetDateTime>,
    pub(super) last_run_seq: u64,
    /// Newest `user_utime` ingested by a finished incremental run; read-only.
    #[serde(with = "time::serde::rfc3339::option")]
    pub(super) incremental_watermark: Option<OffsetDateTime>,
    pub(super) has_records: bool,
    pub(super) summary: serde_json::Value,
}

pub(super) async fn task_out(pool: &sqlx::PgPool, task: &SyncTask) -> ApiResult<SyncTaskOut> {
    let row = sync_tasks::get_row(pool, task.id())
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let mut summaries =
        vane_db::repos::console::task_summaries(pool, Some(task.id().as_uuid())).await?;
    task_snapshot(
        row,
        summaries.remove(&task.id().as_uuid()).unwrap_or_default(),
    )
}
pub(super) fn task_snapshot(
    row: vane_db::rows::SyncTaskRow,
    mut summary: serde_json::Value,
) -> ApiResult<SyncTaskOut> {
    let watermark = row.incremental_watermark;
    let (task, seq) = sync_tasks::to_domain(row)?;
    let has_records =
        task.retired_at().is_some() || summary["has_records"].as_bool().unwrap_or(false);
    if let Some(object) = summary.as_object_mut() {
        object.remove("has_records");
    }
    Ok(SyncTaskOut {
        id: task.id().as_uuid(),
        name: task.name().to_owned(),
        account_id: task.account_id().as_uuid(),
        remote_root_id: task.remote_root_id().as_str().to_owned(),
        remote_root_path: task.remote_root_path().as_str().to_owned(),
        local_root: task.local_root().as_str().to_owned(),
        delete_budget: budget_to(task.delete_budget()),
        soft_delete_scans: task.soft_delete_scans(),
        max_component_bytes: task.max_component_bytes(),
        fsync_files: task.fsync_files(),
        sync_options: task.sync_options().params().clone(),
        cron_expr: task.cron_expr().map(str::to_owned),
        incremental_cron_expr: task.incremental_cron_expr().map(str::to_owned),
        enabled: task.enabled(),
        retired_at: task.retired_at(),
        last_run_seq: seq,
        incremental_watermark: watermark,
        has_records,
        summary,
    })
}

/// Shared optional fields of create/patch.
#[derive(Deserialize, Clone, Default)]
pub(super) struct SyncTaskFields {
    pub(super) delete_budget: Option<BudgetJson>,
    pub(super) soft_delete_scans: Option<u32>,
    pub(super) max_component_bytes: Option<u32>,
    pub(super) fsync_files: Option<bool>,
    pub(super) sync_options: Option<vane_core::sync_options::SyncOptionsParams>,
    /// Absent = keep, `null` = clear, a string = validate and store
    /// normalised (5-field expressions get the seconds field prefixed).
    #[serde(default, deserialize_with = "double_option")]
    pub(super) cron_expr: Option<Option<String>>,
    /// Same semantics as `cron_expr`, same normalisation (P2-1.3 schedule).
    #[serde(default, deserialize_with = "double_option")]
    pub(super) incremental_cron_expr: Option<Option<String>>,
    pub(super) enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncTaskCreate {
    pub(super) name: String,
    pub(super) account_id: Uuid,
    pub(super) remote_root_id: String,
    pub(super) remote_root_path: String,
    pub(super) local_root: String,
    #[serde(flatten)]
    pub(super) fields: SyncTaskFields,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncTaskPatch {
    pub(super) name: Option<String>,
    pub(super) account_id: Option<Uuid>,
    pub(super) remote_root_id: Option<String>,
    pub(super) remote_root_path: Option<String>,
    pub(super) local_root: Option<String>,
    #[serde(flatten)]
    pub(super) fields: SyncTaskFields,
}

fn ensure_remote_paths_disjoint(remote_root_path: &str, existing: &[String]) -> ApiResult<()> {
    if let Some(other) = existing
        .iter()
        .find(|path| remote_overlaps(path, remote_root_path))
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "root_overlap",
            format!("remote root {remote_root_path:?} overlaps existing task root {other:?}"),
        ));
    }
    Ok(())
}

async fn lock_root_registry(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> ApiResult<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key(LockDomain::SyncRoots, Uuid::nil()))
        .execute(&mut **tx)
        .await
        .map_err(DbError::from)?;
    Ok(())
}

pub(super) fn apply_fields(task: SyncTask, fields: &SyncTaskFields) -> ApiResult<SyncTask> {
    SyncTask::rehydrate(SyncTaskParams {
        id: task.id(),
        name: task.name().to_owned(),
        account_id: task.account_id(),
        remote_root_id: task.remote_root_id().clone(),
        remote_root_path: task.remote_root_path().clone(),
        local_root: task.local_root().clone(),
        delete_budget: match fields.delete_budget {
            Some(b) => budget_from(b).map_err(|e| ApiError::bad_request(e.to_string()))?,
            None => task.delete_budget(),
        },
        soft_delete_scans: fields.soft_delete_scans.unwrap_or(task.soft_delete_scans()),
        path_policy: match fields.max_component_bytes {
            Some(n) => vane_core::path::PathPolicy::new(n as usize)
                .map_err(|e| ApiError::bad_request(e.to_string()))?,
            None => task.path_policy(),
        },
        fsync_files: fields.fsync_files.unwrap_or(task.fsync_files()),
        sync_options: match &fields.sync_options {
            Some(params) => vane_core::sync_options::SyncOptions::new(params.clone())
                .map_err(|e| ApiError::bad_request(e.to_string()))?,
            None => task.sync_options().clone(),
        },
        cron_expr: match &fields.cron_expr {
            Some(Some(raw)) if !raw.trim().is_empty() => {
                return Err(ApiError::bad_request(
                    "全量扫描只能手动选择目录执行，不能配置 cron_expr",
                ));
            }
            _ => None,
        },
        // Identical contract for the incremental schedule (P2-1.3); errors
        // name this key, not `cron_expr`.
        incremental_cron_expr: match &fields.incremental_cron_expr {
            Some(c) => c
                .as_deref()
                .map(|raw| {
                    crate::scheduler::normalize_cron("incremental_cron_expr", raw)
                        .map_err(ApiError::bad_request)
                })
                .transpose()?
                .filter(|c| !c.is_empty()),
            None => task.incremental_cron_expr().map(str::to_owned),
        },
        enabled: fields.enabled.unwrap_or(task.enabled()),
    })
    .map_err(|e| ApiError::bad_request(e.to_string()))
}

pub(super) async fn tasks_list(
    State(state): State<Arc<AdminState>>,
    Query(page): Query<ResourcePage>,
) -> ApiResult<Json<serde_json::Value>> {
    if page.retired {
        let mut rows = sync_tasks::retired_page(&state.app.pool, page.after).await?;
        let next = if rows.len() > 100 {
            rows.pop();
            rows.last().map(|r| r.id)
        } else {
            None
        };
        let items = rows
            .into_iter()
            .map(|r| task_snapshot(r, serde_json::json!({})))
            .collect::<ApiResult<Vec<_>>>()?;
        return Ok(Json(serde_json::json!({"items":items,"next":next})));
    }
    let rows = vane_db::repos::console::tasks(&state.app.pool).await?;
    let mut summaries = vane_db::repos::console::task_summaries(&state.app.pool, None).await?;
    Ok(Json(
        serde_json::to_value(
            rows.into_iter()
                .map(|r| {
                    let summary = summaries.remove(&r.id).unwrap_or_default();
                    task_snapshot(r, summary)
                })
                .collect::<ApiResult<Vec<_>>>()?,
        )
        .map_err(|_| ApiError::internal("task encoding failed"))?,
    ))
}

pub(super) async fn task_get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<SyncTaskOut>> {
    let task = sync_tasks::get(&state.app.pool, TaskId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    Ok(Json(task_out(&state.app.pool, &task).await?))
}

pub(super) async fn tasks_create(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<SyncTaskCreate>,
) -> ApiResult<(StatusCode, Json<SyncTaskOut>)> {
    let account = account_repo::get(&state.app.pool, AccountId::from_uuid(body.account_id))
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    if account.driver_kind != DriverKind::Open115.as_str() {
        return Err(ApiError::bad_request(
            "only the 115 driver is available in Phase 1",
        ));
    }
    let remote_root_id =
        FileId::new(&body.remote_root_id).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let remote_root_path = RemotePath::new(&body.remote_root_path)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let normalized_root = parse_root(&body.local_root)?;
    let organizer_check =
        super::organizer::check_task(&state.app, account.id, remote_root_id.as_str()).await?;
    let mut tx = state.app.pool.begin().await.map_err(DbError::from)?;
    lock_root_registry(&mut tx).await?;
    super::organizer::verify_task(&organizer_check, &mut tx).await?;
    let existing_local: Vec<String> =
        sqlx::query_scalar("SELECT local_root FROM sync_tasks ORDER BY local_root")
            .fetch_all(&mut *tx)
            .await
            .map_err(DbError::from)?;
    let roots: Vec<LocalRoot> = existing_local
        .iter()
        .map(|r| normalize_root(r).map_err(ApiError::from))
        .collect::<ApiResult<_>>()?;
    SyncTask::ensure_root_disjoint(&normalized_root, &roots)
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, "root_overlap", e.to_string()))?;
    let existing_remote: Vec<String> = sqlx::query_scalar(
        "SELECT remote_root_path FROM sync_tasks WHERE account_id = $1 ORDER BY remote_root_path",
    )
    .bind(account.id)
    .fetch_all(&mut *tx)
    .await
    .map_err(DbError::from)?;
    ensure_remote_paths_disjoint(remote_root_path.as_str(), &existing_remote)?;
    let max_bytes = body.fields.max_component_bytes.unwrap_or(240);
    // Root governance answers first: an unusable root is a 400, a root that
    // equals or nests another task's root is a 409 (database.md §2.5); every
    // other field problem is a 400 too.
    let task = SyncTask::create(
        &body.name,
        AccountId::from_uuid(account.id),
        remote_root_id,
        remote_root_path.as_str(),
        &body.local_root,
        &roots,
        max_bytes,
    )
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let task = apply_fields(task, &body.fields)?;
    sync_tasks::insert_in_tx(&mut tx, &task).await?;
    tx.commit().await.map_err(DbError::from)?;
    reload_after_save(&state.app).await?;
    Ok((
        StatusCode::CREATED,
        Json(task_out(&state.app.pool, &task).await?),
    ))
}

pub(super) async fn task_patch(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<SyncTaskPatch>,
) -> ApiResult<Json<SyncTaskOut>> {
    let task_id = TaskId::from_uuid(id);
    // Shared with sync runs and delete approvals (database.md §2.4).
    with_try_lock(
        &state.app.locks,
        LockDomain::SyncTask,
        id,
        task_patch_locked(&state.app, task_id, body),
    )
    .await
    .map(Json)
}

pub(super) async fn task_patch_locked(
    app: &Arc<App>,
    task_id: TaskId,
    body: SyncTaskPatch,
) -> ApiResult<SyncTaskOut> {
    let current = sync_tasks::get(&app.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    if current.retired_at().is_some() {
        return Err(SyncError::TaskRetired(task_id).into());
    }
    let has_records = sync_tasks::has_records(&app.pool, task_id).await?;
    let ownership_changed = body
        .account_id
        .is_some_and(|a| a != current.account_id().as_uuid())
        || body
            .remote_root_id
            .as_deref()
            .is_some_and(|r| r != current.remote_root_id().as_str())
        || body
            .remote_root_path
            .as_deref()
            .is_some_and(|r| r != current.remote_root_path().as_str())
        || body
            .local_root
            .as_deref()
            .is_some_and(|l| l != current.local_root().as_str());
    if ownership_changed && has_records {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "ownership_locked",
            "task already has media_files/sync_runs/pending_deletes: account_id, remote_root_id, remote_root_path and local_root are immutable",
        ));
    }
    let account = match body.account_id {
        Some(a) => {
            let row = account_repo::get(&app.pool, AccountId::from_uuid(a))
                .await?
                .ok_or_else(|| ApiError::not_found("account"))?;
            AccountId::from_uuid(row.id)
        }
        None => current.account_id(),
    };
    let remote_root_id = match &body.remote_root_id {
        Some(r) => FileId::new(r).map_err(|e| ApiError::bad_request(e.to_string()))?,
        None => current.remote_root_id().clone(),
    };
    let remote_root_path = body
        .remote_root_path
        .unwrap_or_else(|| current.remote_root_path().as_str().to_owned());
    let remote_root_path =
        RemotePath::new(&remote_root_path).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let local_root = body
        .local_root
        .unwrap_or_else(|| current.local_root().as_str().to_owned());
    let organizer_check = if ownership_changed {
        Some(super::organizer::check_task(app, account.as_uuid(), remote_root_id.as_str()).await?)
    } else {
        None
    };
    let root_tx = if ownership_changed {
        let mut tx = app.pool.begin().await.map_err(DbError::from)?;
        lock_root_registry(&mut tx).await?;
        if let Some(check) = &organizer_check {
            super::organizer::verify_task(check, &mut tx).await?;
        }
        let other_local: Vec<String> = sqlx::query_scalar(
            "SELECT local_root FROM sync_tasks WHERE id <> $1 ORDER BY local_root",
        )
        .bind(task_id.as_uuid())
        .fetch_all(&mut *tx)
        .await
        .map_err(DbError::from)?;
        let other_local: Vec<LocalRoot> = other_local
            .iter()
            .map(|r| normalize_root(r).map_err(ApiError::from))
            .collect::<ApiResult<_>>()?;
        let new_root: LocalRoot = parse_root(&local_root)?;
        SyncTask::ensure_root_disjoint(&new_root, &other_local)
            .map_err(|e| ApiError::new(StatusCode::CONFLICT, "root_overlap", e.to_string()))?;
        let other_remote: Vec<String> = sqlx::query_scalar(
            "SELECT remote_root_path FROM sync_tasks WHERE account_id = $1 AND id <> $2 ORDER BY remote_root_path",
        )
        .bind(account.as_uuid())
        .bind(task_id.as_uuid())
        .fetch_all(&mut *tx)
        .await
        .map_err(DbError::from)?;
        ensure_remote_paths_disjoint(remote_root_path.as_str(), &other_remote)?;
        Some(tx)
    } else {
        None
    };
    let updated = SyncTask::rehydrate(SyncTaskParams {
        id: task_id,
        name: body.name.unwrap_or_else(|| current.name().to_owned()),
        account_id: account,
        remote_root_id,
        remote_root_path,
        local_root: parse_root(&local_root)?,
        delete_budget: current.delete_budget(),
        soft_delete_scans: current.soft_delete_scans(),
        path_policy: current.path_policy(),
        fsync_files: current.fsync_files(),
        sync_options: current.sync_options().clone(),
        cron_expr: current.cron_expr().map(str::to_owned),
        incremental_cron_expr: current.incremental_cron_expr().map(str::to_owned),
        enabled: current.enabled(),
    })
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let updated = apply_fields(updated, &body.fields)?;
    if let Some(mut tx) = root_tx {
        sync_tasks::update_all_in_tx(&mut tx, &updated).await?;
        tx.commit().await.map_err(DbError::from)?;
    } else {
        sync_tasks::update(&app.pool, &updated).await?;
    }
    reload_after_save(app).await?;
    task_out(&app.pool, &updated).await
}

pub(super) async fn task_delete(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    with_try_lock(&state.app.locks, LockDomain::SyncTask, id, async {
        let deleted = sync_tasks::retire(&state.app.pool, TaskId::from_uuid(id)).await?;
        if !deleted {
            return Err(ApiError::not_found("sync task"));
        }
        Ok(())
    })
    .await?;
    reload_after_save(&state.app).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, Deserialize)]
pub(super) struct BindingOut {
    pub(super) task_id: Uuid,
    pub(super) media_server_id: Uuid,
    pub(super) library_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BindingIn {
    pub(super) media_server_id: Uuid,
    #[serde(default)]
    pub(super) library_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ConflictPage {
    pub(super) after: Option<Uuid>,
    pub(super) limit: Option<i64>,
}

pub(super) async fn task_conflicts(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Query(page): Query<ConflictPage>,
) -> ApiResult<Json<serde_json::Value>> {
    let task = TaskId::from_uuid(id);
    sync_tasks::get(&state.app.pool, task)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let limit = page.limit.unwrap_or(50).clamp(1, 200);
    let mut rows =
        vane_db::repos::media_files::conflict_page(&state.app.pool, task, page.after, limit + 1)
            .await?;
    let next = if rows.len() > limit as usize {
        rows.pop();
        rows.last().map(|r| r.id().as_uuid())
    } else {
        None
    };
    let items: Vec<_> = rows.iter().map(|r| serde_json::json!({"id":r.id().as_uuid(),"status":r.status().as_str(),"file_id":r.file_id().as_str(),"remote_rel_path":r.remote_rel_path(),"local_rel_path":r.local_rel_path(),"pending_target_path":r.pending_target_path()})).collect();
    Ok(Json(serde_json::json!({"items":items,"next":next})))
}

pub(super) async fn task_bindings(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<BindingOut>>> {
    let task = TaskId::from_uuid(id);
    if sync_tasks::get(&state.app.pool, task).await?.is_none() {
        return Err(ApiError::not_found("sync task"));
    }
    Ok(Json(
        media_servers::bindings_for_task(&state.app.pool, task)
            .await?
            .into_iter()
            .map(|b| BindingOut {
                task_id: b.task_id,
                media_server_id: b.media_server_id,
                library_id: b.library_id,
            })
            .collect(),
    ))
}

/// Replace the task's server bindings with the submitted set.
pub(super) async fn task_bindings_put(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<Vec<BindingIn>>,
) -> ApiResult<Json<Vec<BindingOut>>> {
    let task = TaskId::from_uuid(id);
    if sync_tasks::get(&state.app.pool, task).await?.is_none() {
        return Err(ApiError::not_found("sync task"));
    }
    let mut bindings = Vec::with_capacity(body.len());
    for b in body {
        let server = MediaServerId::from_uuid(b.media_server_id);
        if media_servers::get(&state.app.pool, server).await?.is_none() {
            return Err(ApiError::not_found(format!(
                "media server {}",
                b.media_server_id
            )));
        }
        if let Some(lib) = &b.library_id
            && !vane_media::control::valid_library_id(lib)
        {
            return Err(ApiError::bad_request(
                "library_id must contain 1..=128 letters, digits, underscores or hyphens",
            ));
        }
        bindings.push((server, b.library_id));
    }
    let refs: Vec<(MediaServerId, Option<&str>)> =
        bindings.iter().map(|(s, l)| (*s, l.as_deref())).collect();
    media_servers::set_task_bindings(&state.app.pool, task, &refs).await?;
    reload_after_save(&state.app).await?;
    let rows: Vec<TaskMediaServerRow> =
        media_servers::bindings_for_task(&state.app.pool, task).await?;
    Ok(Json(
        rows.into_iter()
            .map(|b| BindingOut {
                task_id: b.task_id,
                media_server_id: b.media_server_id,
                library_id: b.library_id,
            })
            .collect(),
    ))
}

pub(super) async fn bindings_all(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<Vec<BindingOut>>> {
    Ok(Json(
        vane_db::repos::console::bindings(&state.app.pool)
            .await?
            .into_iter()
            .map(|b| BindingOut {
                task_id: b.task_id,
                media_server_id: b.media_server_id,
                library_id: b.library_id,
            })
            .collect(),
    ))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct RunRequest {
    #[serde(default)]
    pub(super) force: bool,
    /// `FULL` (default, requires directory) or `INCREMENTAL`.
    /// Paused FULL requires a matching explicit directory to resume.
    #[serde(default)]
    pub(super) mode: Option<String>,
    /// Explicit relative directory; "/" selects the task root.
    pub(super) directory: Option<String>,
}

/// Parse a run mode a client may request; `PATH_TRIGGER` needs a target and
/// is only reachable through `POST /api/v1/sync/trigger-path`.
pub(super) fn parse_run_mode(raw: Option<&str>) -> ApiResult<SyncRunMode> {
    let Some(m) = raw else {
        return Ok(SyncRunMode::Full);
    };
    match m.parse::<SyncRunMode>() {
        Ok(mode @ (SyncRunMode::Full | SyncRunMode::Incremental)) => Ok(mode),
        Ok(SyncRunMode::PathTrigger) => Err(ApiError::bad_request(
            "mode PATH_TRIGGER needs a target path: use POST /api/v1/sync/trigger-path",
        )),
        Ok(SyncRunMode::Event) => Err(ApiError::bad_request(
            "EVENT is dispatched by the event queue",
        )),
        Ok(SyncRunMode::FileRepair) => Err(ApiError::bad_request(
            "mode FILE_REPAIR needs selected files: use POST /api/v1/sync-tasks/{id}/repair",
        )),
        Err(_) => Err(ApiError::bad_request(format!(
            "mode must be FULL or INCREMENTAL, got {m:?}"
        ))),
    }
}

pub(super) async fn task_run(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    body: Option<Json<RunRequest>>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let task_id = TaskId::from_uuid(id);
    let task = sync_tasks::get(&state.app.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let RunRequest {
        force,
        mode,
        directory,
    } = body.map(|Json(r)| r).unwrap_or_default();
    let mode = parse_run_mode(mode.as_deref())?;
    if task.retired_at().is_some() {
        return Err(SyncError::TaskRetired(task_id).into());
    }
    if !task.enabled() && !force {
        // Refuse here instead of spawning a run that would only fail.
        return Err(ApiError::from(SyncError::TaskDisabled(task_id)));
    }
    let opts = RunOptions {
        force,
        mode,
        ..RunOptions::default()
    };
    let target = if mode == SyncRunMode::Full {
        let raw = directory
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                ApiError::bad_request("全量扫描必须明确指定 directory；/ 表示任务根目录")
            })?;
        if raw == "/" {
            Some("")
        } else {
            validate_relative_path(raw)
                .map_err(|_| ApiError::bad_request("directory 必须是任务内的相对目录，或 /"))?;
            Some(raw)
        }
    } else {
        if directory.is_some() {
            return Err(ApiError::bad_request("directory 只用于手动全量扫描"));
        }
        None
    };
    let run = state.app.engine.try_reserve(task_id, opts, target).await?;
    let run_id = run
        .run_id()
        .ok_or_else(|| ApiError::internal("missing admitted run"))?;
    let status = if run.is_resume() {
        "resumed_paused_run"
    } else {
        "started"
    };
    let mode = run.mode();
    if let Err(run) = state.app.runs.spawn_with(run, move |run| async move {
        match run.run().await {
            Ok(outcome) => tracing::info!(task = %task_id, mode = %mode, status = ?outcome.report().status, "manual sync run finished"),
            Err(e) => tracing::warn!(task = %task_id, mode = %mode, error = %e, "manual sync run failed"),
        }
    }) {
        run.abandon().await?;
        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "shutting_down", "server is shutting down"));
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(
            serde_json::json!({"status":status,"task_id":id,"run_id":run_id.as_uuid(),"mode":mode.as_str()}),
        ),
    ))
}
