use super::*;
use crate::combined_auth::{Failure, View};

fn error(error: Failure) -> ApiError {
    let status = match error {
        Failure::ShuttingDown => StatusCode::SERVICE_UNAVAILABLE,
        Failure::Capacity => StatusCode::TOO_MANY_REQUESTS,
        Failure::Missing => StatusCode::NOT_FOUND,
        _ => StatusCode::CONFLICT,
    };
    ApiError::new(status, "combined_auth", error.to_string())
}
fn response(view: View) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(view)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    account_name: String,
    target_account_id: Option<Uuid>,
}

pub(super) async fn start(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<Start>,
) -> ApiResult<Response> {
    if body.account_name.trim().is_empty() || body.account_name.len() > 255 {
        return Err(ApiError::bad_request("账号名称不能为空或超过 255 字节"));
    }
    let provider = state
        .app
        .provider(vane_core::enums::DriverKind::Open115.as_str());
    if !provider.capabilities().combined_login {
        return Err(ApiError::bad_request("当前驱动不支持联合授权"));
    }
    let app_id = open115::effective_app_id(&state.app)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "app_id_required",
                "请先在全局设置中配置 115 App ID",
            )
        })?;
    state
        .app
        .combined_auth
        .start(
            state.app.clone(),
            app_id,
            body.account_name,
            body.target_account_id.map(AccountId::from_uuid),
        )
        .map(response)
        .map_err(error)
}
pub(super) async fn get(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    state.app.combined_auth.get(id).map(response).map_err(error)
}
pub(super) async fn retry(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    state
        .app
        .combined_auth
        .retry(state.app.clone(), id)
        .map(response)
        .map_err(error)
}
pub(super) async fn cancel(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    state
        .app
        .combined_auth
        .cancel(id)
        .map(response)
        .map_err(error)
}
