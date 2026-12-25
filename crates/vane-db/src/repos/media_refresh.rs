//! Atomic library-to-media handoff. No network calls and no prewarm prerequisite.
use crate::{DbError, error::Result};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vane_core::ids::TaskId;

/// Compose with the run/file completion transaction. Reusing the same source
/// generation is a no-op; a new generation during POST remains pending.
pub async fn enqueue_on(conn: &mut PgConnection, task: TaskId, generation: Uuid) -> Result<()> {
    if generation.is_nil() {
        return Err(DbError::invariant("invalid refresh generation"));
    }
    sqlx::query("INSERT INTO media_refresh_intents AS q (task_id,media_server_id,generation,due_at)
        SELECT b.task_id,b.media_server_id,$2,NOW()+
            CASE WHEN EXISTS(SELECT 1 FROM library_requests WHERE id=$2 AND task_id=$1 AND source='organizer')
              OR EXISTS(SELECT 1 FROM prewarm_targets p
                WHERE p.task_id=b.task_id AND p.media_server_id=b.media_server_id
                  AND p.source_version IS NOT NULL AND p.ready_at IS NULL AND isfinite(p.next_attempt_at))
            THEN interval '5 seconds' ELSE interval '45 seconds' END
        FROM task_media_servers b JOIN sync_tasks t ON t.id=b.task_id
        WHERE b.task_id=$1 AND t.enabled
        ORDER BY b.media_server_id
        ON CONFLICT (task_id,media_server_id) DO UPDATE SET generation=EXCLUDED.generation,
        first_pending_at=CASE WHEN q.generation=q.settled_generation OR q.generation=q.sending_generation THEN NOW() ELSE q.first_pending_at END,
        due_at=CASE WHEN q.generation=q.settled_generation OR q.generation=q.sending_generation THEN EXCLUDED.due_at
            ELSE LEAST(EXCLUDED.due_at,q.first_pending_at+interval '90 seconds') END
        WHERE q.generation<>EXCLUDED.generation")
        .bind(task.as_uuid()).bind(generation).execute(conn).await?;
    Ok(())
}

/// Explicit refresh only for the confirmed, current single-library binding.
/// Coalesce with pending work and never replay an in-flight or unknown POST.
pub async fn enqueue_bound(
    pool: &PgPool,
    task: TaskId,
    server: vane_core::ids::MediaServerId,
    library: &str,
) -> Result<bool> {
    let changed=sqlx::query("INSERT INTO media_refresh_intents AS q (task_id,media_server_id,generation,due_at)
        SELECT b.task_id,b.media_server_id,$4,NOW()
        FROM task_media_servers b JOIN sync_tasks t ON t.id=b.task_id JOIN media_servers s ON s.id=b.media_server_id
        WHERE b.task_id=$1 AND b.media_server_id=$2 AND b.library_id=$3 AND t.enabled AND s.enabled
        FOR SHARE OF b,t,s
        ON CONFLICT (task_id,media_server_id) DO UPDATE SET generation=EXCLUDED.generation,
            first_pending_at=NOW(),due_at=NOW(),retry_at=NULL
        WHERE q.generation=q.settled_generation AND q.sending_generation IS NULL
            AND q.last_result IS DISTINCT FROM 'unknown'")
        .bind(task.as_uuid()).bind(server.as_uuid()).bind(library).bind(Uuid::now_v7()).execute(pool).await?;
    Ok(changed.rows_affected() == 1)
}

/// Automatic prewarm queues durable refresh intents. Only waiting targets
/// newer than the last accepted/unknown dispatch need a new refresh; a failed
/// receipt cannot cause the already sent POST to be replayed.
pub async fn enqueue_waiting(pool: &PgPool, task: TaskId) -> Result<()> {
    let generation = Uuid::now_v7();
    sqlx::query("INSERT INTO media_refresh_intents AS q (task_id,media_server_id,generation,due_at)
        SELECT b.task_id,b.media_server_id,$2,NOW()
        FROM task_media_servers b JOIN sync_tasks t ON t.id=b.task_id
        JOIN media_servers s ON s.id=b.media_server_id
        LEFT JOIN media_refresh_intents old ON old.task_id=b.task_id AND old.media_server_id=b.media_server_id
        WHERE b.task_id=$1 AND t.enabled AND s.enabled
        AND (old.id IS NULL OR (old.generation=old.settled_generation AND old.sending_generation IS NULL))
        AND EXISTS (SELECT 1 FROM prewarm_targets p WHERE p.task_id=b.task_id AND p.media_server_id=b.media_server_id
            AND p.ready_at IS NULL AND (old.covered_before IS NULL OR p.created_at>old.covered_before))
        ORDER BY b.media_server_id
        ON CONFLICT (task_id,media_server_id) DO UPDATE SET generation=EXCLUDED.generation,
            first_pending_at=NOW(),due_at=NOW()
        WHERE q.generation=q.settled_generation AND q.sending_generation IS NULL
        AND EXISTS (SELECT 1 FROM prewarm_targets p WHERE p.task_id=q.task_id AND p.media_server_id=q.media_server_id
            AND p.ready_at IS NULL AND (q.covered_before IS NULL OR p.created_at>q.covered_before))")
        .bind(task.as_uuid()).bind(generation).execute(pool).await?;
    Ok(())
}

/// Distinct task keys awaiting dispatch, matching the existing console field.
pub async fn pending_count(pool: &PgPool) -> Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT count(DISTINCT task_id) FROM media_refresh_intents
        WHERE generation IS DISTINCT FROM settled_generation AND sending_generation IS NULL",
    )
    .fetch_one(pool)
    .await?)
}
/// Advisory only. Recheck eligibility on wake, including after clock changes.
pub async fn next_delay(
    pool: &sqlx::PgPool,
) -> std::result::Result<std::time::Duration, crate::DbError> {
    let seconds: i64 = sqlx::query_scalar(
        "SELECT least(60,greatest(0,ceil(extract(epoch FROM (coalesce((
            SELECT min(CASE WHEN q.sending_at IS NOT NULL THEN q.sending_at+interval '2 minutes'
                ELSE greatest(q.due_at,q.retry_at) END)
            FROM media_refresh_intents q JOIN sync_tasks t ON t.id=q.task_id
            JOIN media_servers s ON s.id=q.media_server_id
            WHERE t.enabled AND s.enabled AND (q.sending_generation IS NOT NULL
                OR q.generation IS DISTINCT FROM q.settled_generation)
        ), now()+interval '60 seconds')-now())))))::bigint",
    )
    .fetch_one(pool)
    .await?;
    Ok(std::time::Duration::from_secs(seconds as u64))
}
