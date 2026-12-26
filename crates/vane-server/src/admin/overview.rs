use super::*;

pub(super) async fn overview(
    State(state): State<Arc<AdminState>>,
) -> ApiResult<Json<serde_json::Value>> {
    let mut view = vane_db::repos::console::overview(&state.app.pool).await?;
    view["health"] = serde_json::json!({"status":"ok","database":"up","version":env!("CARGO_PKG_VERSION"),"revision":crate::BUILD_REVISION,"uptime_secs":(OffsetDateTime::now_utc()-state.app.started_at).whole_seconds()});
    view["recovery"] =
        serde_json::to_value(vane_db::repos::recovery::status(&state.app.pool).await?)
            .map_err(|_| ApiError::internal("recovery status unavailable"))?;
    Ok(Json(view))
}

#[derive(Default)]
pub(super) struct VideoCount(tokio::sync::Mutex<Option<(std::time::Instant, String)>>);

impl VideoCount {
    // Serialize misses across tabs. A failed read must never replace a good count.
    async fn get<E>(&self, read: impl Future<Output = Result<String, E>>) -> Result<String, E> {
        let mut slot = self.0.lock().await;
        if let Some((at, count)) = slot.as_ref()
            && at.elapsed() < std::time::Duration::from_secs(30)
        {
            return Ok(count.clone());
        }
        let count = read.await?;
        *slot = Some((std::time::Instant::now(), count.clone()));
        Ok(count)
    }
}

#[tokio::test]
async fn simultaneous_dashboard_reads_share_one_count() {
    let cache = VideoCount::default();
    let reads = std::sync::atomic::AtomicUsize::new(0);
    let read = || async {
        reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tokio::task::yield_now().await;
        Ok::<_, ()>("42".to_owned())
    };
    let (first, second) = tokio::join!(cache.get(read()), cache.get(read()));
    assert_eq!(first.as_deref(), Ok("42"));
    assert_eq!(second, first);
    assert_eq!(reads.into_inner(), 1);
}

#[tokio::test]
async fn video_count_retries_errors_and_refreshes_expired_values() {
    let cache = VideoCount::default();
    assert!(cache.get(async { Err(()) }).await.is_err());
    assert_eq!(
        cache
            .get(async { Ok::<_, ()>("3".into()) })
            .await
            .as_deref(),
        Ok("3")
    );
    assert_eq!(cache.get(async { Err(()) }).await.as_deref(), Ok("3"));
    *cache.0.lock().await = Some((
        std::time::Instant::now() - std::time::Duration::from_secs(31),
        "3".into(),
    ));
    assert_eq!(
        cache
            .get(async { Ok::<_, ()>("4".into()) })
            .await
            .as_deref(),
        Ok("4")
    );
}

pub(super) async fn home_metrics(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    let mut metrics = vane_db::repos::console::home_metrics(&state.app.pool).await?;
    metrics["videos"] = state
        .video_count
        .get(vane_db::repos::console::video_count(&state.app.pool))
        .await?
        .into();
    let (redirects, transcodes) = state.app.proxy.usage().playback_totals();
    metrics["redirects"] = redirects.to_string().into();
    metrics["transcodes"] = transcodes.to_string().into();
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(metrics)).into_response())
}

/// Shared by the home and activity pages. Never refresh a provider on a read.
pub(super) async fn home_recent(State(state): State<Arc<AdminState>>) -> ApiResult<Response> {
    use vane_db::repos::console;
    let app = &state.app;
    let videos = console::recent_videos(&app.pool).await?;
    let organizing = console::recent_organizing(&app.pool).await?;
    let downloads = app.offline_tasks.recent(&app.pool).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(serde_json::json!({
            "videos": videos, "organizing": organizing, "downloads": downloads
        })),
    )
        .into_response())
}
