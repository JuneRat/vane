use super::*;

pub(super) fn error(error: crate::recovery::Error) -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "recovery_review_required",
        error.to_string(),
    )
}
pub(super) async fn status(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        serde_json::json!({"recovery":vane_db::repos::recovery::status(&state.app.pool).await?}),
    ))
}
pub(super) async fn review(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<crate::recovery::Review>> {
    crate::recovery::review(&state.app)
        .await
        .map(Json)
        .map_err(error)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Confirmation {
    epoch: Uuid,
    evidence_hash: String,
    acknowledge_current_state: bool,
}
pub(super) async fn admit(
    State(state): State<Arc<AdminState>>,
    Json(body): Json<Confirmation>,
) -> ApiResult<StatusCode> {
    if !body.acknowledge_current_state {
        return Err(ApiError::bad_request(
            "explicit acknowledgement of current state is required",
        ));
    }
    crate::recovery::admit(&state.app, body.epoch, &body.evidence_hash)
        .await
        .map_err(error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Management remains available for inspection, reauthorization and safe
/// cancellation. Actual effects have independent guards below HTTP routing.
pub(super) async fn gate(
    State(state): State<Arc<AdminState>>,
    req: Request,
    next: Next,
) -> Response {
    use axum::http::Method;
    let path = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|p| p.as_str())
        .unwrap_or("");
    let safe = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        || path == crate::browser_sessions::SESSION_PATH
        || (req.method() == Method::DELETE
            && path == "/api/v1/accounts/115/combined-auth/{session}")
        || (req.method() == Method::POST
            && matches!(
                path,
                "/api/v1/recovery/review"
                    | "/api/v1/recovery/admit"
                    | "/api/v1/accounts/115/device-code"
                    | "/api/v1/accounts/115/poll"
                    | "/api/v1/accounts/115/combined-auth"
                    | "/api/v1/accounts/115/combined-auth/{session}/retry"
                    | "/api/v1/organizer/executions/{id}/review"
                    | "/api/v1/organizer/executions/{id}/disposition"
                    | "/api/v1/organizer/executions/{id}/cancel"
                    | "/api/v1/sync-runs/{id}/cancel"
                    | "/api/v1/sync-tasks/{id}/library-requests/{request}/cancel"
                    // The handler replays first, then guards new admission.
                    | "/api/v1/sync-tasks/{id}/library-requests/{request}/retry"
                    | "/api/v1/pending-deletes/reject"
                    // Retirement only explains migration; it cannot cause effects.
                    | "/api/v1/sync/trigger-path"
                    // Library callers authenticate before checking recovery;
                    // existing replays remain inspectable.
                    | "/api/v1/library/requests"
                    | "/api/v1/library/requests/{id}/cancel"
            ))
        || (matches!(*req.method(), Method::PUT | Method::PATCH)
            && matches!(
                path,
                "/api/v1/sync-tasks/{id}"
                    | "/api/v1/sync-tasks/{id}/servers"
                    | "/api/v1/sync-tasks/{id}/prewarm"
                    | "/api/v1/accounts/{id}"
                    | "/api/v1/accounts/{id}/events"
                    | "/api/v1/media-servers/{id}"
                    | "/api/v1/settings/policies/{kind}"
                    | "/api/v1/settings/115"
            ));
    if !safe && let Err(e) = vane_db::repos::recovery::require(&state.app.pool).await {
        return ApiError::from(e).into_response();
    }
    next.run(req).await
}
