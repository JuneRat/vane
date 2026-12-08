//! PostgreSQL adapter for media integration. Never performs network requests.
use crate::rows::MediaServerRow;
use async_trait::async_trait;
use sqlx::PgPool;
use std::sync::Arc;
use time::OffsetDateTime;
use vane_core::{
    crypto::MasterKey,
    ids::{MediaServerId, TaskId},
};
use vane_media::refresh::{BindingPage, BoundLibrary, MediaRegistry, RegistryError};
pub struct PgMediaRegistry {
    pool: PgPool,
    key: Arc<MasterKey>,
}
impl PgMediaRegistry {
    pub fn new(pool: PgPool, key: Arc<MasterKey>) -> Self {
        Self { pool, key }
    }
}
#[derive(sqlx::FromRow)]
struct BindingRow {
    #[sqlx(flatten)]
    server: MediaServerRow,
    library_id: Option<String>,
}
#[async_trait]
impl MediaRegistry for PgMediaRegistry {
    async fn bindings(
        &self,
        task: TaskId,
        after: Option<MediaServerId>,
    ) -> Result<BindingPage, RegistryError> {
        let mut rows:Vec<BindingRow>=sqlx::query_as("SELECT s.*,b.library_id FROM task_media_servers b JOIN media_servers s ON s.id=b.media_server_id JOIN sync_tasks t ON t.id=b.task_id WHERE b.task_id=$1 AND t.enabled AND t.retired_at IS NULL AND ($2::uuid IS NULL OR s.id>$2) ORDER BY s.id LIMIT 101")
            .bind(task.as_uuid()).bind(after.map(|id|id.as_uuid())).fetch_all(&self.pool).await.map_err(|_|RegistryError)?;
        let next = if rows.len() > 100 {
            rows.pop();
            rows.last()
                .map(|row| MediaServerId::from_uuid(row.server.id))
        } else {
            None
        };
        let mut items = Vec::new();
        for row in rows {
            if !row.server.enabled {
                continue;
            }
            let id = row.server.id;
            let binding = row
                .server
                .into_domain(&self.key)
                .ok()
                .and_then(|server| BoundLibrary::new(server, row.library_id).ok());
            match binding {
                Some(binding) => items.push(binding),
                None => tracing::warn!(server=%id,"invalid media binding skipped"),
            }
        }
        BindingPage::new(items, next)
    }
    async fn current(&self, task: TaskId, binding: &BoundLibrary) -> Result<bool, RegistryError> {
        let row:Option<BindingRow>=sqlx::query_as("SELECT s.*,b.library_id FROM task_media_servers b JOIN media_servers s ON s.id=b.media_server_id JOIN sync_tasks t ON t.id=b.task_id WHERE b.task_id=$1 AND s.id=$2 AND s.enabled AND t.enabled AND t.retired_at IS NULL")
            .bind(task.as_uuid()).bind(binding.server().id().as_uuid()).fetch_optional(&self.pool).await.map_err(|_|RegistryError)?;
        let Some(row) = row else {
            return Ok(false);
        };
        Ok(row.library_id.as_deref() == binding.library()
            && row
                .server
                .into_domain(&self.key)
                .map_err(|_| RegistryError)?
                == *binding.server())
    }
    async fn refreshed(
        &self,
        task: TaskId,
        server: MediaServerId,
        before: OffsetDateTime,
    ) -> Result<(), RegistryError> {
        crate::repos::prewarm::refreshed(&self.pool, task, server.as_uuid(), before)
            .await
            .map_err(|_| RegistryError)
    }
}
