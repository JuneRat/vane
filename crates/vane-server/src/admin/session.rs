use super::*;
use crate::browser_sessions::{self, Rejection};
use vane_core::admin_session::CLIENT_HEADER;

pub(super) fn rejected(error: Rejection) -> Response {
    let mut response = match error {
        Rejection::Unauthorized => ApiError::unauthorized().into_response(),
        Rejection::Csrf => ApiError::new(
            StatusCode::FORBIDDEN,
            "csrf_invalid",
            "浏览器请求校验失败，请刷新页面后重试",
        )
        .into_response(),
        Rejection::Capacity => ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "session_capacity",
            "浏览器会话已达上限，请退出其他浏览器或等待会话到期",
        )
        .into_response(),
        Rejection::Unavailable => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "session_unavailable",
            "暂时无法创建浏览器会话",
        )
        .into_response(),
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

pub(super) fn reject_request(request: &Request, error: Rejection) -> Response {
    let mut response = rejected(error);
    if error == Rejection::Unauthorized && browser_sessions::may_clear_cookie(request) {
        clear(&mut response);
    }
    response
}

fn clear(response: &mut Response) {
    if let Ok(value) = browser_sessions::clear_cookie().parse() {
        response.headers_mut().insert(header::SET_COOKIE, value);
    }
}

pub(super) async fn start(State(state): State<Arc<AdminState>>, mut req: Request) -> Response {
    if let Err(error) = browser_sessions::checked_origin(&req) {
        return rejected(error);
    }
    let markers = req.headers().get_all(CLIENT_HEADER);
    if markers.iter().count() != 1
        || markers.iter().next().and_then(|v| v.to_str().ok()) != Some("browser")
    {
        return rejected(Rejection::Csrf);
    }
    let password_login = req.method() == axum::http::Method::PUT;
    if password_login
        && let Err(error) = password::authenticate(&mut req, state.app.cfg().data_dir.clone()).await
    {
        return rejected(error);
    }
    let _gate = state
        .app
        .operator
        .gate
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cfg = state.app.cfg();
    if !password_login && !crate::bearer::bearer_matches(&req, &cfg.admin_token) {
        return rejected(Rejection::Unauthorized);
    }
    match state.app.browser_sessions.start(&req, &cfg.admin_token) {
        Ok((secret, view, secure)) => {
            let Ok(cookie) = browser_sessions::session_cookie(&secret, secure)
                .parse::<axum::http::HeaderValue>()
            else {
                return rejected(Rejection::Unavailable);
            };
            (
                [
                    (
                        header::CACHE_CONTROL,
                        axum::http::HeaderValue::from_static("no-store"),
                    ),
                    (header::SET_COOKIE, cookie),
                ],
                Json(view),
            )
                .into_response()
        }
        Err(error) => rejected(error),
    }
}

pub(super) async fn get(State(state): State<Arc<AdminState>>, req: Request) -> Response {
    let cfg = state.app.cfg();
    let mut response = match state.app.browser_sessions.read(&req, &cfg.admin_token) {
        Ok(view) => ([(header::CACHE_CONTROL, "no-store")], Json(view)).into_response(),
        Err(error) => reject_request(&req, error),
    };
    response.headers_mut().insert(
        "x-vane-login",
        axum::http::HeaderValue::from_static(password::mode(&cfg.data_dir)),
    );
    response
}

pub(super) async fn logout(State(state): State<Arc<AdminState>>, req: Request) -> Response {
    match state
        .app
        .browser_sessions
        .logout(&req, &state.app.cfg().admin_token)
    {
        Ok(()) => {
            let mut response = (
                StatusCode::NO_CONTENT,
                [(header::CACHE_CONTROL, "no-store")],
            )
                .into_response();
            clear(&mut response);
            response
        }
        Err(error) => reject_request(&req, error),
    }
}

pub(super) async fn change_password(
    State(state): State<Arc<AdminState>>,
    mut req: Request,
) -> Response {
    let is_browser = !req.headers().contains_key(header::AUTHORIZATION);
    let bytes = match axum::body::to_bytes(std::mem::take(req.body_mut()), 4096).await {
        Ok(bytes) => bytes,
        Err(_) => return ApiError::bad_request("invalid password change payload").into_response(),
    };
    let body: password::ChangePassword = match serde_json::from_slice(&bytes) {
        Ok(body) => body,
        Err(_) => return ApiError::bad_request("invalid password change payload").into_response(),
    };
    if let Err(err) = password::change(state.app.cfg().data_dir.clone(), body).await {
        return match err {
            password::ChangeError::Managed => ApiError::new(
                StatusCode::CONFLICT,
                "password_managed",
                "管理密码由 VANE_ADMIN_PASSWORD 指定，移除变量并重建容器后可在线修改",
            ),
            password::ChangeError::NotPasswordMode => ApiError::new(
                StatusCode::CONFLICT,
                "password_mode_disabled",
                "当前实例未启用管理密码登录模式",
            ),
            password::ChangeError::InvalidCurrent => ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_current_password",
                "当前密码不正确",
            ),
            password::ChangeError::WeakNew => ApiError::new(
                StatusCode::BAD_REQUEST,
                "weak_password",
                format!(
                    "新密码须至少 {} 个字符、不超过 512 字节，且不能与当前密码相同",
                    password::MIN_PASSWORD_CHARS
                ),
            ),
            password::ChangeError::Busy => ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "password_busy",
                "正在处理密码校验，请稍后重试",
            ),
            password::ChangeError::Unavailable => ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "password_unavailable",
                "暂时无法更新管理密码",
            ),
        }
        .into_response();
    }
    let _gate = state
        .app
        .operator
        .gate
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let cfg = state.app.cfg();
    state.app.browser_sessions.revoke_all();
    if !is_browser {
        return (
            StatusCode::NO_CONTENT,
            [(header::CACHE_CONTROL, "no-store")],
        )
            .into_response();
    }
    match state.app.browser_sessions.start(&req, &cfg.admin_token) {
        Ok((secret, view, secure)) => {
            let Ok(cookie) = browser_sessions::session_cookie(&secret, secure)
                .parse::<axum::http::HeaderValue>()
            else {
                return rejected(Rejection::Unavailable);
            };
            (
                [
                    (
                        header::CACHE_CONTROL,
                        axum::http::HeaderValue::from_static("no-store"),
                    ),
                    (header::SET_COOKIE, cookie),
                ],
                Json(view),
            )
                .into_response()
        }
        Err(error) => rejected(error),
    }
}
