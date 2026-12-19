//! Persistent recovery latch and maintenance exclusion. No external I/O here.
use crate::{DbError, error::Result};
use serde::Serialize;
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

mod master_key;
mod preparation;
pub use master_key::{bind_master_key, verify_master_key};
pub(crate) use preparation::checked_prepared_on;
pub use preparation::{prepare, prepare_for_restore, verify_restore};

// Separate from the bounded business-lock lanes. Every core holds a shared
// session lease; offline preparation takes the exclusive form of this key.
const LEASE_KEY: i64 = 0x0b56_414e_4552_4543;

pub(crate) async fn try_runtime_lease(conn: &mut PgConnection) -> sqlx::Result<bool> {
    sqlx::query_scalar("SELECT pg_try_advisory_lock_shared($1)")
        .bind(LEASE_KEY)
        .fetch_one(conn)
        .await
}

pub struct RuntimeLease(PgConnection);
impl RuntimeLease {
    pub async fn acquire(pool: &PgPool) -> Result<Self> {
        let mut conn = pool.acquire().await?.detach();
        if !try_runtime_lease(&mut conn).await? {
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
    sqlx::query("LOCK TABLE recovery_admission_audit IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    checked_prepared_on(&mut tx, epoch).await?;
    // Block concurrent management changes only during the final DB comparison.
    sqlx::query("LOCK TABLE sync_tasks,organizer_rules,media_servers,accounts,account_115_identities,task_media_servers,sync_runs,library_requests,organizer_executions,organizer_execution_dispositions,media_files,pending_deletes,task_prewarm,prewarm_targets,library_missing,library_cleanup_observations,library_subtree_reviews,library_subtree_members,library_intent_dispositions,credential_recovery_authorizations,credential_recovery_preparations,credential_recovery_archive_attempts,credential_recovery_completions IN SHARE MODE")
        .execute(&mut *tx).await?;
    super::credential_recovery_dispositions::verify_on(&mut tx).await?;
    if snapshot(&mut tx).await? != *expected {
        return Err(DbError::invariant("recovery facts changed"));
    }
    // Only an explicitly confirmed review may bind legacy rows or accept a
    // remount. The task rows, including their old evidence, are snapshot-fenced.
    if let Some(roots) = evidence.get("roots") {
        admit_roots(&mut tx, roots).await?;
    }
    // Historical observations remain audit facts. Their accumulated absence
    // progress cannot authorize deletion after a point-in-time restore.
    let missing = sqlx::query("DELETE FROM library_missing")
        .execute(&mut *tx)
        .await?
        .rows_affected();
    let subtrees=sqlx::query("UPDATE library_subtree_reviews SET state='gap',issue='recovery_reset' WHERE state<>'archived'")
        .execute(&mut *tx).await?.rows_affected();

    let mut evidence = evidence.clone();
    evidence["reset_subtree_reviews"] = serde_json::json!(subtrees);
    evidence["reset_library_missing"] = serde_json::json!(missing);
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

async fn admit_roots(conn: &mut PgConnection, evidence: &serde_json::Value) -> Result<()> {
    use super::sync_tasks;
    use std::collections::BTreeMap;
    let invalid = || DbError::invariant("invalid local root admission evidence");
    let mut confirmed = BTreeMap::new();
    for entry in evidence.as_array().ok_or_else(invalid)? {
        if entry.get("credential_directory").is_some() {
            continue;
        }
        let id: Uuid = serde_json::from_value(entry["task"].clone())?;
        let identity =
            sync_tasks::decode_identity(entry["device"].as_str(), entry["inode"].as_str())?
                .ok_or_else(invalid)?;
        if confirmed.insert(id, identity).is_some() {
            return Err(invalid());
        }
    }
    let registered = sync_tasks::roots_with_identities(conn).await?;
    let mut claimed = BTreeMap::new();
    for owner in &registered {
        if let Some(identity) = owner.identity
            && claimed.insert(identity, owner.id).is_some()
        {
            return Err(invalid());
        }
    }
    for owner in registered {
        if owner.retired && owner.identity.is_some() {
            continue;
        }
        let identity = confirmed.remove(&owner.id).ok_or_else(invalid)?;
        if claimed
            .insert(identity, owner.id)
            .is_some_and(|other| other != owner.id)
        {
            return Err(invalid());
        }
        if owner.identity != Some(identity) {
            sqlx::query("UPDATE sync_tasks SET local_root_dev=$2, local_root_ino=$3, updated_at=now() WHERE id=$1")
                .bind(owner.id).bind(identity.0.to_string()).bind(identity.1.to_string()).execute(&mut *conn).await?;
        }
    }
    if !confirmed.is_empty() {
        return Err(invalid());
    }
    Ok(())
}
