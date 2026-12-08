//! Connect library refresh output to the media application service.
use async_trait::async_trait;
use std::sync::Arc;
use vane_core::{crypto::MasterKey, ids::TaskId};
use vane_media::{http::MediaClient, refresh::LibraryRefresh};
pub struct MediaLibraryNotifier {
    refresh: LibraryRefresh,
}
impl MediaLibraryNotifier {
    pub fn new(pool: sqlx::PgPool, key: Arc<MasterKey>, client: Arc<MediaClient>) -> Self {
        Self {
            refresh: LibraryRefresh::new(
                Arc::new(vane_db::PgMediaRegistry::new(pool, key)),
                client,
            ),
        }
    }
}
#[async_trait]
impl vane_sync::RefreshNotifier for MediaLibraryNotifier {
    async fn refresh(&self, task: TaskId) {
        match self.refresh.refresh(task).await {
            Ok(report) => {
                tracing::debug!(task=%task,requested=report.requested,failed=report.failed,receipt_failed=report.receipt_failed,"media refresh batch finished")
            }
            Err(_) => tracing::warn!(task=%task,"loading media refresh bindings failed"),
        }
    }
}
