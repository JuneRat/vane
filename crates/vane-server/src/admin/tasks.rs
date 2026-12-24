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

pub(super) fn budget_from(
    j: BudgetJson,
) -> Result<DeleteBudget, vane_library::entity::LibraryInvariantError> {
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
    pub(super) source_task_id: Option<Uuid>,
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
    pub(super) sync_options: vane_library::sync_options::SyncOptionsParams,
    /// Full scans are manual. Keep the JSON null for existing clients.
    pub(super) cron_expr: (),
    pub(super) incremental_cron_expr: Option<String>,
    pub(super) enabled: bool,

    pub(super) last_run_seq: u64,
    /// Newest `user_utime` ingested by a finished incremental run; read-only.
    #[serde(with = "time::serde::rfc3339::option")]
    pub(super) incremental_watermark: Option<OffsetDateTime>,
    pub(super) has_records: bool,
    pub(super) summary: serde_json::Value,
}

async fn task_out(pool: &sqlx::PgPool, id: TaskId) -> ApiResult<SyncTaskOut> {
    let row = sync_tasks::get_row(pool, id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let mut summaries = vane_db::repos::console::task_summaries(pool, Some(id.as_uuid())).await?;
    task_snapshot(row, summaries.remove(&id.as_uuid()).unwrap_or_default())
}
pub(super) fn task_snapshot(
    row: vane_db::rows::SyncTaskRow,
    mut summary: serde_json::Value,
) -> ApiResult<SyncTaskOut> {
    let source_task_id = row.source_task_id;
    let watermark = row.incremental_watermark;
    let (task, seq) = sync_tasks::to_domain(row)?;
    let has_records = summary["has_records"].as_bool().unwrap_or(false);
    if let Some(object) = summary.as_object_mut() {
        object.remove("has_records");
    }
    Ok(SyncTaskOut {
        source_task_id,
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
        cron_expr: (),
        incremental_cron_expr: task.incremental_cron_expr().map(str::to_owned),
        enabled: task.enabled(),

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
    pub(super) sync_options: Option<vane_library::sync_options::SyncOptionsParams>,
    /// Accept null or blank from existing clients. Reject full schedules.
    pub(super) cron_expr: Option<String>,
    /// Omitted keeps the current schedule, null clears it.
    #[serde(default, deserialize_with = "double_option")]
    pub(super) incremental_cron_expr: Option<Option<String>>,
    pub(super) enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncTaskCreate {
    #[serde(default = "new_task_prewarm")]
    pub(super) prewarm: crate::prewarm::Settings,
    pub(super) source_task_id: Option<Uuid>,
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

async fn observe_task_roots(
    app: &App,
    task: &SyncTask,
    exclude: Option<TaskId>,
    registered: &[sync_tasks::RegisteredRoot],
) -> ApiResult<sync_tasks::RootIdentity> {
    let unavailable = || ApiError::conflict("本地根不可用或身份已变化，请检查挂载并核验恢复状态");
    let path = task.local_root().as_str();
    let candidate = app
        .engine
        .observe_root_identity(path)
        .await
        .map_err(|_| unavailable())?;
    for owner in registered {
        if Some(owner.id) == exclude.map(|id| id.as_uuid()) {
            // A remote-only edit (including a normalized equivalent local path)
            // must never acknowledge a replacement mount.
            if owner.path == path && owner.identity != Some(candidate) {
                return Err(unavailable());
            }
            continue;
        }
        let expected = owner.identity.ok_or_else(unavailable)?;
        if expected == candidate {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "root_overlap",
                "输出目录与已有任务指向同一物理目录",
            ));
        }
        if app.engine.observe_root_identity(&owner.path).await.ok() != Some(expected) {
            return Err(unavailable());
        }
    }
    if app.engine.observe_root_identity(path).await.ok() != Some(candidate) {
        return Err(unavailable());
    }
    Ok(candidate)
}

async fn check_driver(app: &App, task: &SyncTask) -> ApiResult<()> {
    let account = account_repo::get(&app.pool, task.account_id())
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    require_sync(
        app,
        &account.driver_kind,
        task.incremental_cron_expr().is_some(),
    )
}

pub(super) fn require_sync(app: &App, kind: &str, incremental: bool) -> ApiResult<()> {
    let capabilities = app.provider(kind).capabilities();
    if !capabilities.sync {
        return Err(ApiError::bad_request("驱动未注册或不支持目录同步"));
    }
    if incremental && !capabilities.incremental {
        return Err(ApiError::bad_request("该驱动不支持增量同步"));
    }
    Ok(())
}

// Keep external observations outside the transaction. Defer reporting an
// unavailable directory until after checking explicit ownership conflicts.
async fn lock_task_roots(
    app: &App,
    task: &SyncTask,
    exclude: Option<TaskId>,
    source: Option<Uuid>,
) -> ApiResult<(
    sqlx::Transaction<'static, sqlx::Postgres>,
    sync_tasks::RootIdentity,
)> {
    check_driver(app, task).await?;
    let account = task.account_id().as_uuid();
    let check = super::organizer::check_task(app, account, task.remote_root_id().as_str()).await?;
    let registered =
        sync_tasks::roots_with_identities(&mut *app.pool.acquire().await.map_err(DbError::from)?)
            .await?;
    let candidate = observe_task_roots(app, task, exclude, &registered).await;
    let mut tx = app.pool.begin().await.map_err(DbError::from)?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key(LockDomain::SyncRoots, Uuid::nil()))
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;
    super::organizer::verify_task(&check, &mut tx).await?;
    // Retired tasks retain ownership. Local roots are global, remote roots
    // are scoped to the account.
    if let Some(id) = source {
        let valid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sync_tasks WHERE id=$1 AND source_task_id IS NULL AND account_id=$2 AND remote_root_id=$3 AND remote_root_path=$4 FOR SHARE)")
            .bind(id).bind(account).bind(task.remote_root_id().as_str()).bind(task.remote_root_path().as_str()).fetch_one(&mut *tx).await.map_err(DbError::from)?;
        if !valid {
            return Err(ApiError::conflict(
                "独立输出必须绑定同一账号、目录 ID 和路径的来源任务",
            ));
        }
    }
    if let Some(id)=exclude && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM sync_tasks WHERE source_task_id=$1 OR (id=$1 AND source_task_id IS NOT NULL))")
        .bind(id.as_uuid()).fetch_one(&mut *tx).await.map_err(DbError::from)?{
        return Err(ApiError::conflict("多目标任务的来源和输出根不可修改"));
    }
    if registered != sync_tasks::roots_with_identities(&mut tx).await? {
        return Err(ApiError::conflict("输出目录列表已变化，请刷新后重试"));
    }
    let roots = registered
        .iter()
        .filter(|owner| Some(owner.id) != exclude.map(|id| id.as_uuid()))
        .map(|owner| normalize_root(&owner.path))
        .collect::<Result<Vec<_>, _>>()?;
    SyncTask::ensure_root_disjoint(task.local_root(), &roots)
        .map_err(|e| ApiError::new(StatusCode::CONFLICT, "root_overlap", e.to_string()))?;
    let remote_roots: Vec<String> = sqlx::query_scalar(
        "SELECT remote_root_path FROM sync_tasks WHERE account_id = $1 AND id IS DISTINCT FROM $2 AND COALESCE(source_task_id,id) IS DISTINCT FROM $3",
    )
    .bind(account).bind(exclude.map(|id| id.as_uuid())).bind(source)
    .fetch_all(&mut *tx).await.map_err(DbError::from)?;
    let remote_root_path = task.remote_root_path().as_str();
    if let Some(other) = remote_roots
        .iter()
        .filter(|path| remote_overlaps(path, remote_root_path))
        .min()
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "root_overlap",
            format!("remote root {remote_root_path:?} overlaps existing task root {other:?}"),
        ));
    }
    Ok((tx, candidate?))
}

fn apply_fields(mut params: SyncTaskParams, fields: SyncTaskFields) -> ApiResult<SyncTask> {
    if let Some(budget) = fields.delete_budget {
        params.delete_budget =
            budget_from(budget).map_err(|e| ApiError::bad_request(e.to_string()))?;
    }
    if let Some(n) = fields.max_component_bytes {
        params.path_policy = vane_core::path::PathPolicy::new(n as usize)
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
    }
    if let Some(options) = fields.sync_options {
        params.sync_options = vane_library::sync_options::SyncOptions::new(options)
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
    }
    if fields.cron_expr.is_some_and(|raw| !raw.trim().is_empty()) {
        return Err(ApiError::bad_request(
            "全量扫描只能手动选择目录执行，不能配置 cron_expr",
        ));
    }
    if let Some(value) = fields.incremental_cron_expr {
        params.incremental_cron_expr = value
            .as_deref()
            .map(|raw| vane_library::schedule::normalize("incremental_cron_expr", raw))
            .transpose()
            .map_err(ApiError::bad_request)?;
    }
    params.soft_delete_scans = fields.soft_delete_scans.unwrap_or(params.soft_delete_scans);
    params.fsync_files = fields.fsync_files.unwrap_or(params.fsync_files);
    params.enabled = fields.enabled.unwrap_or(params.enabled);
    SyncTask::rehydrate(params).map_err(|e| ApiError::bad_request(e.to_string()))
}

pub(super) async fn tasks_list(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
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
    Ok(Json(
        task_out(&state.app.pool, TaskId::from_uuid(id)).await?,
    ))
}

fn new_task_prewarm() -> crate::prewarm::Settings {
    crate::prewarm::Settings {
        auto_new: true,
        ..Default::default()
    }
}

pub(super) async fn tasks_create(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<SyncTaskCreate>,
) -> ApiResult<(StatusCode, Json<SyncTaskOut>)> {
    let remote_root_id =
        FileId::new(&body.remote_root_id).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let remote_root_path = RemotePath::new(&body.remote_root_path)
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let normalized_root = parse_root(&body.local_root)?;
    let params = SyncTaskParams::new(
        body.name,
        AccountId::from_uuid(body.account_id),
        remote_root_id,
        remote_root_path,
        normalized_root,
    );
    let task = apply_fields(params, body.fields)?;
    if body.source_task_id.is_some() && task.incremental_cron_expr().is_some() {
        return Err(ApiError::bad_request("独立输出沿用来源任务调度"));
    }
    let automatic = body.prewarm.auto_new;
    let policy = body.prewarm.validate().map_err(ApiError::bad_request)?;
    let next = policy
        .enabled()
        .then(|| crate::prewarm::next_schedule(&policy, OffsetDateTime::now_utc()))
        .transpose()
        .map_err(|e| ApiError::bad_request(e.to_string()))?;
    let (mut tx, root_identity) =
        lock_task_roots(&state.app, &task, None, body.source_task_id).await?;
    sync_tasks::insert_output_with_identity(&mut tx, &task, body.source_task_id, root_identity)
        .await?;
    vane_db::repos::prewarm::initialize(&mut tx, task.id(), &policy, automatic, next).await?;
    tx.commit().await.map_err(DbError::from)?;
    reload_after_save(&state.app).await?;
    Ok((
        StatusCode::CREATED,
        Json(task_out(&state.app.pool, task.id()).await?),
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
    let row = sync_tasks::get_row(&app.pool, task_id)
        .await?
        .ok_or_else(|| ApiError::not_found("sync task"))?;
    let output = row.source_task_id.is_some();
    let current = sync_tasks::to_domain(row)?.0;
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
    if ownership_changed && sync_tasks::has_records(&app.pool, task_id).await? {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "ownership_locked",
            "task already has media_files/sync_runs/pending_deletes: account_id, remote_root_id, remote_root_path and local_root are immutable",
        ));
    }
    let account = body
        .account_id
        .map(AccountId::from_uuid)
        .unwrap_or_else(|| current.account_id());
    let remote_root_id = match &body.remote_root_id {
        Some(r) => FileId::new(r).map_err(|e| ApiError::bad_request(e.to_string()))?,
        None => current.remote_root_id().clone(),
    };
    let remote_root_path = match body.remote_root_path {
        Some(raw) => RemotePath::new(&raw).map_err(|e| ApiError::bad_request(e.to_string()))?,
        None => current.remote_root_path().clone(),
    };
    let local_root = match body.local_root {
        Some(raw) => parse_root(&raw)?,
        None => current.local_root().clone(),
    };
    let params = SyncTaskParams {
        id: task_id,
        name: body.name.unwrap_or_else(|| current.name().to_owned()),
        account_id: account,
        remote_root_id,
        remote_root_path,
        local_root,
        delete_budget: current.delete_budget(),
        soft_delete_scans: current.soft_delete_scans(),
        path_policy: current.path_policy(),
        fsync_files: current.fsync_files(),
        sync_options: current.sync_options().clone(),
        incremental_cron_expr: current.incremental_cron_expr().map(str::to_owned),
        enabled: current.enabled(),
    };
    let updated = apply_fields(params, body.fields)?;
    if output && updated.incremental_cron_expr().is_some() {
        return Err(ApiError::bad_request("独立输出沿用来源任务调度"));
    }
    if ownership_changed {
        let (mut tx, root_identity) = lock_task_roots(app, &updated, Some(task_id), None).await?;
        sync_tasks::update_all_in_tx_with_identity(&mut tx, &updated, root_identity).await?;
        tx.commit().await.map_err(DbError::from)?;
    } else {
        if updated.incremental_cron_expr().is_some()
            && updated.incremental_cron_expr() != current.incremental_cron_expr()
        {
            check_driver(app, &updated).await?;
        }
        sync_tasks::update(&app.pool, &updated).await?;
    }
    if updated.enabled() && !current.enabled() {
        vane_db::repos::library_requests::release_disabled(&app.pool, task_id.as_uuid()).await?;
        app.wake_library();
        app.refresh_signal.notify_one();
        app.prewarm_signal.notify_one();
    }
    reload_after_save(app).await?;
    task_out(&app.pool, task_id).await
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct DeleteOptions {
    #[serde(default)]
    stop: bool,
}

pub(super) async fn task_delete(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Query(options): Query<DeleteOptions>,
) -> ApiResult<StatusCode> {
    let app = &state.app;
    let task = TaskId::from_uuid(id);
    let stop = options.stop.then(Uuid::new_v4);
    if let Some(token) = stop
        && !sync_tasks::request_stop(&app.pool, task, token).await?
    {
        return Err(ApiError::not_found("sync task"));
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let result = with_try_lock(&app.locks, LockDomain::SyncTask, id, async {
            if app
                .strm_migration
                .latest()
                .is_some_and(|j| j.status == "running")
            {
                return Err(ApiError::conflict("请等待 STRM 地址改写完成"));
            }
            match sync_tasks::remove(&app.pool, task, stop).await? {
                sync_tasks::Removal::Missing => Err(ApiError::not_found("sync task")),
                sync_tasks::Removal::Blocked(reason) => Err(ApiError::conflict(reason)),
                sync_tasks::Removal::Waiting => Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "task_busy",
                    "仍在等待入库结算",
                )),
                sync_tasks::Removal::Deleted => Ok(()),
            }
        })
        .await;
        match result {
            Err(e) if stop.is_some() && e.code == "task_busy" => {
                if tokio::time::Instant::now() >= deadline {
                    return Err(ApiError::conflict(
                        "已请求停止，尚未删除。请检查未决入库并在结算后重试。",
                    ));
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
            other => {
                other?;
                break;
            }
        }
    }
    reload_after_save(app).await?;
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
    /// Stable per-task identity for retries; omitted keys create a new request.
    pub(super) idempotency_key: Option<String>,
    /// `FULL` (default, requires directory) or `INCREMENTAL`.
    #[serde(default)]
    pub(super) mode: Option<String>,
    /// Explicit relative directory; "/" selects the task root.
    pub(super) directory: Option<String>,
}

/// Parse management scan modes. Scoped webhook requests use the library API.
pub(super) fn parse_run_mode(raw: Option<&str>) -> ApiResult<SyncRunMode> {
    let Some(m) = raw else {
        return Ok(SyncRunMode::Full);
    };
    match m.parse::<SyncRunMode>() {
        Ok(mode @ (SyncRunMode::Full | SyncRunMode::Incremental)) => Ok(mode),
        Ok(SyncRunMode::PathTrigger) => Err(ApiError::bad_request(
            "mode PATH_TRIGGER uses POST /api/v1/library/requests with task-scoped credentials",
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
    library::submit_manual(&state, id, body.map(|Json(r)| r).unwrap_or_default()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn full_cron_patch_only_accepts_empty_values_and_preserves_incremental_schedule() {
        let mut params = SyncTaskParams::new(
            "cron".into(),
            AccountId::generate(),
            FileId::new("0").unwrap(),
            RemotePath::new("/").unwrap(),
            parse_root("/media/cron").unwrap(),
        );
        let schedule = "0 */10 * * * *";
        params.incremental_cron_expr = Some(schedule.into());
        for raw in [
            json!({}),
            json!({"cron_expr":null}),
            json!({"cron_expr":"  "}),
        ] {
            let patch: SyncTaskPatch = serde_json::from_value(raw).unwrap();
            let task = apply_fields(params.clone(), patch.fields).unwrap();
            assert_eq!(task.incremental_cron_expr(), Some(schedule));
        }
        for expr in ["*/30 * * * *", "* * * * * *", "every tuesday"] {
            let patch: SyncTaskPatch = serde_json::from_value(json!({"cron_expr":expr})).unwrap();
            let err = apply_fields(params.clone(), patch.fields).unwrap_err();
            assert_eq!(err.status, StatusCode::BAD_REQUEST);
            assert!(err.message.contains("cron_expr"));
        }
    }
}
