//! An explicit restore identity must never reuse a backup's authorization epoch.
use super::{LEASE_KEY, Status};
use crate::{DbError, error::Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PreparedEvidence {
    version: u32,
    restore_id: Uuid,
}

/// Only the exact historical empty object is the legacy, unkeyed preparation.
fn checked_restore_id(epoch: Uuid, evidence: Value) -> Result<Option<Uuid>> {
    if epoch.is_nil() {
        return Err(DbError::invariant("invalid recovery preparation identity"));
    }
    if evidence.as_object().is_some_and(|e| e.is_empty()) {
        return Ok(None);
    }
    let evidence: PreparedEvidence = serde_json::from_value(evidence)
        .map_err(|_| DbError::invariant("invalid recovery preparation evidence"))?;
    if evidence.version != 1 || evidence.restore_id != epoch {
        return Err(DbError::invariant("invalid recovery preparation evidence"));
    }
    Ok(Some(evidence.restore_id))
}

/// Used within the caller's snapshot; even a historical prepared reference is checked.
pub(crate) async fn checked_prepared_on(
    conn: &mut PgConnection,
    epoch: Uuid,
) -> Result<Option<Uuid>> {
    let (id, evidence): (Uuid, Value) = sqlx::query_as(
        "SELECT id,evidence FROM recovery_admission_audit WHERE epoch=$1 AND action='prepared'",
    )
    .bind(epoch)
    .fetch_optional(conn)
    .await?
    .ok_or_else(|| DbError::invariant("recovery preparation audit is missing"))?;
    if id.is_nil() {
        return Err(DbError::invariant(
            "invalid recovery preparation audit identity",
        ));
    }
    checked_restore_id(epoch, evidence)
}

/// Resume the current held recovery. This cannot identify a new actual restore.
pub async fn prepare(pool: &PgPool) -> Result<Status> {
    run(pool, None).await
}

/// Caller saves one fresh ID per actual restore and reuses it after lost receipts.
pub async fn prepare_for_restore(pool: &PgPool, restore_id: Uuid) -> Result<Status> {
    if restore_id.is_nil() {
        return Err(DbError::invariant("invalid recovery restore identity"));
    }
    run(pool, Some(restore_id)).await
}

async fn run(pool: &PgPool, restore_id: Option<Uuid>) -> Result<Status> {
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
    sqlx::query("SET LOCAL lock_timeout='3s'")
        .execute(&mut *tx)
        .await?;
    let current: Option<Status> = sqlx::query_as(
        "SELECT epoch,held,evidence_hash FROM recovery_admission WHERE singleton FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await?;
    // Keep current evidence stable through validation and the new receipt insert.
    sqlx::query("LOCK TABLE recovery_admission_audit IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    verify_on(&mut tx).await?;
    if let Some(current) = current.as_ref().filter(|s| s.held) {
        let resume = match restore_id {
            None => true,
            Some(id) if id == current.epoch => checked_prepared_on(&mut tx, id).await? == Some(id),
            Some(_) => false,
        };
        if resume {
            let status = current.clone();
            tx.commit().await?;
            conn.close().await?;
            return Ok(status);
        }
    }
    let epoch = restore_id.unwrap_or_else(Uuid::now_v7);
    let used: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM recovery_admission_audit WHERE epoch=$1)")
            .bind(epoch)
            .fetch_one(&mut *tx)
            .await?;
    if used || current.as_ref().is_some_and(|s| s.epoch == epoch) {
        return Err(DbError::invariant(
            "recovery restore identity was already used",
        ));
    }
    let evidence = match restore_id {
        Some(restore_id) => serde_json::to_value(PreparedEvidence {
            version: 1,
            restore_id,
        })?,
        None => serde_json::json!({}),
    };
    sqlx::query("INSERT INTO recovery_admission(singleton,epoch,held) VALUES(true,$1,true) ON CONFLICT(singleton) DO UPDATE SET epoch=$1,held=true,prepared_at=now(),admitted_at=NULL,evidence_hash=NULL")
        .bind(epoch).execute(&mut *tx).await?;
    sqlx::query(
        "INSERT INTO recovery_admission_audit(epoch,action,evidence) VALUES($1,'prepared',$2)",
    )
    .bind(epoch)
    .bind(evidence)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    conn.close().await?;
    Ok(Status {
        epoch,
        held: true,
        evidence_hash: None,
    })
}

/// Old schemas remain read-only verifiable; missing modern tables never default.
pub async fn verify_restore(pool: &PgPool) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    verify_on(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

async fn verify_on(conn: &mut PgConnection) -> Result<()> {
    let migration: Option<bool> =
        sqlx::query_scalar("SELECT success FROM _sqlx_migrations WHERE version=28")
            .fetch_optional(&mut *conn)
            .await?;
    let latest: Option<i64> = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&mut *conn)
        .await?;
    let (state, audit): (bool, bool) = sqlx::query_as("SELECT to_regclass('public.recovery_admission') IS NOT NULL,to_regclass('public.recovery_admission_audit') IS NOT NULL")
        .fetch_one(&mut *conn).await?;
    if migration == Some(false)
        || (migration.is_none() && latest.is_some_and(|version| version >= 28))
        || (state && migration.is_none())
        || state != audit
        || (!state && migration.is_some())
    {
        return Err(DbError::invariant(
            "recovery admission schema is incomplete",
        ));
    }
    if !state {
        return Ok(());
    }
    let valid: bool = sqlx::query_scalar(include_str!("verify_preparation.sql"))
        .fetch_one(&mut *conn)
        .await?;
    if !valid {
        return Err(DbError::invariant("invalid recovery admission audit"));
    }
    let mut after: Option<Uuid> = None;
    loop {
        let rows: Vec<(Uuid, Uuid, Value)> = sqlx::query_as("SELECT id,epoch,evidence FROM recovery_admission_audit WHERE action='prepared' AND ($1::UUID IS NULL OR id>$1) ORDER BY id LIMIT 200")
            .bind(after).fetch_all(&mut *conn).await?;
        if rows.is_empty() {
            break;
        }
        for (id, epoch, evidence) in rows {
            if id.is_nil() {
                return Err(DbError::invariant(
                    "invalid recovery preparation audit identity",
                ));
            }
            checked_restore_id(epoch, evidence)?;
            after = Some(id);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preparation_evidence_accepts_only_exact_legacy_or_matching_versioned_identity() {
        let epoch = Uuid::now_v7();
        assert_eq!(checked_restore_id(epoch, json!({})).unwrap(), None);
        assert_eq!(
            checked_restore_id(epoch, json!({"version":1,"restore_id":epoch})).unwrap(),
            Some(epoch)
        );
        for invalid in [
            Value::Null,
            json!([]),
            json!({"version":1}),
            json!({"version":2,"restore_id":epoch}),
            json!({"version":"1","restore_id":epoch}),
            json!({"version":1,"restore_id":Uuid::now_v7()}),
            json!({"version":1,"restore_id":epoch,"extra":"not-accepted"}),
        ] {
            assert!(checked_restore_id(epoch, invalid).is_err());
        }
        assert!(checked_restore_id(Uuid::nil(), json!({})).is_err());
        assert!(
            checked_restore_id(Uuid::nil(), json!({"version":1,"restore_id":Uuid::nil()})).is_err()
        );
    }
}
