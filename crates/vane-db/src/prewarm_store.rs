//! Short PostgreSQL transactions implement media command and managed-video ports.
use crate::{
    repos::{media_files, prewarm},
    rows::MediaServerRow,
};
use async_trait::async_trait;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;
use vane_core::{
    crypto::MasterKey, entity::SyncTask, enums::AccountStatus, ids::TaskId, strm::PlayRef,
};
use vane_media::{
    prewarm::{
        CommandError, ManagedVideo, ManagedVideoStore, ManualRequest, PrewarmCommandStore,
        PrewarmSnapshot, VideoStoreError,
    },
    refresh::BoundLibrary,
};

pub struct PgPrewarmStore {
    pool: PgPool,
    key: Arc<MasterKey>,
}
impl PgPrewarmStore {
    pub fn new(pool: PgPool, key: Arc<MasterKey>) -> Self {
        Self { pool, key }
    }
}

impl prewarm::Record {
    pub fn snapshot(&self) -> Result<PrewarmSnapshot, CommandError> {
        PrewarmSnapshot::new(
            TaskId::from_uuid(self.task_id),
            self.generation,
            self.policy().map_err(|_| CommandError::InvalidState)?,
            self.progress().map_err(|_| CommandError::InvalidState)?,
            self.manual_requested,
            self.auto_next_at,
        )
    }
}

#[derive(sqlx::FromRow)]
struct BindingRow {
    #[sqlx(flatten)]
    server: MediaServerRow,
    library_id: Option<String>,
}

#[async_trait]
impl PrewarmCommandStore for PgPrewarmStore {
    async fn snapshot(&self, task: TaskId) -> Result<Option<PrewarmSnapshot>, CommandError> {
        prewarm::get(&self.pool, task)
            .await
            .map_err(|_| CommandError::Storage)?
            .map(|r| r.snapshot())
            .transpose()
    }
    async fn enqueue_manual(&self, request: &ManualRequest) -> Result<(), CommandError> {
        let mut tx = self.pool.begin().await.map_err(|_| CommandError::Storage)?;
        let task = request.task();
        // SHARE conflicts with task/account disable and retirement. The enabled
        // binding and server are also locked until the request commits.
        let context: Option<(Uuid, bool, bool)> = sqlx::query_as(
            "SELECT account_id,enabled,retired_at IS NOT NULL FROM sync_tasks WHERE id=$1 FOR SHARE"
        ).bind(task.as_uuid()).fetch_optional(&mut *tx).await.map_err(|_| CommandError::Storage)?;
        let Some((account, enabled, retired)) = context else {
            return Err(CommandError::MissingTask);
        };
        if !enabled || retired {
            return Err(CommandError::DisabledTask);
        }
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM accounts WHERE id=$1 FOR SHARE")
                .bind(account)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|_| CommandError::Storage)?;
        if status.as_deref() != Some(AccountStatus::Active.as_str()) {
            return Err(CommandError::InactiveAccount);
        }
        let mut after = None::<Uuid>;
        loop {
            let rows: Vec<BindingRow> = sqlx::query_as(
                "SELECT s.*,b.library_id FROM media_servers s JOIN task_media_servers b ON b.media_server_id=s.id
                WHERE b.task_id=$1 AND s.enabled AND ($2::uuid IS NULL OR s.id>$2)
                ORDER BY s.id LIMIT 100 FOR SHARE OF s,b"
            ).bind(task.as_uuid()).bind(after).fetch_all(&mut *tx).await.map_err(|_| CommandError::Storage)?;
            if rows.is_empty() {
                return Err(CommandError::NoBinding);
            }
            after = rows.last().map(|row| row.server.id);
            if rows.into_iter().any(|row| {
                row.server
                    .into_domain(&self.key)
                    .ok()
                    .and_then(|server| BoundLibrary::new(server, row.library_id).ok())
                    .is_some()
            }) {
                break;
            }
        }
        let current: Option<prewarm::Record> = sqlx::query_as(&format!(
            "SELECT {} FROM task_prewarm WHERE task_id=$1 FOR UPDATE",
            prewarm::COLUMNS
        ))
        .bind(task.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| CommandError::Storage)?;
        let current = current.map(|r| r.snapshot()).transpose()?;
        if current.as_ref() != request.expected() {
            return Err(CommandError::Changed);
        }
        let cursor =
            serde_json::to_value(request.cursor()).map_err(|_| CommandError::InvalidState)?;
        let changed = sqlx::query(
            "INSERT INTO task_prewarm (task_id,manual_requested,next_run_at,state)
            VALUES ($1,TRUE,GREATEST(clock_timestamp(),$2),$3) ON CONFLICT (task_id) DO UPDATE SET
            manual_requested=TRUE,next_run_at=GREATEST(clock_timestamp(),$2),generation=uuidv7(),state=$3,updated_at=NOW()
            WHERE task_prewarm.generation=$4"
        ).bind(task.as_uuid()).bind(request.not_before()).bind(cursor)
            .bind(request.expected().map(PrewarmSnapshot::generation)).execute(&mut *tx).await.map_err(|_| CommandError::Storage)?.rows_affected();
        if changed != 1 {
            return Err(CommandError::Changed);
        }
        tx.commit().await.map_err(|_| CommandError::Storage)?;
        Ok(())
    }
}

#[async_trait]
impl ManagedVideoStore for PgPrewarmStore {
    async fn at_path(
        &self,
        task: &SyncTask,
        path: &str,
    ) -> Result<Vec<ManagedVideo>, VideoStoreError> {
        Ok(media_files::find_by_local_path(&self.pool, task.id(), path)
            .await
            .map_err(|_| VideoStoreError)?
            .iter()
            .filter_map(|file| ManagedVideo::for_task(task, file))
            .collect())
    }
    async fn by_ref(
        &self,
        task: &SyncTask,
        reference: &PlayRef,
    ) -> Result<Vec<ManagedVideo>, VideoStoreError> {
        Ok(
            media_files::find_by_play_key(&self.pool, task.id(), &reference.play_key)
                .await
                .map_err(|_| VideoStoreError)?
                .iter()
                .filter_map(|file| ManagedVideo::for_task(task, file))
                .filter(|video| video.matches_ref(reference))
                .collect(),
        )
    }
    async fn current(
        &self,
        task: &SyncTask,
        video: &ManagedVideo,
    ) -> Result<bool, VideoStoreError> {
        Ok(media_files::get(&self.pool, video.id())
            .await
            .map_err(|_| VideoStoreError)?
            .and_then(|file| ManagedVideo::for_task(task, &file))
            .as_ref()
            == Some(video))
    }
}
