//! Claim outstanding operator conditions using short, autocommitted statements.
//! The claim deadline fences the acknowledgment against a later claim.
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::enums::{AccountStatus, PendingDeleteResolution};

use crate::error::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    RefreshExpiring,
    ReauthRequired,
    PendingDeletes,
}

impl AlertKind {
    pub const ALL: [Self; 3] = [
        Self::RefreshExpiring,
        Self::ReauthRequired,
        Self::PendingDeletes,
    ];

    fn column(self) -> &'static str {
        match self {
            Self::RefreshExpiring => "expiry_alert_after",
            Self::ReauthRequired => "reauth_alert_after",
            Self::PendingDeletes => "pending_alert_after",
        }
    }
}

#[derive(Debug, sqlx::FromRow)]
pub struct Claim {
    pub id: Uuid,
    pub name: String,
    pub expires_at: Option<OffsetDateTime>,
    pub pending_count: Option<i64>,
    pub claimed_until: OffsetDateTime,
}

/// Claim one eligible entity. Other workers skip the locked row. A failed
/// delivery or a crashed worker becomes eligible again after fifteen minutes.
pub async fn claim(pool: &PgPool, kind: AlertKind) -> Result<Option<Claim>> {
    if kind == AlertKind::PendingDeletes {
        return Ok(sqlx::query_as(
            "WITH candidate AS (
               SELECT t.id, p.count FROM sync_tasks t
               JOIN (SELECT task_id, count(*) AS count FROM pending_deletes
                     WHERE resolution = $1 GROUP BY task_id) p ON p.task_id = t.id
               WHERE t.pending_alert_after IS NULL OR t.pending_alert_after <= now()
               ORDER BY t.pending_alert_after NULLS FIRST, t.id LIMIT 1 FOR UPDATE OF t SKIP LOCKED
             )
             UPDATE sync_tasks t SET pending_alert_after = now() + interval '15 minutes'
             FROM candidate c WHERE t.id = c.id
             RETURNING t.id, t.name, NULL::timestamptz AS expires_at, c.count AS pending_count,
                       t.pending_alert_after AS claimed_until",
        )
        .bind(PendingDeleteResolution::Pending.as_str())
        .fetch_optional(pool)
        .await?);
    }
    let col = kind.column();
    let (status, expiry) = match kind {
        AlertKind::RefreshExpiring => (
            AccountStatus::Active,
            "AND refresh_token_expires_at > now() AND refresh_token_expires_at <= now() + interval '30 days'",
        ),
        _ => (AccountStatus::ReauthRequired, ""),
    };
    let sql = format!(
        "WITH candidate AS (
           SELECT id FROM accounts WHERE status = $1 {expiry}
             AND ({col} IS NULL OR {col} <= now())
           ORDER BY {col} NULLS FIRST, id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE accounts a SET {col} = now() + interval '15 minutes'
         FROM candidate c WHERE a.id = c.id
         RETURNING a.id, a.name, a.refresh_token_expires_at AS expires_at,
                   NULL::bigint AS pending_count, a.{col} AS claimed_until"
    );
    Ok(sqlx::query_as(&sql)
        .bind(status.as_str())
        .fetch_optional(pool)
        .await?)
}

/// Suppress the same condition for 24 hours only after a 2xx.
pub async fn acknowledge(pool: &PgPool, kind: AlertKind, claim: &Claim) -> Result<()> {
    let table = if kind == AlertKind::PendingDeletes {
        "sync_tasks"
    } else {
        "accounts"
    };
    let col = kind.column();
    let sql = format!(
        "UPDATE {table} SET {col} = now() + interval '24 hours' WHERE id = $1 AND {col} = $2"
    );
    sqlx::query(&sql)
        .bind(claim.id)
        .bind(claim.claimed_until)
        .execute(pool)
        .await?;
    Ok(())
}
