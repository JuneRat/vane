//! Administrator-only event authorization. Cookies never appear in responses.
use super::*;
use crate::events::Session;
use std::time::Instant;
use vane_core::crypto::RowAad;
use vane_db::repos::events as repo;
use vane_drivers::{
    StorageDriver,
    open115::events::{EventCookie, EventError},
};

fn upstream(error: EventError) -> ApiError {
    let status = match error {
        EventError::Cookie => StatusCode::BAD_REQUEST,
        EventError::Auth => StatusCode::UNAUTHORIZED,
        EventError::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        _ => StatusCode::BAD_GATEWAY,
    };
    ApiError::new(status, "event_source", error.to_string())
}
async fn lock(app: &App, id: Uuid) -> ApiResult<PgAdvisoryLockGuard> {
    PgAdvisoryLockGuard::try_acquire(&app.pool, LockDomain::AccountEvents, id)
        .await?
        .ok_or_else(|| ApiError::conflict("事件源正在处理，请稍后重试"))
}
async fn account(app: &App, id: Uuid) -> ApiResult<AccountId> {
    let account = AccountId::from_uuid(id);
    let row = accounts::get(&app.pool, account)
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    if row.driver_kind != DriverKind::Open115.as_str()
        || row.status != AccountStatus::Active.as_str()
    {
        return Err(ApiError::conflict(
            "事件源需要已启用并完成 OpenAPI 授权的 115 账号",
        ));
    }
    Ok(account)
}
async fn save(app: &App, id: Uuid, cookie: EventCookie) -> ApiResult<()> {
    let account = account(app, id).await?;
    let guard = lock(app, id).await?;
    // OpenAPI probe and Cookie authentication must both succeed before persisting.
    let identity = app
        .tokens
        .call(
            account,
            |creds| async move { app.open115.probe(&creds).await },
        )
        .await
        .map_err(|_| ApiError::bad_request("无法验证 OpenAPI 账号，请检查授权"))?;
    if identity.user_id != cookie.user_id() {
        return Err(ApiError::bad_request("扫码账号与当前 OpenAPI 账号不一致"));
    }
    app.events.client.page(&cookie, 0).await.map_err(upstream)?;
    let envelope = app
        .key
        .seal(
            cookie.secret().expose().as_bytes(),
            &RowAad::EventCookie(account),
        )
        .map_err(|_| ApiError::internal("事件凭据加密失败"))?;
    repo::save_cookie(&app.pool, account, &envelope).await?;
    guard.unlock().await?;
    Ok(())
}
pub(super) async fn status(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    accounts::get(&state.app.pool, AccountId::from_uuid(id))
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    Ok(Json(view(&state.app, id).await?))
}
pub(super) async fn view(app: &App, id: Uuid) -> ApiResult<serde_json::Value> {
    let account = AccountId::from_uuid(id);
    let row = repo::source(&app.pool, account).await?;
    let metrics = metrics(app, Some(account), None).await?;
    let pending = &metrics["pending"];
    let review = &metrics["needs_review"];
    let date = |t: Option<OffsetDateTime>| {
        t.and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
    };
    Ok(match row {
        None => {
            serde_json::json!({"configured":false,"enabled":false,"pending":pending,"needs_review":review,"metrics":metrics})
        }
        Some(r) => {
            serde_json::json!({"configured":true,"enabled":r.enabled,"coverage_gap":r.coverage_gap,"last_poll_at":date(r.last_poll_at),"last_success_at":date(r.last_success_at),"next_poll_at":date(Some(r.next_poll_at)),"issue_code":r.issue_code,"pending":pending,"needs_review":review,"metrics":metrics})
        }
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CookieInput {
    cookie: String,
}
pub(super) async fn configure(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<CookieInput>,
) -> ApiResult<Json<serde_json::Value>> {
    let cookie = EventCookie::new(&body.cookie).map_err(upstream)?;
    save(&state.app, id, cookie).await?;
    Ok(Json(view(&state.app, id).await?))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Enabled {
    enabled: bool,
    #[serde(default)]
    acknowledge_gap: bool,
}
pub(super) async fn enabled(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<Enabled>,
) -> ApiResult<Json<serde_json::Value>> {
    let guard = lock(&state.app, id).await?;
    if repo::source(&state.app.pool, AccountId::from_uuid(id))
        .await?
        .is_none()
    {
        return Err(ApiError::bad_request("请先扫码授权事件源"));
    }
    repo::set_enabled(&state.app.pool, AccountId::from_uuid(id), body.enabled).await?;
    if body.acknowledge_gap {
        repo::acknowledge_gap(&state.app.pool, AccountId::from_uuid(id)).await?;
    }
    guard.unlock().await?;
    Ok(Json(view(&state.app, id).await?))
}
pub(super) async fn qr_start(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    let account = account(&state.app, id).await?;
    {
        let mut sessions = state
            .app
            .events
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, s| s.expires > Instant::now() && s.account != account);
        if sessions.len() >= 32 {
            return Err(ApiError::conflict("扫码会话过多，请稍后重试"));
        }
    }
    let ticket = state.app.events.client.qr_start().await.map_err(upstream)?;
    let session = Uuid::now_v7();
    let out = serde_json::json!({"session_id":session,"qrcode":ticket.content,"expires_in":240});
    state
        .app
        .events
        .sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            session,
            Session {
                account,
                ticket,
                expires: Instant::now() + Duration::from_secs(240),
            },
        );
    Ok(Json(out))
}
pub(super) async fn qr_poll(
    State(state): State<Arc<AdminState>>,
    Path((id, session)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<serde_json::Value>> {
    let saved = {
        let mut sessions = state
            .app
            .events
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !sessions
            .get(&session)
            .is_some_and(|s| s.account.as_uuid() == id && s.expires > Instant::now())
        {
            return Err(ApiError::not_found("扫码会话已过期，请重新生成"));
        }
        sessions
            .remove(&session)
            .ok_or_else(|| ApiError::conflict("正在检查扫码状态"))?
    };
    let poll = state.app.events.client.qr_poll(&saved.ticket).await;
    match poll {
        Ok(2) => {
            let cookie = state
                .app
                .events
                .client
                .qr_finish(&saved.ticket)
                .await
                .map_err(upstream)?;
            save(&state.app, id, cookie).await?;
            Ok(Json(serde_json::json!({"status":"authorized"})))
        }
        Ok(-1 | -2) => Ok(Json(serde_json::json!({"status":"expired"}))),
        value => {
            state
                .app
                .events
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(session, saved);
            match value {
                Ok(_) => Ok(Json(serde_json::json!({"status":"waiting"}))),
                Err(e) => Err(upstream(e)),
            }
        }
    }
}
pub(super) async fn jobs(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    let task = TaskId::from_uuid(id);
    let rows = repo::jobs(&state.app.pool, task).await?;
    let metrics = metrics(&state.app, None, Some(task)).await?;
    Ok(Json(
        serde_json::json!({"items":rows.into_iter().map(|r|serde_json::json!({"id":r.id,"file_id":r.file_id,"name":r.hint.get("name"),"parent_id":r.hint.get("parent_id"),"pending":r.pending,"needs_review":r.needs_review,"issue_code":r.issue_code,"last_run_id":r.last_run_id})).collect::<Vec<_>>(),"limit":100,"metrics":metrics}),
    ))
}
pub(super) async fn retry(
    State(state): State<Arc<AdminState>>,
    Path((id, job)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    if !repo::retry(&state.app.pool, TaskId::from_uuid(id), job).await? {
        return Err(ApiError::not_found("event job"));
    }
    Ok(StatusCode::NO_CONTENT)
}
pub(super) async fn dismiss(
    State(state): State<Arc<AdminState>>,
    Path((id, job)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    if !repo::dismiss(&state.app.pool, TaskId::from_uuid(id), job).await? {
        return Err(ApiError::conflict("事件仍待处理，或已经不存在"));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn metrics(
    app: &App,
    account: Option<AccountId>,
    task: Option<TaskId>,
) -> ApiResult<serde_json::Value> {
    let (queue, runs) = repo::metrics(&app.pool, account, task).await?;
    let oldest = queue.oldest_pending_at.and_then(|t| {
        t.format(&time::format_description::well_known::Rfc3339)
            .ok()
    });
    Ok(
        serde_json::json!({"pending":queue.pending,"needs_review":queue.needs_review,
        "oldest_pending_at":oldest,"batches":runs.batches,"directory_requests":runs.directory_requests,
        "merged_reconciliations":runs.merged_reconciliations,
        "quiet_seconds":15,"max_wait_seconds":120,"batch_max_hints":64}),
    )
}
