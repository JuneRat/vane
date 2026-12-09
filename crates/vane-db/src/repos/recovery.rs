//! Persistent recovery latch and maintenance exclusion. No external I/O here.
use crate::{DbError, error::Result};
use serde::Serialize;
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

// Separate from the bounded business-lock lanes. Every core holds a shared
// session lease; offline preparation takes the exclusive form of this key.
const LEASE_KEY: i64 = 0x0b56_414e_4552_4543;

pub struct RuntimeLease(PgConnection);
impl RuntimeLease {
    pub async fn acquire(pool: &PgPool) -> Result<Self> {
        let mut conn = pool.acquire().await?.detach();
        let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock_shared($1)")
            .bind(LEASE_KEY)
            .fetch_one(&mut conn)
            .await?;
        if !held {
            return Err(DbError::invariant("recovery maintenance is in progress"));
        }
        Ok(Self(conn))
    }
    pub async fn close(self) -> Result<()> {
        Ok(self.0.close().await?)
    }
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Status {
    pub epoch: Uuid,
    pub held: bool,
    pub evidence_hash: Option<String>,
}
pub async fn status(pool: &PgPool) -> Result<Option<Status>> {
    Ok(
        sqlx::query_as("SELECT epoch,held,evidence_hash FROM recovery_admission WHERE singleton")
            .fetch_optional(pool)
            .await?,
    )
}
pub async fn allowed(pool: &PgPool) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT COALESCE((SELECT NOT held FROM recovery_admission WHERE singleton),NOT EXISTS(SELECT 1 FROM recovery_admission_audit))")
        .fetch_one(pool).await?)
}
pub async fn require(pool: &PgPool) -> Result<()> {
    if allowed(pool).await? {
        Ok(())
    } else {
        Err(DbError::RecoveryHeld)
    }
}

/// Idempotent while held. Must run after pg_restore/migrate, before any core.
pub async fn prepare(pool: &PgPool) -> Result<Status> {
    let mut conn = pool.acquire().await?.detach();
    let exclusive: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(LEASE_KEY)
        .fetch_one(&mut conn)
        .await?;
    if !exclusive {
        return Err(DbError::invariant(
            "stop all core/all processes before recovery preparation",
        ));
    }
    let mut tx = conn.begin().await?;
    let epoch = Uuid::now_v7();
    let changed = sqlx::query("INSERT INTO recovery_admission(singleton,epoch,held) VALUES(true,$1,true) ON CONFLICT(singleton) DO UPDATE SET epoch=$1,held=true,prepared_at=now(),admitted_at=NULL,evidence_hash=NULL WHERE NOT recovery_admission.held")
        .bind(epoch).execute(&mut *tx).await?.rows_affected();
    if changed > 0 {
        sqlx::query("INSERT INTO recovery_admission_audit(epoch,action) VALUES($1,'prepared')")
            .bind(epoch)
            .execute(&mut *tx)
            .await?;
    }
    let status =
        sqlx::query_as("SELECT epoch,held,evidence_hash FROM recovery_admission WHERE singleton")
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    conn.close().await?;
    Ok(status)
}

/// One bounded configuration snapshot; large file/run tables contribute only
/// blocker counts. Ciphertexts/credentials never leave the database here.
pub async fn snapshot(conn: &mut PgConnection) -> Result<serde_json::Value> {
    let size: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM sync_tasks)+(SELECT count(*) FROM organizer_rules)+(SELECT count(*) FROM media_servers)+(SELECT count(*) FROM accounts)+(SELECT count(*) FROM task_media_servers)")
        .fetch_one(&mut *conn).await?;
    if size > 4096 {
        return Err(DbError::invariant(
            "recovery configuration exceeds review budget",
        ));
    }
    Ok(sqlx::query_scalar(include_str!("recovery_snapshot.sql"))
        .fetch_one(conn)
        .await?)
}

/// Short commit fence: no network or filesystem observation inside this tx.
pub async fn admit(
    pool: &PgPool,
    epoch: Uuid,
    expected: &serde_json::Value,
    hash: &str,
    evidence: &serde_json::Value,
) -> Result<()> {
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(DbError::invariant("invalid recovery evidence hash"));
    }
    if evidence.get("version").and_then(serde_json::Value::as_u64) != Some(1)
        || evidence.get("hash").and_then(serde_json::Value::as_str) != Some(hash)
        || expected
            .get("blockers")
            .and_then(serde_json::Value::as_object)
            .is_none_or(|items| items.values().any(|n| n.as_u64() != Some(0)))
    {
        return Err(DbError::invariant("recovery evidence is incomplete"));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='3s'")
        .execute(&mut *tx)
        .await?;
    let current: Option<Status> = sqlx::query_as(
        "SELECT epoch,held,evidence_hash FROM recovery_admission WHERE singleton FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current) = current.filter(|s| s.epoch == epoch && s.held) else {
        return Err(DbError::invariant("recovery epoch changed"));
    };
    // Block concurrent management changes only during the final DB comparison.
    sqlx::query("LOCK TABLE sync_tasks,organizer_rules,media_servers,accounts,account_115_identities,task_media_servers,sync_runs,library_requests,organizer_executions,organizer_execution_dispositions,media_files,pending_deletes,task_prewarm,prewarm_targets,library_missing,library_intent_dispositions,credential_recovery_authorizations IN SHARE MODE")
        .execute(&mut *tx).await?;
    if snapshot(&mut tx).await? != *expected {
        return Err(DbError::invariant("recovery facts changed"));
    }
    // Historical observations remain audit facts. Their accumulated absence
    // progress cannot authorize deletion after a point-in-time restore.
    let missing = sqlx::query("DELETE FROM library_missing")
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let legacy = sqlx::query("UPDATE media_files SET missing_scans=0,last_missing_run_seq=0,row_version=row_version+1 WHERE missing_scans<>0 OR last_missing_run_seq<>0")
        .execute(&mut *tx).await?.rows_affected();
    let mut evidence = evidence.clone();
    evidence["reset_library_missing"] = serde_json::json!(missing);
    evidence["reset_legacy_missing"] = serde_json::json!(legacy);
    sqlx::query("UPDATE recovery_admission SET held=false,admitted_at=now(),evidence_hash=$2 WHERE epoch=$1")
        .bind(current.epoch).bind(hash).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO recovery_admission_audit(epoch,action,evidence) VALUES($1,'admitted',$2)",
    )
    .bind(epoch)
    .bind(&evidence)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Backups without this migration remain read-only verifiable.
pub async fn verify_restore(pool: &PgPool) -> Result<()> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.recovery_admission') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if !exists {
        return Ok(());
    }
    let valid: bool = sqlx::query_scalar("SELECT NOT EXISTS(SELECT 1 FROM recovery_admission r WHERE NOT EXISTS(SELECT 1 FROM recovery_admission_audit a WHERE a.epoch=r.epoch AND a.action='prepared') OR (NOT r.held AND NOT EXISTS(SELECT 1 FROM recovery_admission_audit a WHERE a.epoch=r.epoch AND a.action='admitted' AND a.evidence->>'hash'=r.evidence_hash AND a.evidence->>'version'='1'))) AND (EXISTS(SELECT 1 FROM recovery_admission) OR NOT EXISTS(SELECT 1 FROM recovery_admission_audit))")
        .fetch_one(pool).await?;
    if !valid {
        return Err(DbError::invariant("invalid recovery admission audit"));
    }
    Ok(())
}
