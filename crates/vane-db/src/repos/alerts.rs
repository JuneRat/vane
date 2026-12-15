//! Claim outstanding operator conditions using short, autocommitted statements.
//! The claim deadline fences the acknowledgment against a later claim.
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_cloud::enums::AccountStatus;
use vane_library::enums::{EventIssue, PendingDeleteResolution};

use crate::error::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    RefreshExpiring,
    ReauthRequired,
    PendingDeletes,
    EventAuthRequired,
    EventCoverageGap,
    EventNeedsReview,
}

impl AlertKind {
    pub const ALL: [Self; 6] = [
        Self::RefreshExpiring,
        Self::ReauthRequired,
        Self::PendingDeletes,
        Self::EventAuthRequired,
        Self::EventCoverageGap,
        Self::EventNeedsReview,
    ];

    fn column(self) -> &'static str {
        match self {
            Self::RefreshExpiring => "expiry_alert_after",
            Self::ReauthRequired => "reauth_alert_after",
            Self::PendingDeletes => "pending_alert_after",
            Self::EventAuthRequired => "auth_alert_after",
            Self::EventCoverageGap => "coverage_alert_after",
            Self::EventNeedsReview => "event_review_alert_after",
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
    let col = kind.column();
    if matches!(
        kind,
        AlertKind::PendingDeletes | AlertKind::EventNeedsReview
    ) {
        let source = if kind == AlertKind::PendingDeletes {
            "SELECT task_id, count(*) AS count FROM pending_deletes WHERE resolution = $1 GROUP BY task_id"
        } else {
            "SELECT task_id, count(*) AS count FROM task_event_jobs WHERE needs_review GROUP BY task_id"
        };
        let sql = format!(
            "WITH candidate AS (
               SELECT t.id, p.count FROM sync_tasks t
               JOIN ({source}) p ON p.task_id = t.id
               WHERE t.{col} IS NULL OR t.{col} <= now()
               ORDER BY t.{col} NULLS FIRST, t.id LIMIT 1 FOR UPDATE OF t SKIP LOCKED
             )
             UPDATE sync_tasks t SET {col} = now() + interval '15 minutes'
             FROM candidate c WHERE t.id = c.id
             RETURNING t.id, t.name, NULL::timestamptz AS expires_at, c.count AS pending_count,
                       t.{col} AS claimed_until"
        );
        let query = sqlx::query_as(&sql);
        let query = if kind == AlertKind::PendingDeletes {
            query.bind(PendingDeleteResolution::Pending.as_str())
        } else {
            query
        };
        return Ok(query.fetch_optional(pool).await?);
    }
    if matches!(
        kind,
        AlertKind::EventAuthRequired | AlertKind::EventCoverageGap
    ) {
        let condition = if kind == AlertKind::EventAuthRequired {
            "s.issue_code = $1"
        } else {
            "s.coverage_gap"
        };
        let sql = format!(
            "WITH candidate AS (
               SELECT s.account_id, a.name FROM account_event_sources s
               JOIN accounts a ON a.id=s.account_id
               WHERE {condition} AND (s.{col} IS NULL OR s.{col} <= now())
               ORDER BY s.{col} NULLS FIRST, s.account_id LIMIT 1 FOR UPDATE OF s SKIP LOCKED
             )
             UPDATE account_event_sources s SET {col}=now()+interval '15 minutes'
             FROM candidate c WHERE s.account_id=c.account_id
             RETURNING s.account_id AS id,c.name,NULL::timestamptz AS expires_at,
                       NULL::bigint AS pending_count,s.{col} AS claimed_until"
        );
        let query = sqlx::query_as(&sql);
        let query = if kind == AlertKind::EventAuthRequired {
            query.bind(EventIssue::Auth.as_str())
        } else {
            query
        };
        return Ok(query.fetch_optional(pool).await?);
    }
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

/// Suppress the same condition for 24 hours only after the receiver acknowledges it.
pub async fn acknowledge(pool: &PgPool, kind: AlertKind, claim: &Claim) -> Result<()> {
    let (table, id) = match kind {
        AlertKind::PendingDeletes | AlertKind::EventNeedsReview => ("sync_tasks", "id"),
        AlertKind::EventAuthRequired | AlertKind::EventCoverageGap => {
            ("account_event_sources", "account_id")
        }
        AlertKind::RefreshExpiring | AlertKind::ReauthRequired => ("accounts", "id"),
    };
    let col = kind.column();
    let sql = format!(
        "UPDATE {table} SET {col} = now() + interval '24 hours' WHERE {id} = $1 AND {col} = $2"
    );
    sqlx::query(&sql)
        .bind(claim.id)
        .bind(claim.claimed_until)
        .execute(pool)
        .await?;
    Ok(())
}

/// A single atomic claim per execution. No rule name or user path leaves the database.
pub async fn claim_organizer(pool: &PgPool) -> Result<Option<Claim>> {
    Ok(sqlx::query_as(
        "INSERT INTO organizer_alerts AS a(execution_id, eligible_at, last_attempt, outcome, rounds)
         SELECT c.execution_id, now()+interval '15 minutes', now(), 'sending', 1
         FROM organizer_alert_conditions c
         LEFT JOIN organizer_alerts old USING(execution_id)
         WHERE old.eligible_at IS NULL OR old.eligible_at <= now()
         ORDER BY old.eligible_at NULLS FIRST, c.execution_id LIMIT 1
         ON CONFLICT (execution_id) DO UPDATE SET
            eligible_at=excluded.eligible_at,last_attempt=excluded.last_attempt,
            outcome='sending', rounds=a.rounds+1
         WHERE a.eligible_at <= now()
         RETURNING execution_id AS id, '收件箱整理'::text AS name,
            NULL::timestamptz AS expires_at,NULL::bigint AS pending_count,eligible_at AS claimed_until"
    ).fetch_optional(pool).await?)
}

pub async fn finish_organizer(pool: &PgPool, claim: &Claim, delivered: bool) -> Result<()> {
    sqlx::query(
        "UPDATE organizer_alerts SET
        outcome=CASE WHEN $3 THEN 'acknowledged' ELSE 'deferred' END,
        eligible_at=CASE WHEN $3 THEN now()+interval '24 hours' ELSE eligible_at END
        WHERE execution_id=$1 AND eligible_at=$2 AND outcome='sending'",
    )
    .bind(claim.id)
    .bind(claim.claimed_until)
    .bind(delivered)
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow, serde::Serialize)]
pub struct OrganizerNotice {
    active: bool,
    outcome: Option<String>,
    rounds: i32,
    #[serde(with = "time::serde::rfc3339::option")]
    last_attempt: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    eligible_at: Option<OffsetDateTime>,
}

pub async fn organizer_notice(pool: &PgPool, id: Uuid) -> Result<OrganizerNotice> {
    Ok(sqlx::query_as(
        "SELECT c.execution_id IS NOT NULL AS active,
        a.outcome,coalesce(a.rounds,0) AS rounds,a.last_attempt,a.eligible_at
        FROM (SELECT $1::uuid AS execution_id) target
        LEFT JOIN organizer_alert_conditions c USING(execution_id)
        LEFT JOIN organizer_alerts a USING(execution_id)",
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}
