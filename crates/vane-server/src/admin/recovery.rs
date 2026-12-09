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

fn file_error(error: vane_library::intent_recovery::Error) -> ApiError {
    use vane_library::intent_recovery::Error;
    let status = match error {
        Error::Missing => StatusCode::NOT_FOUND,
        Error::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::CONFLICT,
    };
    ApiError::new(status, "local_intent_recovery", error.to_string())
}
fn credential_error(error: vane_cloud::recovery_journal::Error) -> ApiError {
    use vane_cloud::recovery_journal::Error;
    let status = match error {
        Error::Missing => StatusCode::NOT_FOUND,
        Error::Storage => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::CONFLICT,
    };
    ApiError::new(status, "credential_recovery_review", error.to_string())
}
pub(super) async fn credential_list(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
    let recovery = vane_db::repos::recovery::status(&state.app.pool)
        .await?
        .filter(|r| r.held)
        .ok_or_else(|| credential_error(vane_cloud::recovery_journal::Error::NotHeld))?;
    Ok(Json(
        serde_json::json!({"epoch":recovery.epoch,"accounts":state.app.tokens.pending_accounts().into_iter().map(|id| id.as_uuid()).collect::<Vec<_>>()}),
    ))
}
pub(super) async fn credential_review(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    let review =
        crate::credential_recovery::review(&state.app, vane_core::ids::AccountId::from_uuid(id))
            .await
            .map_err(credential_error)?;
    Ok(Json(
        serde_json::json!({"review":review.snapshot(),"evidence_hash":review.hash().map_err(credential_error)?}),
    ))
}
pub(super) async fn file_review(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<serde_json::Value>> {
    use vane_library::intent_recovery::Error;
    let _slot = state
        .app
        .recovery_review
        .try_acquire()
        .map_err(|_| file_error(Error::Busy))?;
    let review = tokio::time::timeout(
        std::time::Duration::from_secs(90),
        state
            .app
            .engine
            .review_local_intent(vane_core::ids::MediaFileId::from_uuid(id)),
    )
    .await
    .map_err(|_| file_error(Error::Changed))?
    .map_err(file_error)?;
    Ok(Json(
        serde_json::json!({"review":review.snapshot(),"evidence_hash":review.hash().map_err(file_error)?,"actions":review.actions()}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileConfirmation {
    epoch: Uuid,
    evidence_hash: String,
    action: vane_library::intent_recovery::Action,
    acknowledge_current_state: bool,
}
pub(super) async fn file_disposition(
    State(state): State<Arc<AdminState>>,
    Path(id): Path<Uuid>,
    Json(body): Json<FileConfirmation>,
) -> ApiResult<Json<serde_json::Value>> {
    use vane_library::intent_recovery::Error;
    if !body.acknowledge_current_state
        || body.epoch.is_nil()
        || !vane_library::intent_recovery::valid_hash(&body.evidence_hash)
    {
        return Err(ApiError::bad_request(
            "a valid recovery epoch, evidence and explicit acknowledgement are required",
        ));
    }
    let _slot = state
        .app
        .recovery_review
        .try_acquire()
        .map_err(|_| file_error(Error::Busy))?;
    let disposition = tokio::time::timeout(
        std::time::Duration::from_secs(90),
        state.app.engine.dispose_local_intent(
            vane_core::ids::MediaFileId::from_uuid(id),
            body.epoch,
            &body.evidence_hash,
            body.action,
        ),
    )
    .await
    .map_err(|_| file_error(Error::Changed))?
    .map_err(file_error)?;
    Ok(Json(
        serde_json::json!({"disposition":disposition.snapshot()}),
    ))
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
                    | "/api/v1/recovery/files/{id}/review"
                    | "/api/v1/recovery/files/{id}/disposition"
                    | "/api/v1/recovery/credentials/{id}/review"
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
