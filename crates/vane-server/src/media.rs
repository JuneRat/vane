//! Composition of durable media refresh, shared admission and key-only jobs.
use crate::App;
use async_trait::async_trait;
use std::sync::{Arc, Weak};
use vane_core::ids::TaskId;
use vane_media::refresh::work::{DurableRefresh, RefreshId, RefreshWorkStore};

/// Automatic prewarm retains its quiet-period signal. The signal only records
/// waiting work; every HTTP refresh is dispatched from the durable store.
pub struct MediaLibraryNotifier {
    pool: sqlx::PgPool,
    wake: Arc<tokio::sync::Notify>,
}
impl MediaLibraryNotifier {
    pub fn new(pool: sqlx::PgPool, wake: Arc<tokio::sync::Notify>) -> Self {
        Self { pool, wake }
    }
}
#[async_trait]
impl vane_library_adapter::RefreshNotifier for MediaLibraryNotifier {
    async fn refresh(&self, task: TaskId) {
        if vane_db::repos::media_refresh::enqueue_waiting(&self.pool, task)
            .await
            .is_err()
        {
            tracing::warn!(%task,"recording media refresh intent failed");
        } else {
            self.wake.notify_one();
        }
    }
}

pub async fn step(app: &App, id: RefreshId) -> Result<(), vane_media::refresh::RegistryError> {
    if !vane_db::repos::recovery::allowed(&app.pool)
        .await
        .map_err(|_| vane_media::refresh::RegistryError)?
    {
        return Ok(());
    }
    let Ok(_capacity) = app.background.refresh.try_acquire() else {
        return Ok(());
    };
    let store = vane_db::PgRefreshStore::new(app.pool.clone(), app.key.clone());
    let registry = vane_db::PgMediaRegistry::new(app.pool.clone(), app.key.clone());
    DurableRefresh::new(&store, &registry, app.media_control.as_ref())
        .step(id)
        .await
}
pub struct Source(Weak<App>);
#[async_trait]
impl vane_jobs::Handler for Source {
    type Key = RefreshId;
    fn running_limit(&self) -> Option<usize> {
        Some(
            self.0
                .upgrade()
                .map_or(0, |app| app.background.refresh.snapshot().limit),
        )
    }
    async fn next_delay(&self) -> Result<std::time::Duration, vane_jobs::DispatchError> {
        let app = self.0.upgrade().ok_or(vane_jobs::DispatchError)?;
        vane_db::repos::media_refresh::next_delay(&app.pool)
            .await
            .map_err(|_| vane_jobs::DispatchError)
    }
    async fn select(
        &self,
        limit: usize,
        excluded: &[RefreshId],
    ) -> Result<Vec<RefreshId>, vane_jobs::DispatchError> {
        let Some(app) = self.0.upgrade() else {
            return Ok(Vec::new());
        };
        vane_db::PgRefreshStore::new(app.pool.clone(), app.key.clone())
            .candidates(limit, excluded)
            .await
            .map_err(|_| vane_jobs::DispatchError)
    }
    async fn run(&self, id: RefreshId) -> Result<(), vane_jobs::DispatchError> {
        let Some(app) = self.0.upgrade() else {
            return Ok(());
        };
        let result = step(&app, id).await;
        app.prewarm_signal.notify_one();
        result.map_err(|_| {
            tracing::warn!(refresh=%id.as_uuid(),"media refresh attempt deferred");
            vane_jobs::DispatchError
        })
    }
}
pub struct RefreshWorker {
    worker: vane_jobs::Worker,
    dispatcher: Arc<vane_jobs::BoundedDispatcher<Source>>,
}
#[cfg(feature = "test-hooks")]
pub async fn suspend_for_test(app: &App) {
    let worker = app
        .refresh_worker
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(worker) = worker {
        worker
            .join(tokio::time::Instant::now() + std::time::Duration::from_secs(1))
            .await;
    }
}
impl RefreshWorker {
    pub fn spawn(app: &Arc<App>) -> Result<Self, vane_jobs::DispatchError> {
        let dispatcher = Arc::new(vane_jobs::BoundedDispatcher::new(
            Arc::new(Source(Arc::downgrade(app))),
            16,
            16,
        )?);
        let worker =
            vane_jobs::Worker::spawn_with_signal(dispatcher.clone(), app.refresh_signal.clone());
        Ok(Self { worker, dispatcher })
    }
    pub fn stop(&self) {
        self.worker.stop();
        self.dispatcher.stop();
    }
    pub async fn join(self, deadline: tokio::time::Instant) {
        self.worker.join(deadline).await;
        self.dispatcher.shutdown().await;
    }
}
