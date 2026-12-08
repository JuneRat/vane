use super::*;

/// The shared-secret trigger is retired. No body, credentials or database
/// access are needed to explain the replacement, including during recovery.
pub(super) async fn trigger_path() -> Response {
    let mut response = ApiError::new(
        StatusCode::GONE,
        "webhook_retired",
        "use POST /api/v1/library/requests with a task-scoped Bearer token and Idempotency-Key",
    )
    .into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    #[tokio::test]
    async fn retirement_needs_no_database_body_or_credentials() {
        let route = axum::Router::new().route(
            "/api/v1/sync/trigger-path",
            axum::routing::post(trigger_path),
        );
        let response = route
            .oneshot(
                http::Request::builder()
                    .method("POST")
                    .uri("/api/v1/sync/trigger-path")
                    .header(header::AUTHORIZATION, "Bearer test-private-value")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(axum::body::Body::from("invalid-json-private-value"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::GONE);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["error"]["code"], "webhook_retired");
        assert!(!value.to_string().contains("private-value"));
    }
}
