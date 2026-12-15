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
    if !password_login && !crate::sidecar::bearer_matches(&req, &cfg.admin_token) {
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
    match state
        .app
        .browser_sessions
        .read(&req, &state.app.cfg().admin_token)
    {
        Ok(view) => ([(header::CACHE_CONTROL, "no-store")], Json(view)).into_response(),
        Err(error) => {
            let mut response = reject_request(&req, error);
            response.headers_mut().insert(
                "x-vane-login",
                axum::http::HeaderValue::from_static(password::mode(&state.app.cfg().data_dir)),
            );
            response
        }
    }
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
