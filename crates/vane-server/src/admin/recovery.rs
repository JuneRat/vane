use super::*;

pub(super) fn error(error: crate::recovery::Error) -> ApiError {
    let code = match &error {
        crate::recovery::Error::RecoveryAdmissionRequired => "recovery_admission_required",
        _ => "recovery_admission_failed",
    };
    ApiError::new(StatusCode::CONFLICT, code, error.to_string())
}

pub(super) async fn status(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(serde_json::json!({
        "recovery": vane_db::repos::recovery::status(&state.app.pool).await?
    })))
}

pub(super) async fn pause(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
    let status = crate::recovery::pause(&state.app).await.map_err(error)?;
    Ok(Json(serde_json::json!({ "recovery": status })))
}

pub(super) async fn resume(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
    let status = crate::recovery::resume(&state.app).await.map_err(error)?;
    Ok(Json(serde_json::json!({ "recovery": status })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Confirmation {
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
    crate::recovery::admit(&state.app).await.map_err(error)?;
    Ok(StatusCode::NO_CONTENT)
}

fn is_safe_during_pause(method: &axum::http::Method, path: &str) -> bool {
    use axum::http::Method;
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
        || path == crate::browser_sessions::SESSION_PATH
        || (*method == Method::DELETE
            && matches!(
                path,
                "/api/v1/accounts/115/combined-auth/{session}"
                    | "/api/v1/accounts/115/device-code/{session}"
                    | "/api/v1/api-keys/{id}"
            ))
        || (*method == Method::POST
            && matches!(
                path,
                "/api/v1/recovery/pause"
                    | "/api/v1/recovery/resume"
                    | "/api/v1/recovery/admit"
                    | "/api/v1/session/password"
                    | "/api/v1/api-keys"
                    | "/api/v1/accounts/115/device-code"
                    | "/api/v1/accounts/115/poll"
                    | "/api/v1/accounts/115/combined-auth"
                    | "/api/v1/accounts/115/combined-auth/{session}/retry"
                    | "/api/v1/organizer/executions/{id}/disposition"
                    | "/api/v1/organizer/executions/{id}/cancel"
                    | "/api/v1/sync-runs/{id}/cancel"
                    | "/api/v1/sync-tasks/{id}/library-requests/{request}/cancel"
                    | "/api/v1/sync-tasks/{id}/library-requests/{request}/retry"
                    | "/api/v1/pending-deletes/reject"
                    | "/api/v1/sync/trigger-path"
                    | "/api/v1/library/requests"
                    | "/api/v1/library/webhook"
                    | "/api/v1/library/requests/{id}/cancel"
            ))
        || (matches!(*method, Method::PUT | Method::PATCH)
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
            ))
}

/// Management remains available for inspection, reauthorization, credential
/// management and safe cancellation while paused. Background/destructive
/// effects stay gated.
pub(super) async fn gate(
    State(state): State<Arc<AdminState>>,
    req: Request,
    next: Next,
) -> Response {
    let path = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|p| p.as_str())
        .unwrap_or("");
    let safe = is_safe_during_pause(req.method(), path);
    if !safe && let Err(e) = vane_db::repos::recovery::require(&state.app.pool).await {
        return ApiError::from(e).into_response();
    }
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;

    #[test]
    fn api_key_issuance_and_revocation_are_allowed_during_pause_while_effects_stay_gated() {
        assert!(is_safe_during_pause(&Method::POST, "/api/v1/api-keys"));
        assert!(is_safe_during_pause(
            &Method::DELETE,
            "/api/v1/api-keys/{id}"
        ));
        assert!(is_safe_during_pause(
            &Method::POST,
            "/api/v1/session/password"
        ));
        assert!(is_safe_during_pause(
            &Method::POST,
            "/api/v1/recovery/resume"
        ));
        assert!(is_safe_during_pause(
            &Method::POST,
            "/api/v1/recovery/admit"
        ));

        // Background/destructive operations remain gated while paused.
        assert!(!is_safe_during_pause(
            &Method::POST,
            "/api/v1/sync-tasks/{id}/run"
        ));
        assert!(!is_safe_during_pause(
            &Method::POST,
            "/api/v1/settings/nas/strm-migration"
        ));
        assert!(!is_safe_during_pause(
            &Method::POST,
            "/api/v1/settings/nas/strm-migration/jobs"
        ));
        assert!(!is_safe_during_pause(
            &Method::POST,
            "/api/v1/accounts/{id}/offline-tasks"
        ));
    }
}
