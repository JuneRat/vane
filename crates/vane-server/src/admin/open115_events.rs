//! Administrator-only event authorization. Cookies never appear in responses.
use super::events::view;
use super::*;
use crate::events::Session;
use crate::{AccountDirectory, PgAccountDirectory};
use std::time::Instant;
use vane_core::crypto::RowAad;
use vane_core::enums::QuotaClass;
use vane_db::repos::events as repo;
use vane_drivers::{
    StorageDriver,
    drive115::web::{WebCookie, WebError},
};
use vane_library_adapter::Channel;

fn upstream(error: WebError) -> ApiError {
    let (status, code, message) = match error {
        WebError::Cookie => (
            StatusCode::BAD_REQUEST,
            "event_auth_required",
            "事件授权凭据无效，请重新扫码",
        ),
        WebError::Auth => (
            StatusCode::BAD_GATEWAY,
            "event_auth_required",
            "事件授权已失效，请重新扫码",
        ),
        WebError::RateLimited | WebError::Deferred => (
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "事件接口暂时限流，请稍后重新扫码",
        ),
        _ => (
            StatusCode::BAD_GATEWAY,
            "upstream_unavailable",
            "事件服务暂时不可用，请稍后重新扫码",
        ),
    };
    ApiError::new(status, code, message)
}
async fn account(app: &App, id: Uuid) -> ApiResult<AccountId> {
    let account = AccountId::from_uuid(id);
    let row = account_repo::get(&app.pool, account)
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    if app.provider(&row.driver_kind).events.is_none()
        || row.status != AccountStatus::Active.as_str()
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "event_account_unavailable",
            "事件源需要支持事件且已授权的活跃账号",
        ));
    }
    Ok(account)
}
async fn save(app: &App, id: Uuid, cookie: WebCookie) -> ApiResult<()> {
    let account_id = account(app, id).await?;
    let generation = repo::source(&app.pool, account_id)
        .await?
        .map(|s| s.generation);
    // OpenAPI probe and Cookie authentication must both succeed before persisting.
    let info = PgAccountDirectory::new(app.pool.clone())
        .info(account_id)
        .await?;
    let provider = app.provider(info.driver_kind().as_str());
    let driver = provider
        .device
        .ok_or_else(|| ApiError::bad_request("该驱动不支持扫码登录"))?;
    let web = provider
        .events
        .ok_or_else(|| ApiError::bad_request("该驱动不支持事件"))?;
    let (identity, probed) = app
        .upstream
        .call(
            &info,
            Channel::List,
            QuotaClass::Incremental,
            Duration::from_secs(3),
            Duration::from_secs(30),
            |creds| async move {
                let identity = driver.probe(&creds).await?;
                Ok((identity, creds))
            },
        )
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "openapi_verification_failed",
                "无法验证 OpenAPI 账号，请检查授权",
            )
        })?;
    if identity.user_id != cookie.user_id() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "event_account_mismatch",
            "扫码账号与当前 OpenAPI 账号不一致",
        ));
    }
    web.page(&cookie, 0).await.map_err(upstream)?;
    // The orchestrator may have refreshed during verification. Match the exact
    // pair used by the successful probe, then guard its current stored version.
    let row = account_repo::get(&app.pool, account_id)
        .await?
        .ok_or_else(|| ApiError::not_found("account"))?;
    let version = row.token_version;
    let current = row
        .into_domain(&app.key)
        .map_err(|_| ApiError::internal("无法读取账号凭据"))?;
    if current.credentials() != &probed {
        return Err(ApiError::conflict("账号授权已变化，请重新扫码"));
    }
    if !vane_db::repos::account_auth::bind_identity(
        &app.pool,
        account_id,
        version,
        &identity.user_id,
    )
    .await?
    {
        return Err(ApiError::conflict("账号授权已变化或身份不一致，请重新扫码"));
    }
    let envelope = app
        .key
        .seal(
            cookie.secret().expose().as_bytes(),
            &RowAad::EventCookie(account_id),
        )
        .map_err(|_| ApiError::internal("事件凭据加密失败"))?;
    with_try_lock(&app.locks, LockDomain::AccountEvents, id, async {
        account(app, id).await?;
        if !repo::save_cookie_checked(&app.pool, account_id, version, generation, &envelope).await?
        {
            return Err(ApiError::conflict("账号或事件授权已变化，请重新扫码"));
        }
        Ok(())
    })
    .await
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
    let cookie = WebCookie::new(&body.cookie).map_err(upstream)?;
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
    if body.enabled {
        account(&state.app, id).await?;
    }
    with_try_lock(&state.app.locks, LockDomain::AccountEvents, id, async {
        if repo::source(&state.app.pool, AccountId::from_uuid(id))
            .await?
            .is_none()
        {
            return Err(ApiError::bad_request("请先扫码授权事件源"));
        }
        if body.acknowledge_gap {
            if !repo::acknowledge_gap(&state.app.pool, AccountId::from_uuid(id)).await? {
                return Err(ApiError::bad_request(
                    "请等事件完整采集恢复并核对遗漏范围后再确认",
                ));
            }
        } else {
            repo::set_enabled(&state.app.pool, AccountId::from_uuid(id), body.enabled).await?;
        }
        Ok(())
    })
    .await?;
    Ok(Json(view(&state.app, id).await?))
}
pub(super) async fn qr_start(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    let account = account(&state.app, id).await?;
    let session = Uuid::now_v7();
    let (cancel, mut cancelled) = tokio::sync::watch::channel(false);
    // Reserve capacity before awaiting the provider, so concurrent starts stay bounded.
    {
        let mut sessions = state
            .app
            .events
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, s| {
            let keep = s.expires > Instant::now() && s.account != account;
            if !keep {
                let _ = s.cancel.send(true);
            }
            keep
        });
        if sessions.len() >= 32 {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "扫码会话过多，请稍后重试",
            ));
        }
        sessions.insert(
            session,
            Session {
                account,
                status: "pending",
                error: None,
                cancel,
                expires: Instant::now() + Duration::from_secs(240),
            },
        );
    }
    let ticket = match state.app.web115.qr_start().await {
        Ok(ticket) => ticket,
        Err(e) => {
            state
                .app
                .events
                .sessions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&session);
            return Err(upstream(e));
        }
    };
    let out = serde_json::json!({"session_id":session,"qrcode":ticket.content,"expires_in":240});
    let app = state.app.clone();
    if !state.app.runs.spawn(async move {
        let work = async {
            loop {
                let poll = app.web115.qr_poll(&ticket).await;
                let status = match poll {
                    Ok(2) => "confirmed", Ok(1) => "scanned", Ok(-1 | -2) => "expired",
                    Err(WebError::RateLimited | WebError::Deferred) => {
                        set_session(&app, session, "failed", Some("事件接口暂时限流，请稍后重新扫码"));
                        return;
                    }
                    Err(WebError::Auth | WebError::Cookie) => "failed", _ => "pending"};
                if !set_session(&app, session, status, (status == "failed").then_some("事件授权已失效，请重新扫码")) { return; }
                if status == "confirmed" {
                    let result = async {
                        let cookie = app.web115.qr_finish(&ticket).await.map_err(upstream)?;
                        save(&app, id, cookie).await
                    }.await;
                    match result {
                        Ok(()) => { set_session(&app, session, "authorized", None); }
                        Err(error) => { set_session(&app, session, "failed", Some(qr_error(&error))); }
                    }
                    return;
                }
                if matches!(status, "expired" | "failed") { return; }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        };
        tokio::select! {
            _ = cancelled.changed() => {},
            _ = tokio::time::sleep(Duration::from_secs(240)) => { set_session(&app, session, "expired", None); },
            _ = work => {}}
    }) {
        state.app.events.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(&session);
        return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "shutting_down", "server is shutting down"));
    }
    Ok(Json(out))
}
// Only fixed, reviewed messages enter a session. Raw DB/provider errors may contain secrets.
fn qr_error(error: &ApiError) -> &'static str {
    match error.code {
        "event_account_mismatch" => "扫码账号与当前 OpenAPI 账号不一致",
        "openapi_verification_failed" => "无法验证 OpenAPI 账号，请检查授权",
        "event_account_unavailable" | "not_found" => "账号不可用，请检查账号状态后重新扫码",
        "event_auth_required" => "事件授权凭据无效或已失效，请重新扫码",
        "rate_limited" => "事件接口暂时限流，请稍后重新扫码",
        "upstream_unavailable" => "事件服务暂时不可用，请稍后重新扫码",
        "task_busy" => "事件源正在处理，请稍后重新扫码",
        _ => "保存事件授权失败，请稍后重试",
    }
}
fn set_session(
    app: &App,
    session: Uuid,
    status: &'static str,
    error: Option<&'static str>,
) -> bool {
    let mut sessions = app
        .events
        .sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(saved) = sessions.get_mut(&session) else {
        return false;
    };
    saved.status = status;
    saved.error = error;
    true
}
/// Reads only memory: simultaneous UI polls cannot remove or consume a session.
pub(super) async fn qr_poll(
    State(state): State<Arc<AdminState>>,
    Path((id, session)): Path<(Uuid, Uuid)>,
) -> ApiResult<Json<serde_json::Value>> {
    let sessions = state
        .app
        .events
        .sessions
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let saved = sessions
        .get(&session)
        .filter(|s| s.account.as_uuid() == id)
        .ok_or_else(|| ApiError::not_found("扫码会话已过期，请重新生成"))?;
    let status =
        if saved.expires <= Instant::now() && !matches!(saved.status, "authorized" | "failed") {
            "expired"
        } else {
            saved.status
        };
    Ok(Json(
        serde_json::json!({"status":status,"error":saved.error}),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_failure_messages_never_forward_internal_or_upstream_details() {
        for code in [
            "internal",
            "conflict",
            "event_account_mismatch",
            "upstream_unavailable",
        ] {
            let error = ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                code,
                "Cookie=private; token=private; database=private",
            );
            assert!(!qr_error(&error).contains("private"));
        }
        assert_eq!(
            qr_error(&ApiError::new(
                StatusCode::BAD_REQUEST,
                "event_account_mismatch",
                "ignored"
            )),
            "扫码账号与当前 OpenAPI 账号不一致"
        );
    }
}
