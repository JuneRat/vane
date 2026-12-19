//! Persistent recovery / maintenance pause switch and exclusive offline lease.
//! No external I/O here.
use crate::{DbError, error::Result};
use serde::Serialize;
use sqlx::{Connection, PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

mod master_key;
pub use master_key::{bind_master_key, verify_master_key};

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
    pub held: bool,
    #[serde(with = "time::serde::rfc3339::option")]
    pub prepared_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub admitted_at: Option<OffsetDateTime>,
}

pub async fn status(pool: &PgPool) -> Result<Option<Status>> {
    Ok(sqlx::query_as(
        "SELECT held, prepared_at, admitted_at FROM recovery_admission WHERE singleton",
    )
    .fetch_optional(pool)
    .await?)
}

pub async fn allowed(pool: &PgPool) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE((SELECT NOT held FROM recovery_admission WHERE singleton), true)",
    )
    .fetch_one(pool)
    .await?)
}

pub async fn require(pool: &PgPool) -> Result<()> {
    if allowed(pool).await? {
        Ok(())
    } else {
        Err(DbError::RecoveryHeld)
    }
}

/// Offline CLI preparation: refuses to run while any core/all holds the runtime
/// lease, then arms the pause switch so background scheduling stays paused on boot.
pub async fn prepare(pool: &PgPool) -> Result<Status> {
    let mut conn = pool.acquire().await?.detach();
    let result = async {
        let exclusive: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(LEASE_KEY)
            .fetch_one(&mut conn)
            .await?;
        if !exclusive {
            return Err(DbError::invariant(
                "stop all core/all processes before recovery preparation",
            ));
        }
        crate::pool::verify_schema(pool).await?;
        let mut tx = conn.begin().await?;
        sqlx::query("SET LOCAL lock_timeout='3s'")
            .execute(&mut *tx)
            .await?;
        let row: Status = sqlx::query_as(
            "INSERT INTO recovery_admission(singleton, held, prepared_at, admitted_at)
             VALUES(true, true, now(), NULL)
             ON CONFLICT(singleton) DO UPDATE
               SET held = true, prepared_at = now(), admitted_at = NULL
             RETURNING held, prepared_at, admitted_at",
        )
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(row)
    }
    .await;
    let _ = conn.close().await;
    result
}

/// Online maintenance pause toggle invoked by an authenticated administrator.
pub async fn pause(pool: &PgPool) -> Result<Status> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='3s'")
        .execute(&mut *tx)
        .await?;
    let row: Status = sqlx::query_as(
        "INSERT INTO recovery_admission(singleton, held, prepared_at, admitted_at)
         VALUES(true, true, now(), NULL)
         ON CONFLICT(singleton) DO UPDATE
           SET held = true, prepared_at = now(), admitted_at = NULL
         RETURNING held, prepared_at, admitted_at",
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row)
}

/// Resume background scheduling after restore or maintenance:
/// updates local root device/inode bindings if supplied, clears accumulated
/// absence grace (so point-in-time restores never auto-delete), and clears `held`.
pub async fn admit(pool: &PgPool, roots: &[(Uuid, (u64, u64))]) -> Result<Status> {
    use std::collections::BTreeMap;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='3s'")
        .execute(&mut *tx)
        .await?;
    if !roots.is_empty() {
        let mut by_task = BTreeMap::new();
        for &(id, identity) in roots {
            if by_task.insert(id, identity).is_some() {
                return Err(DbError::invariant("duplicate task root entry"));
            }
        }
        let registered = super::sync_tasks::roots_with_identities(&mut tx).await?;
        let mut claimed = BTreeMap::new();
        for owner in &registered {
            let identity = if let Some(&observed) = by_task.get(&owner.id) {
                Some(observed)
            } else {
                owner.identity
            };
            if let Some(identity) = identity
                && claimed
                    .insert(identity, owner.id)
                    .is_some_and(|other| other != owner.id)
            {
                return Err(DbError::invariant(
                    "duplicate local root identity across sync tasks",
                ));
            }
        }
        for owner in registered {
            if let Some(&identity) = by_task.get(&owner.id)
                && owner.identity != Some(identity)
            {
                sqlx::query(
                    "UPDATE sync_tasks SET local_root_dev=$2, local_root_ino=$3, updated_at=now() WHERE id=$1",
                )
                .bind(owner.id)
                .bind(identity.0.to_string())
                .bind(identity.1.to_string())
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    sqlx::query("DELETE FROM library_missing")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE library_subtree_reviews SET state='gap', issue='recovery_reset' WHERE state<>'archived'",
    )
    .execute(&mut *tx)
    .await?;
    let row: Status = sqlx::query_as(
        "INSERT INTO recovery_admission(singleton, held, prepared_at, admitted_at)
         VALUES(true, false, NULL, now())
         ON CONFLICT(singleton) DO UPDATE
           SET held = false, admitted_at = now()
         RETURNING held, prepared_at, admitted_at",
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row)
}
