//! PostgreSQL durable media refresh adapter. Every transaction ends before HTTP.
use crate::rows::MediaServerRow;
use async_trait::async_trait;
use serde::Serialize;
use sqlx::PgPool;
use std::sync::Arc;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::{crypto::MasterKey, ids::TaskId};
use vane_media::refresh::{
    BoundLibrary, RegistryError,
    status::{
        RefreshBlocker, RefreshProgress, RefreshSnapshot, RefreshSnapshotParams, RefreshState,
    },
    work::{RefreshId, RefreshOutcome, RefreshWork, RefreshWorkStore},
};

pub struct PgRefreshStore {
    pool: PgPool,
    key: Arc<MasterKey>,
}
impl PgRefreshStore {
    pub fn new(pool: PgPool, key: Arc<MasterKey>) -> Self {
        Self { pool, key }
    }

    /// Include inactive bindings and bindings without a post-0040 handoff.
    /// This snapshot is read-only, including when a sending marker is stale.
    pub async fn status_page(
        &self,
        task: TaskId,
        after: Option<Uuid>,
    ) -> Result<RefreshStatusPage, RegistryError> {
        let mut rows: Vec<StatusRow> = sqlx::query_as(&format!("SELECT s.*,b.library_id,
            t.enabled AS task_enabled,{ADMITTED} AS recovery_allowed,
            q.generation,q.settled_generation,q.sending_generation,q.sending_at,
            q.first_pending_at,q.due_at,q.retry_at,q.last_result,NOW() AS observed_at
            FROM task_media_servers b JOIN sync_tasks t ON t.id=b.task_id
            JOIN media_servers s ON s.id=b.media_server_id
            LEFT JOIN media_refresh_intents q ON q.task_id=b.task_id AND q.media_server_id=b.media_server_id
            WHERE b.task_id=$1 AND ($2::uuid IS NULL OR s.id>$2) ORDER BY s.id LIMIT 101"))
            .bind(task.as_uuid()).bind(after).fetch_all(&self.pool).await.map_err(|_| RegistryError)?;
        let next = if rows.len() > 100 {
            rows.pop();
            rows.last().map(|row| row.server.id)
        } else {
            None
        };
        let items = rows
            .into_iter()
            .map(|row| row.checked(&self.key))
            .collect::<Result<_, _>>()?;
        Ok(RefreshStatusPage { items, next })
    }
}

#[derive(Serialize)]
pub struct RefreshStatusPage {
    pub items: Vec<RefreshBindingStatus>,
    pub next: Option<Uuid>,
}
#[derive(Serialize)]
pub struct RefreshBindingStatus {
    pub media_server_id: Uuid,
    pub server_name: String,
    pub server_kind: String,
    pub library_id: Option<String>,
    pub blocked_by: Vec<RefreshBlocker>,
    #[serde(flatten)]
    pub progress: RefreshProgress,
}
#[derive(sqlx::FromRow)]
struct StatusRow {
    #[sqlx(flatten)]
    server: MediaServerRow,
    library_id: Option<String>,
    task_enabled: bool,

    recovery_allowed: bool,
    generation: Option<Uuid>,
    settled_generation: Option<Uuid>,
    sending_generation: Option<Uuid>,
    sending_at: Option<OffsetDateTime>,
    first_pending_at: Option<OffsetDateTime>,
    due_at: Option<OffsetDateTime>,
    retry_at: Option<OffsetDateTime>,
    last_result: Option<String>,
    observed_at: OffsetDateTime,
}
impl StatusRow {
    fn checked(self, key: &MasterKey) -> Result<RefreshBindingStatus, RegistryError> {
        let mut blocked_by = Vec::new();
        for (blocked, reason) in [
            (!self.recovery_allowed, RefreshBlocker::RecoveryHeld),
            (!self.task_enabled, RefreshBlocker::TaskDisabled),
            (!self.server.enabled, RefreshBlocker::ServerDisabled),
        ] {
            if blocked {
                blocked_by.push(reason);
            }
        }
        let media_server_id = self.server.id;
        let server_name = self.server.name.clone();
        let server_kind = self.server.server_kind.clone();
        let library_valid = self
            .library_id
            .as_deref()
            .is_none_or(vane_media::control::valid_library_id);
        let library_id = self.library_id.filter(|_| library_valid);
        let configuration_valid = self.server.into_domain(key).is_ok() && library_valid;
        if !configuration_valid {
            blocked_by.push(RefreshBlocker::InvalidConfiguration);
        }
        let mut progress = if let Some(generation) = self.generation {
            RefreshSnapshot::restore(RefreshSnapshotParams {
                generation,
                settled_generation: self.settled_generation,
                sending_generation: self.sending_generation,
                sending_at: self.sending_at,
                first_pending_at: self.first_pending_at.ok_or(RegistryError)?,
                due_at: self.due_at.ok_or(RegistryError)?,
                retry_at: self.retry_at,
                last_result: RefreshState::stored_result(
                    self.last_result.as_deref().ok_or(RegistryError)?,
                )?,
            })?
            .progress(self.observed_at)
        } else {
            RefreshProgress::idle()
        };
        if !blocked_by.is_empty() {
            progress.next_attempt_at = None;
        }
        Ok(RefreshBindingStatus {
            media_server_id,
            server_name,
            server_kind,
            library_id,
            blocked_by,
            progress,
        })
    }
}
#[derive(sqlx::FromRow)]
struct BindingRow {
    #[sqlx(flatten)]
    server: MediaServerRow,
    library_id: Option<String>,
}
impl BindingRow {
    fn checked(self, key: &MasterKey) -> Result<BoundLibrary, RegistryError> {
        BoundLibrary::new(
            self.server.into_domain(key).map_err(|_| RegistryError)?,
            self.library_id,
        )
        .map_err(|_| RegistryError)
    }
}
#[derive(sqlx::FromRow)]
struct WorkRow {
    refresh_id: Uuid,
    generation: Uuid,
    task_id: Uuid,
    #[sqlx(flatten)]
    binding: BindingRow,
}

const ADMITTED: &str = "COALESCE((SELECT NOT held FROM recovery_admission WHERE singleton), true)";
#[async_trait]
impl RefreshWorkStore for PgRefreshStore {
    async fn candidates(
        &self,
        limit: usize,
        excluded: &[RefreshId],
    ) -> Result<Vec<RefreshId>, RegistryError> {
        let excluded: Vec<_> = excluded.iter().map(|id| id.as_uuid()).collect();
        let ids: Vec<Uuid> = sqlx::query_scalar(&format!("SELECT q.id FROM media_refresh_intents q
            JOIN sync_tasks t ON t.id=q.task_id JOIN media_servers s ON s.id=q.media_server_id
            WHERE t.enabled AND s.enabled AND {ADMITTED}
            AND NOT(q.id=ANY($1::uuid[]))
            AND ((q.sending_at<=NOW()-interval '2 minutes') OR (q.sending_generation IS NULL
                AND q.generation IS DISTINCT FROM q.settled_generation AND GREATEST(q.due_at,q.retry_at)<=NOW()
                AND (q.first_pending_at<=NOW()-interval '90 seconds' OR NOT EXISTS (
                    SELECT 1 FROM organizer_sync_requests current_request
                    JOIN organizer_sync_requests sibling ON sibling.execution_id=current_request.execution_id
                    JOIN library_requests pending ON pending.id=sibling.id
                    WHERE current_request.id=q.generation AND pending.task_id=q.task_id
                    AND pending.id<>q.generation AND pending.status IN ('waiting','running')
                    AND (pending.issue IS NULL OR pending.issue='busy')))))
            ORDER BY GREATEST(q.due_at,q.retry_at),q.id LIMIT $2"))
            .bind(excluded).bind(limit.clamp(1,16) as i64).fetch_all(&self.pool).await.map_err(|_| RegistryError)?;
        ids.into_iter().map(RefreshId::new).collect()
    }
    async fn load(&self, id: RefreshId) -> Result<Option<RefreshWork>, RegistryError> {
        let mut tx = self.pool.begin().await.map_err(|_| RegistryError)?;
        // A POST is bounded to 15 seconds. Leave at least two minutes before
        // settling an abandoned marker; never replay its possibly accepted generation.
        sqlx::query(&format!("UPDATE media_refresh_intents SET settled_generation=sending_generation,
            covered_before=GREATEST(covered_before,sending_at),sending_generation=NULL,sending_at=NULL,last_result='unknown'
            WHERE id=$1 AND sending_at<=NOW()-interval '2 minutes' AND {ADMITTED}"))
            .bind(id.as_uuid()).execute(&mut *tx).await.map_err(|_| RegistryError)?;
        let row: Option<WorkRow> = sqlx::query_as(&format!("SELECT q.id AS refresh_id,q.generation,q.task_id,s.*,b.library_id
            FROM media_refresh_intents q JOIN task_media_servers b ON b.task_id=q.task_id AND b.media_server_id=q.media_server_id
            JOIN sync_tasks t ON t.id=q.task_id JOIN media_servers s ON s.id=q.media_server_id
            WHERE q.id=$1 AND q.sending_generation IS NULL AND q.generation IS DISTINCT FROM q.settled_generation
            AND GREATEST(q.due_at,q.retry_at)<=NOW() AND t.enabled AND s.enabled AND {ADMITTED}"))
            .bind(id.as_uuid()).fetch_optional(&mut *tx).await.map_err(|_| RegistryError)?;
        tx.commit().await.map_err(|_| RegistryError)?;
        row.map(|r| {
            RefreshWork::new(
                RefreshId::new(r.refresh_id)?,
                r.generation,
                TaskId::from_uuid(r.task_id),
                r.binding.checked(&self.key)?,
            )
        })
        .transpose()
    }
    async fn start(&self, work: &RefreshWork) -> Result<bool, RegistryError> {
        let mut tx = self.pool.begin().await.map_err(|_| RegistryError)?;
        let row: Option<BindingRow> = sqlx::query_as(&format!(
            "SELECT s.*,b.library_id FROM task_media_servers b
            JOIN sync_tasks t ON t.id=b.task_id JOIN media_servers s ON s.id=b.media_server_id
            WHERE b.task_id=$1 AND b.media_server_id=$2 AND t.enabled AND s.enabled
            AND {ADMITTED} FOR SHARE OF t,b,s"
        ))
        .bind(work.task().as_uuid())
        .bind(work.binding().server().id().as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| RegistryError)?;
        let Some(binding) = row.map(|r| r.checked(&self.key)).transpose()? else {
            return Ok(false);
        };
        if binding.server() != work.binding().server()
            || binding.library() != work.binding().library()
        {
            return Ok(false);
        }
        let claimed = sqlx::query(
            "UPDATE media_refresh_intents SET sending_generation=generation,sending_at=NOW()
            WHERE id=$1 AND generation=$2 AND task_id=$3 AND media_server_id=$4 AND generation IS DISTINCT FROM settled_generation
            AND sending_generation IS NULL AND GREATEST(due_at,retry_at)<=NOW()",
        )
        .bind(work.id().as_uuid())
        .bind(work.generation())
        .bind(work.task().as_uuid())
        .bind(work.binding().server().id().as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(|_| RegistryError)?
        .rows_affected()
            == 1;
        tx.commit().await.map_err(|_| RegistryError)?;
        Ok(claimed)
    }
    async fn defer(&self, work: &RefreshWork) -> Result<(), RegistryError> {
        sqlx::query("UPDATE media_refresh_intents SET retry_at=NOW()+interval '5 minutes',last_result='retry'
            WHERE id=$1 AND generation=$2 AND sending_generation IS NULL AND generation IS DISTINCT FROM settled_generation")
            .bind(work.id().as_uuid()).bind(work.generation()).execute(&self.pool).await.map_err(|_| RegistryError)?;
        Ok(())
    }
    async fn settle(
        &self,
        work: &RefreshWork,
        outcome: RefreshOutcome,
    ) -> Result<bool, RegistryError> {
        let before = match outcome {
            RefreshOutcome::Accepted(before) => Some(before),
            _ => None,
        };
        Ok(sqlx::query("UPDATE media_refresh_intents SET
            settled_generation=CASE WHEN $3='retry' THEN settled_generation ELSE sending_generation END,
            covered_before=CASE WHEN $3='accepted' THEN GREATEST(covered_before,$4)
                WHEN $3='rejected' THEN GREATEST(covered_before,sending_at) ELSE covered_before END,
            sending_generation=NULL,sending_at=NULL,last_result=$3,
            retry_at=CASE WHEN $3='retry' THEN NOW()+interval '5 minutes' ELSE NULL END
            WHERE id=$1 AND sending_generation=$2")
            .bind(work.id().as_uuid()).bind(work.generation()).bind(outcome.as_str()).bind(before)
            .execute(&self.pool).await.map_err(|_| RegistryError)?.rows_affected()==1)
    }
}
