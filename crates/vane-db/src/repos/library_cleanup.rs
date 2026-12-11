//! Durable qualification shared by FULL and directory cleanup adapters.
use crate::{DbError, error::Result};
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::ids::MediaFileId;
use vane_library::cleanup::Snapshot;

#[derive(Debug, FromRow)]
pub struct Observation {
    pub run_id: Uuid,
    snapshot: serde_json::Value,
    pub directory_id: Option<String>,
    pub completed_at: Option<OffsetDateTime>,
}
impl Observation {
    pub fn snapshot(&self) -> Result<Snapshot> {
        let snapshot: Snapshot = serde_json::from_value(self.snapshot.clone())?;
        snapshot
            .validate(self.directory_id.as_deref())
            .map_err(|_| DbError::invariant("invalid cleanup snapshot"))?;
        Ok(snapshot)
    }
}
pub async fn get(pool: &PgPool, run: Uuid) -> Result<Option<Observation>> {
    let row: Option<Observation> =
        sqlx::query_as("SELECT * FROM library_cleanup_observations WHERE run_id=$1")
            .bind(run)
            .fetch_optional(pool)
            .await?;
    if let Some(row) = &row {
        row.snapshot()?;
    }
    Ok(row)
}
pub async fn begin(pool: &PgPool, run: Uuid, snapshot: &Snapshot) -> Result<()> {
    snapshot
        .validate(None)
        .map_err(|_| DbError::invariant("invalid cleanup snapshot"))?;
    sqlx::query("INSERT INTO library_cleanup_observations(run_id,snapshot) VALUES($1,$2) ON CONFLICT DO NOTHING")
        .bind(run).bind(serde_json::to_value(snapshot)?).execute(pool).await?;
    let saved = get(pool, run)
        .await?
        .ok_or_else(|| DbError::invariant("cleanup observation missing"))?;
    if saved.snapshot()? != *snapshot {
        return Err(DbError::invariant("cleanup binding changed"));
    }
    Ok(())
}
pub async fn complete(pool: &PgPool, run: Uuid, directory: &str, at: OffsetDateTime) -> Result<()> {
    let saved = get(pool, run)
        .await?
        .ok_or_else(|| DbError::invariant("cleanup observation missing"))?;
    saved
        .snapshot()?
        .validate(Some(directory))
        .map_err(|_| DbError::invariant("invalid cleanup directory"))?;
    if saved
        .directory_id
        .as_deref()
        .is_some_and(|id| id != directory)
    {
        return Err(DbError::invariant("cleanup directory identity changed"));
    }
    sqlx::query("UPDATE library_cleanup_observations SET directory_id=$2,completed_at=COALESCE(completed_at,$3) WHERE run_id=$1")
        .bind(run).bind(directory).bind(at).execute(pool).await?;
    Ok(())
}

/// Same run is idempotent. A new binding or newer positive starts new grace.
pub async fn missing(
    pool: &PgPool,
    run: Uuid,
    file: MediaFileId,
    seq: u64,
    version: u64,
) -> Result<Option<(i32, OffsetDateTime)>> {
    let saved = get(pool, run)
        .await?
        .ok_or_else(|| DbError::invariant("cleanup observation missing"))?;
    let snapshot = saved.snapshot()?;
    let Some(row) = super::media_files::get(pool, file).await? else {
        return Ok(None);
    };
    if row.task_id().as_uuid() != snapshot.binding().task_id
        || row.account_id().as_uuid() != snapshot.binding().account_id
        || (!snapshot.contains(row.remote_rel_path())
            && (snapshot.scope() != vane_library::Scope::Directory
                || super::library_subtrees::observed_root(pool, run, &row)
                    .await?
                    .is_none()))
    {
        return Ok(None);
    }
    sqlx::query_as("INSERT INTO library_missing(media_file_id,binding_generation,first_missing_at,last_observation_id,observations)
        SELECT f.id,$2,o.completed_at,$3,1 FROM media_files f JOIN library_cleanup_observations o ON o.run_id=$3 JOIN sync_runs r ON r.id=o.run_id
        WHERE f.id=$1 AND f.task_id=$6 AND f.row_version=$4 AND f.last_seen_run_seq<$5 AND NOT f.delete_protected AND o.completed_at IS NOT NULL AND r.run_seq=$5 AND r.task_id=$6
        ON CONFLICT(media_file_id) DO UPDATE SET
        binding_generation=EXCLUDED.binding_generation,
        first_missing_at=CASE WHEN library_missing.binding_generation<>EXCLUDED.binding_generation OR (SELECT snapshot->'binding' FROM library_cleanup_observations WHERE run_id=library_missing.last_observation_id) IS DISTINCT FROM (SELECT snapshot->'binding' FROM library_cleanup_observations WHERE run_id=EXCLUDED.last_observation_id) OR (SELECT last_seen_at FROM media_files WHERE id=$1)>=library_missing.first_missing_at THEN EXCLUDED.first_missing_at ELSE library_missing.first_missing_at END,
        observations=CASE WHEN library_missing.binding_generation<>EXCLUDED.binding_generation OR (SELECT snapshot->'binding' FROM library_cleanup_observations WHERE run_id=library_missing.last_observation_id) IS DISTINCT FROM (SELECT snapshot->'binding' FROM library_cleanup_observations WHERE run_id=EXCLUDED.last_observation_id) OR (SELECT last_seen_at FROM media_files WHERE id=$1)>=library_missing.first_missing_at THEN 1 WHEN library_missing.last_observation_id=EXCLUDED.last_observation_id THEN library_missing.observations ELSE library_missing.observations+1 END,
        last_observation_id=EXCLUDED.last_observation_id RETURNING observations,first_missing_at")
        .bind(file.as_uuid()).bind(snapshot.binding().generation).bind(run)
        .bind(i64::try_from(version).map_err(|_| DbError::invariant("version overflow"))?)
        .bind(i64::try_from(seq).map_err(|_| DbError::invariant("sequence overflow"))?)
        .bind(snapshot.binding().task_id).fetch_optional(pool).await.map_err(Into::into)
}

/// Recovery or positive observations remove grace, including frozen entries.
pub async fn qualified(pool: &PgPool, run: Uuid, file: MediaFileId, minimum: u32) -> Result<bool> {
    let progress: Option<(i32, OffsetDateTime)> = sqlx::query_as("SELECT m.observations,m.first_missing_at FROM library_missing m JOIN library_cleanup_observations c ON c.run_id=m.last_observation_id WHERE m.media_file_id=$1 AND c.run_id=$2 AND c.completed_at IS NOT NULL AND (c.snapshot->'binding'->>'generation')::bigint=m.binding_generation")
        .bind(file.as_uuid()).bind(run).fetch_optional(pool).await?;
    Ok(progress.is_some_and(|(count, first)| {
        vane_library::cleanup::grace_ready(
            u32::try_from(count).unwrap_or(0),
            first.unix_timestamp(),
            OffsetDateTime::now_utc().unix_timestamp(),
            minimum,
        )
    }))
}

#[derive(FromRow)]
struct Restored {
    run_id: Uuid,
    snapshot: serde_json::Value,
    directory_id: Option<String>,
    completed_at: Option<OffsetDateTime>,
    task_id: Uuid,
    scope_kind: String,
    scope_path: Option<String>,
    requested_target_id: Option<String>,
    mode: String,
    started_at: OffsetDateTime,
    target: Option<serde_json::Value>,
    observed_at: Option<OffsetDateTime>,
}

/// Validate saved scope without querying the cloud or rewriting historical rows.
pub async fn verify_restore(pool: &PgPool) -> Result<usize> {
    let (exists, applied, invalid): (bool, bool, bool) = sqlx::query_as("SELECT to_regclass('public.library_cleanup_observations') IS NOT NULL,EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version=39 AND success),EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version=39 AND NOT success) OR (EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version>39) AND NOT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version=39 AND success))")
        .fetch_one(pool).await?;
    if exists != applied || invalid {
        return Err(DbError::invariant(
            "cleanup observation schema is incomplete",
        ));
    }
    if !exists {
        return Ok(0);
    }
    let mut after = None;
    let mut count = 0;
    loop {
        let rows: Vec<Restored> = sqlx::query_as("SELECT c.run_id,c.snapshot,c.directory_id,c.completed_at,r.task_id,r.scope_kind,r.scope_path,r.requested_target_id,r.mode,r.started_at,q.target,o.completed_at AS observed_at FROM library_cleanup_observations c JOIN sync_runs r ON r.id=c.run_id LEFT JOIN library_requests q ON q.id=c.run_id LEFT JOIN library_observations o ON o.request_id=c.run_id WHERE ($1::uuid IS NULL OR c.run_id>$1) ORDER BY c.run_id LIMIT 100")
            .bind(after).fetch_all(pool).await?;
        if rows.is_empty() {
            break;
        }
        for Restored {
            run_id: id,
            snapshot: value,
            directory_id: directory,
            completed_at: at,
            task_id: task,
            scope_kind: scope,
            scope_path: path,
            requested_target_id,
            mode,
            started_at,
            target,
            observed_at,
        } in rows
        {
            let snapshot: Snapshot = serde_json::from_value(value)?;
            snapshot
                .validate(directory.as_deref())
                .map_err(|_| DbError::invariant("invalid cleanup recovery snapshot"))?;
            if snapshot.binding().task_id != task
                || serde_json::to_value(snapshot.scope())? != scope
                || path.as_deref() != Some(snapshot.path())
                || (at.is_some() && directory.is_none())
                || at.is_some_and(|at| at < started_at)
                || (snapshot.scope() == vane_library::Scope::Subtree && mode != "FULL")
                || (snapshot.scope() == vane_library::Scope::Directory
                    && (directory != requested_target_id || at != observed_at))
            {
                return Err(DbError::invariant(
                    "cleanup observation recovery scope mismatch",
                ));
            }
            if snapshot.scope() == vane_library::Scope::Directory {
                let target: vane_library::Target = serde_json::from_value(
                    target.ok_or_else(|| DbError::invariant("cleanup original request missing"))?,
                )?;
                target
                    .validate_scope(vane_library::Scope::Directory)
                    .map_err(|_| DbError::invariant("invalid cleanup original target"))?;
                if target.binding != *snapshot.binding()
                    || target.relative_path != snapshot.path()
                    || Some(target.directory_id) != directory
                {
                    return Err(DbError::invariant("cleanup original target mismatch"));
                }
            }
            after = Some(id);
            count += 1;
        }
    }
    let invalid: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library_missing m JOIN library_cleanup_observations c ON c.run_id=m.last_observation_id JOIN media_files f ON f.id=m.media_file_id WHERE c.completed_at IS NULL OR c.snapshot->'binding'->>'task_id'<>f.task_id::text OR (c.snapshot->'binding'->>'generation')::bigint<>m.binding_generation)")
        .fetch_one(pool).await?;
    if invalid {
        return Err(DbError::invariant("cleanup grace recovery mismatch"));
    }
    Ok(count)
}
