//! Event source snapshots and durable coalesced task work. Never stores raw wire bodies.
use crate::{DbError, error::Result};
use serde_json::Value;
use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::ids::{AccountId, TaskId};
use vane_library::enums::{EventIssue, SyncRunMode, SyncRunStatus};

mod recycled;
pub use recycled::settle_recycled;

#[derive(sqlx::FromRow)]
pub struct Source {
    pub account_id: Uuid,
    pub cookie_enc: Vec<u8>,
    pub generation: i64,
    pub enabled: bool,
    pub snapshot: Value,
    pub partial_snapshot: Value,
    pub coverage_gap: bool,
    pub gap_start: Option<OffsetDateTime>,
    pub gap_end: Option<OffsetDateTime>,
    pub last_poll_at: Option<OffsetDateTime>,
    pub last_success_at: Option<OffsetDateTime>,
    pub next_poll_at: OffsetDateTime,
    pub issue_code: Option<String>,
}
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Job {
    pub id: Uuid,
    pub task_id: Uuid,
    pub file_id: String,
    pub hint: Value,
    pub generation: i64,
    pub pending: bool,
    pub needs_review: bool,
    pub issue_code: Option<String>,
    pub last_run_id: Option<Uuid>,
    pub pending_since: OffsetDateTime,
    pub observed_at: OffsetDateTime,
}
pub async fn source(pool: &PgPool, account: AccountId) -> Result<Option<Source>> {
    Ok(sqlx::query_as("SELECT account_id,cookie_enc,generation,enabled,snapshot,partial_snapshot,coverage_gap,gap_start,gap_end,last_poll_at,last_success_at,next_poll_at,issue_code FROM account_event_sources WHERE account_id=$1").bind(account.as_uuid()).fetch_optional(pool).await?)
}
#[derive(sqlx::FromRow)]
pub struct PollContext {
    #[sqlx(flatten)]
    pub account: crate::rows::AccountRow,
    #[sqlx(flatten)]
    pub source: Source,
    pub has_work: bool,
    pub inbox_pending: bool,
}

/// Read once under the account event lock. Queued jobs are independent of polling.
pub async fn poll_context(pool: &PgPool, account: AccountId) -> Result<Option<PollContext>> {
    Ok(sqlx::query_as("SELECT a.*,s.account_id,s.cookie_enc,s.generation,s.enabled,s.snapshot,
        s.partial_snapshot,s.coverage_gap,s.gap_start,s.gap_end,s.last_poll_at,s.last_success_at,s.next_poll_at,s.issue_code,
        EXISTS(SELECT FROM task_event_jobs j JOIN sync_tasks t ON t.id=j.task_id
            WHERE t.account_id=a.id AND ((t.enabled AND j.pending AND j.run_generation IS NULL) OR (j.run_generation IS NOT NULL AND j.library_request_id IS NULL))) AS has_work,
        EXISTS(SELECT FROM organizer_checks c JOIN organizer_rules r ON r.id=c.rule_id
            WHERE r.account_id=a.id AND r.enabled AND r.retired_at IS NULL AND r.updated_at=c.rule_updated_at
            AND (c.event_due IS NOT NULL OR c.attempts BETWEEN 1 AND 2)) AS inbox_pending
        FROM accounts a JOIN account_event_sources s ON s.account_id=a.id
        LEFT JOIN account_quota_states q ON q.account_id=a.id
        WHERE a.id=$1 AND a.status='ACTIVE' AND s.enabled AND (q.sync_cooldown_until IS NULL OR q.sync_cooldown_until<=now())")
        .bind(account.as_uuid()).fetch_optional(pool).await?)
}

/// Recheck only admission facts after waiting for the limiter. No credentials or snapshots.
pub async fn request_driver(
    pool: &PgPool,
    account: AccountId,
    generation: i64,
) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "SELECT a.driver_kind FROM accounts a
        JOIN account_event_sources s ON s.account_id=a.id
        LEFT JOIN account_quota_states q ON q.account_id=a.id
        WHERE a.id=$1 AND a.status='ACTIVE' AND s.enabled AND s.generation=$2
        AND (q.sync_cooldown_until IS NULL OR q.sync_cooldown_until<=now())",
    )
    .bind(account.as_uuid())
    .bind(generation)
    .fetch_optional(pool)
    .await?)
}

/// Recovery inventory includes disabled sources: their credentials must remain readable.
pub async fn cookie_envelopes(pool: &PgPool) -> Result<Vec<(Uuid, Vec<u8>)>> {
    Ok(sqlx::query_as(
        "SELECT account_id,cookie_enc FROM account_event_sources ORDER BY account_id",
    )
    .fetch_all(pool)
    .await?)
}
/// Mark gaps even for disabled or cooling accounts, then return only due accounts.
/// Library requests settle their own links. Only legacy runs need reaping here.
pub async fn prepare_poll(pool: &PgPool) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "WITH gaps AS (
            UPDATE account_event_sources SET coverage_gap=TRUE,gap_start=last_success_at,gap_end=NULL,coverage_alert_after=NULL,updated_at=NOW()
            WHERE NOT coverage_gap AND coverage_checked_at<NOW()-INTERVAL '24 hours'
        )
        SELECT s.account_id FROM account_event_sources s JOIN accounts a ON a.id=s.account_id
        LEFT JOIN account_quota_states q ON q.account_id=s.account_id
        WHERE s.enabled AND a.status='ACTIVE' AND (q.sync_cooldown_until IS NULL OR q.sync_cooldown_until<=now())
        AND (s.next_poll_at<=now() OR EXISTS (
            SELECT 1 FROM task_event_jobs j JOIN sync_tasks t ON t.id=j.task_id
            WHERE t.account_id=s.account_id AND (
                (j.run_generation IS NOT NULL AND j.library_request_id IS NULL AND EXISTS (
                    SELECT FROM sync_runs r WHERE r.id=j.last_run_id AND r.status<>ALL($1::varchar[])))
                OR (t.enabled AND j.pending AND j.run_generation IS NULL AND j.next_attempt_at<=now()))))
        ORDER BY s.next_poll_at,s.account_id",
    )
    .bind(vec![SyncRunStatus::Running.as_str(),SyncRunStatus::PausedCooldown.as_str()])
    .fetch_all(pool)
    .await?)
}
/// Caller holds AccountEvents lock. Rotation invalidates in-flight snapshots.
pub async fn save_cookie(pool: &PgPool, account: AccountId, envelope: &[u8]) -> Result<()> {
    sqlx::query("INSERT INTO account_event_sources(account_id,cookie_enc) VALUES($1,$2) ON CONFLICT(account_id) DO UPDATE SET cookie_enc=$2,generation=account_event_sources.generation+1,enabled=TRUE,issue_code=NULL,auth_alert_after=NULL,next_poll_at=NOW(),updated_at=NOW()")
        .bind(account.as_uuid()).bind(envelope).execute(pool).await?;
    Ok(())
}

/// HTTP verification happened outside this transaction; reject superseded results.
pub async fn save_cookie_checked(
    pool: &PgPool,
    account: AccountId,
    token_version: i64,
    generation: Option<i64>,
    envelope: &[u8],
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let current: Option<i64> =
        sqlx::query_scalar("SELECT token_version FROM accounts WHERE id=$1 FOR UPDATE")
            .bind(account.as_uuid())
            .fetch_optional(&mut *tx)
            .await?;
    let source: Option<i64> = sqlx::query_scalar(
        "SELECT generation FROM account_event_sources WHERE account_id=$1 FOR UPDATE",
    )
    .bind(account.as_uuid())
    .fetch_optional(&mut *tx)
    .await?;
    if current != Some(token_version) || source != generation {
        return Ok(false);
    }
    sqlx::query("INSERT INTO account_event_sources(account_id,cookie_enc) VALUES($1,$2) ON CONFLICT(account_id) DO UPDATE SET cookie_enc=$2,generation=account_event_sources.generation+1,enabled=TRUE,issue_code=NULL,auth_alert_after=NULL,next_poll_at=NOW(),updated_at=NOW()")
        .bind(account.as_uuid()).bind(envelope).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}
pub async fn set_enabled(pool: &PgPool, account: AccountId, enabled: bool) -> Result<()> {
    sqlx::query("UPDATE account_event_sources SET enabled=$2,
        gap_start=CASE WHEN NOT $2 AND NOT coverage_gap THEN last_success_at ELSE gap_start END,
        gap_end=CASE WHEN $2 THEN gap_end END, coverage_gap=coverage_gap OR NOT $2,generation=generation+1,next_poll_at=NOW(),updated_at=NOW() WHERE account_id=$1").bind(account.as_uuid()).bind(enabled).execute(pool).await?;
    Ok(())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observation {
    Partial,
    Complete,
    Quiet,
    Idle,
}

/// Complete snapshot and all affected tasks' hints are committed atomically.
pub async fn commit_snapshot(
    pool: &PgPool,
    account: AccountId,
    generation: i64,
    snapshot: &Value,
    hints: &[(String, Value)],
) -> Result<bool> {
    commit_observation(
        pool,
        account,
        generation,
        snapshot,
        hints,
        Observation::Complete,
        &[],
    )
    .await
}

/// A bounded prefix may enqueue new hints without advancing the complete snapshot.
pub async fn commit_partial(
    pool: &PgPool,
    account: AccountId,
    generation: i64,
    snapshot: &Value,
    hints: &[(String, Value)],
) -> Result<bool> {
    commit_observation(
        pool,
        account,
        generation,
        snapshot,
        hints,
        Observation::Partial,
        &[],
    )
    .await
}
pub async fn commit_observation(
    pool: &PgPool,
    account: AccountId,
    generation: i64,
    snapshot: &Value,
    hints: &[(String, Value)],
    observation: Observation,
    inbox_parents: &[String],
) -> Result<bool> {
    let complete = observation != Observation::Partial;
    let delay = match observation {
        Observation::Partial | Observation::Complete => 60.0,
        Observation::Quiet => 120.0,
        Observation::Idle => 300.0,
    };
    let mut tx = pool.begin().await?;
    let valid:Option<i64>=sqlx::query_scalar("SELECT generation FROM account_event_sources WHERE account_id=$1 AND generation=$2 AND enabled=TRUE FOR UPDATE").bind(account.as_uuid()).bind(generation).fetch_optional(&mut *tx).await?;
    if valid.is_none() {
        return Ok(false);
    }
    let inboxes = super::organizer::wake_inboxes(&mut tx, account.as_uuid(), inbox_parents).await?;
    if !hints.is_empty() {
        // A disappearing event, a partial snapshot or a previously managed
        // object still needs independent reconciliation. Only direct arrivals
        // in an inbox actually woken by this transaction bypass library work.
        let (ids, values): (Vec<_>, Vec<_>) = hints
            .iter()
            .cloned()
            .collect::<std::collections::BTreeMap<_, _>>()
            .into_iter()
            .unzip();
        // Only a complete, live deletion can supersede a verified outside position.
        // Missing snapshot rows (including restores) still need reconciliation.
        let outside: Vec<Uuid> = if complete && values.iter().any(|h| h["kind"] == 22) {
            sqlx::query_scalar(include_str!("events/outside_deletions.sql"))
                .bind(account.as_uuid())
                .bind(&ids)
                .bind(&values)
                .bind(snapshot)
                .fetch_all(&mut *tx)
                .await?
        } else {
            Vec::new()
        };
        sqlx::query("INSERT INTO task_event_jobs(task_id,file_id,hint)
        SELECT t.id,h.file_id,h.hint FROM sync_tasks t CROSS JOIN UNNEST($2::varchar[],$3::jsonb[]) AS h(file_id,hint) WHERE t.account_id=$1 AND t.source_task_id IS NULL
        AND (h.hint->>'parent_id'=ANY($4::text[]) AND h.hint->>'file_id'=h.file_id
            AND ((h.hint->>'kind'='2' AND h.hint->'is_dir'='false'::jsonb)
                OR (h.hint->>'kind'='17' AND h.hint->'is_dir'='true'::jsonb))
            AND $5::jsonb @> jsonb_build_array(h.hint)
            AND NOT EXISTS (SELECT FROM media_files WHERE task_id=t.id AND file_id=h.file_id)
            AND NOT EXISTS (SELECT FROM cloud_dirs WHERE task_id=t.id AND dir_id=h.file_id)
            AND NOT EXISTS (SELECT FROM task_event_jobs WHERE task_id=t.id AND file_id=h.file_id
                AND (pending OR needs_review OR run_generation IS NOT NULL))) IS NOT TRUE
        ON CONFLICT(task_id,file_id) DO UPDATE SET hint=EXCLUDED.hint,generation=task_event_jobs.generation+1,pending=NOT task_event_jobs.needs_review AND NOT (task_event_jobs.id=ANY($6::uuid[])),
        issue_code=CASE WHEN task_event_jobs.needs_review THEN task_event_jobs.issue_code END,next_attempt_at=NOW(),
        pending_since=CASE WHEN task_event_jobs.pending THEN task_event_jobs.pending_since ELSE NOW() END,observed_at=NOW(),updated_at=NOW()")
        .bind(account.as_uuid()).bind(ids).bind(values).bind(if complete {inboxes} else {Vec::new()}).bind(snapshot).bind(&outside).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE account_event_sources SET
        snapshot=CASE WHEN $3 AND snapshot IS DISTINCT FROM $2 THEN $2 ELSE snapshot END,
        partial_snapshot=CASE WHEN $3 THEN '[]'::jsonb
            WHEN partial_snapshot IS DISTINCT FROM $2 THEN $2 ELSE partial_snapshot END,
        gap_start=CASE WHEN NOT coverage_gap AND (NOT $3 OR coverage_checked_at<NOW()-INTERVAL '24 hours')
            THEN last_success_at ELSE gap_start END,
        gap_end=CASE WHEN $3 AND (coverage_gap OR coverage_checked_at<NOW()-INTERVAL '24 hours')
            THEN CASE WHEN coverage_checked_at<NOW()-INTERVAL '24 hours' THEN NOW() ELSE COALESCE(gap_end,NOW()) END END,
        coverage_gap=coverage_gap OR NOT $3 OR coverage_checked_at<NOW()-INTERVAL '24 hours',
        coverage_checked_at=CASE WHEN $3 THEN NOW() ELSE coverage_checked_at END,
        last_poll_at=NOW(),last_success_at=CASE WHEN $3 THEN NOW() ELSE last_success_at END,
        next_poll_at=NOW()+make_interval(secs=>$5),issue_code=$4,updated_at=NOW() WHERE account_id=$1")
        .bind(account.as_uuid()).bind(snapshot).bind(complete).bind((!complete).then_some(EventIssue::Coverage.as_str())).bind(delay).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}
pub async fn poll_failed(
    pool: &PgPool,
    account: AccountId,
    generation: i64,
    issue: EventIssue,
) -> Result<()> {
    let delay = if issue == EventIssue::RateLimited {
        1800
    } else {
        300
    };
    sqlx::query("UPDATE account_event_sources SET gap_start=CASE WHEN coverage_gap THEN gap_start ELSE last_success_at END,gap_end=NULL,coverage_gap=TRUE,last_poll_at=NOW(),auth_alert_after=CASE WHEN $5 AND issue_code IS DISTINCT FROM $3 THEN NULL ELSE auth_alert_after END,issue_code=$3,next_poll_at=NOW()+make_interval(secs=>$4),enabled=CASE WHEN $5 THEN FALSE ELSE enabled END,updated_at=NOW() WHERE account_id=$1 AND generation=$2")
        .bind(account.as_uuid()).bind(generation).bind(issue.as_str()).bind(f64::from(delay)).bind(issue==EventIssue::Auth).execute(pool).await?;
    Ok(())
}
// Keep the timer and admission on the same per-directory quiet window.
// Filter the account before grouping when selecting a batch.
const WAITING: &str = "SELECT t.account_id,j.*, CASE WHEN j.hint->>'is_dir'='true' THEN j.file_id
            ELSE COALESCE(j.hint->>'parent_id',j.file_id) END AS target
        FROM task_event_jobs j JOIN sync_tasks t ON t.id=j.task_id
        WHERE t.enabled=TRUE AND j.pending=TRUE AND j.run_generation IS NULL
            AND NOT EXISTS(SELECT 1 FROM library_requests q WHERE q.task_id=t.id AND q.source='event_batch' AND q.status IN ('waiting','running'))";
const GROUP_DUE: &str = "greatest(min(next_attempt_at),
    least(max(observed_at)+interval '15 seconds',min(pending_since)+interval '120 seconds'))";

/// Future deadlines only. Work already due is handled by this pass, and a
/// blocked or busy account must not turn the scheduler into a retry loop.
/// Return the maintenance gate in the same round trip, including when idle.
pub async fn schedule(pool: &PgPool) -> Result<(bool, Option<std::time::Duration>)> {
    let (allowed, ms): (bool, Option<i64>) = sqlx::query_as(&format!(
        "WITH sources AS (
            SELECT s.account_id, s.next_poll_at, q.sync_cooldown_until
            FROM account_event_sources s JOIN accounts a ON a.id=s.account_id
            LEFT JOIN account_quota_states q ON q.account_id=s.account_id
            WHERE s.enabled AND a.status='ACTIVE'
        ), deadlines(at) AS (
            SELECT greatest(next_poll_at,sync_cooldown_until) FROM sources
            UNION ALL
            SELECT coalesce(c.event_due,c.next_check)
            FROM organizer_checks c JOIN organizer_rules r ON r.id=c.rule_id
            JOIN accounts a ON a.id=r.account_id
            WHERE r.enabled AND r.retired_at IS NULL AND r.source_dir_id IS NOT NULL
              AND r.config_json->>'auto_execute'='true' AND r.updated_at=c.rule_updated_at
              AND a.status='ACTIVE' AND (c.event_due IS NOT NULL OR c.attempts BETWEEN 1 AND 2)
            UNION ALL
            SELECT greatest({GROUP_DUE},s.sync_cooldown_until)
            FROM ({WAITING}) w JOIN sources s USING(account_id)
            GROUP BY task_id,target,s.sync_cooldown_until
        )
        SELECT COALESCE((SELECT NOT held FROM recovery_admission WHERE singleton), true),
            ceil(extract(epoch FROM (min(at)-now()))*1000)::bigint
        FROM deadlines WHERE at>now() AND isfinite(at)"
    ))
    .fetch_one(pool)
    .await?;
    Ok((
        allowed,
        ms.map(|ms| std::time::Duration::from_millis(ms as u64)),
    ))
}

/// Group the quiet window by hinted directory. The worker must still resolve
/// current locations; hints are never treated as authoritative paths.
pub async fn due_jobs(pool: &PgPool, account: AccountId) -> Result<Vec<Job>> {
    Ok(sqlx::query_as(&format!("WITH waiting AS MATERIALIZED (
        {WAITING} AND t.account_id=$1
    ), ready AS (
        SELECT task_id,target,MIN(pending_since) AS oldest FROM waiting GROUP BY task_id,target
        HAVING {GROUP_DUE}<=NOW()
    ), tasks AS (
        SELECT task_id,MIN(oldest) AS oldest FROM ready GROUP BY task_id ORDER BY MIN(oldest),task_id LIMIT 2
    ) SELECT j.id,j.task_id,j.file_id,j.hint,j.generation,j.pending,j.needs_review,j.issue_code,
        j.last_run_id,j.pending_since,j.observed_at
      FROM waiting j JOIN ready r ON r.task_id=j.task_id AND r.target=j.target
        JOIN tasks t ON t.task_id=j.task_id
      WHERE j.next_attempt_at<=NOW() ORDER BY t.oldest,j.pending_since,j.id LIMIT 64"))
      .bind(account.as_uuid()).fetch_all(pool).await?)
}
/// Only consume the exact generation still visible in a complete snapshot.
/// A disappeared hint (notably a restore) must always take the normal path.
/// An in-progress handoff may delay a lookup, never acknowledge it.
pub async fn organizer_coverage(
    pool: &PgPool,
    account: AccountId,
    revision: &str,
    jobs: &[Job],
) -> Result<Vec<Uuid>> {
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<_> = jobs.iter().map(|j| j.id).collect();
    let generations: Vec<_> = jobs.iter().map(|j| j.generation).collect();
    Ok(sqlx::query_scalar(
        "WITH candidates AS (
            SELECT j.id,j.generation,j.file_id,j.hint,j.task_id,q.id AS request_id,
                q.status,q.created_at,q.issue,q.target->>'relative_path' AS path,j.pending_since,
                season.remote_rel_path AS season_path,season.last_seen_run_seq AS season_seq
            FROM unnest($1::uuid[],$2::bigint[]) AS batch(id,generation)
            JOIN task_event_jobs j USING(id,generation)
            JOIN sync_tasks t ON t.id=j.task_id AND t.enabled AND t.account_id=$3
            JOIN account_event_sources s ON s.account_id=t.account_id AND s.enabled
            JOIN library_requests q ON q.task_id=t.id AND q.source='organizer'
            JOIN organizer_sync_requests delivery ON delivery.id=q.id
            JOIN organizer_sync_completions done ON done.execution_id=delivery.execution_id
            LEFT JOIN cloud_dirs season ON season.task_id=t.id AND season.parent_dir_id=q.target->>'directory_id'
                AND season.dir_id=CASE WHEN j.hint->>'is_dir'='true' THEN j.file_id ELSE j.hint->>'parent_id' END
                AND split_part(season.remote_rel_path,'/',-1) ~ '^Season [0-9]{2}$'
                AND season.remote_rel_path=(q.target->>'relative_path')||'/'||split_part(season.remote_rel_path,'/',-1)
            WHERE (q.target->>'directory_id'=CASE WHEN j.hint->>'is_dir'='true' THEN j.file_id ELSE j.hint->>'parent_id' END
                OR season.dir_id IS NOT NULL)
              AND (CASE WHEN done.state_json ? 'renamed_ids' THEN
                  (done.state_json->'renamed_ids') ? j.file_id AND (
                    (j.hint->>'kind'='24' AND q.scope_kind='directory' AND q.target->>'directory_id'=j.hint->>'parent_id')
                    OR (j.hint->>'kind'='20' AND q.scope_kind='subtree' AND q.target->>'directory_id'=j.file_id))
                  ELSE j.hint->>'kind'<>'20' END)
              AND j.pending AND j.run_generation IS NULL AND NOT j.needs_review
              AND j.hint->>'file_id'=j.file_id AND j.hint->>'updated' ~ '^[0-9]{10}$'
              AND strpos(j.hint->>'name','/')=0
              AND ((j.hint->'is_dir'='true'::jsonb AND j.hint->>'kind' IN ('17','20'))
                OR (j.hint->'is_dir'='false'::jsonb AND j.hint->>'kind' IN ('6','24')
                  AND j.hint->>'sha1' ~ '^[0-9A-Fa-f]{40}$' AND j.hint->>'size' ~ '^[1-9][0-9]*$'))
              AND NOT s.coverage_gap AND s.issue_code IS NULL AND s.partial_snapshot='[]'::jsonb AND s.snapshot @> jsonb_build_array(j.hint)
              AND NOT q.cancel_requested AND q.created_at >= now()-interval '1 day'
              AND q.target#>>'{binding,generation}'=t.library_generation::text
              AND q.target#>>'{binding,revision}'=$4
              AND q.target#>>'{binding,account_id}'=t.account_id::text
              AND q.target#>>'{binding,root_id}'=t.remote_root_id
              AND q.target#>>'{binding,root_path}'=t.remote_root_path
        ), covered AS (
            UPDATE task_event_jobs j SET pending=false,issue_code=NULL,updated_at=now()
            FROM candidates c JOIN organizer_sync_requests h ON h.id=c.request_id AND h.task_id=c.task_id AND h.status='ACCEPTED' AND h.sync_run_id=h.id
            JOIN sync_runs r ON r.id=c.request_id AND r.task_id=c.task_id
            WHERE c.status='succeeded' AND r.status='COMPLETED'
              AND r.stats->>'materialization_incomplete'='false'
              AND CASE WHEN c.hint->>'updated' ~ '^[0-9]{10}$' THEN (c.hint->>'updated')::bigint END
                  BETWEEN extract(epoch FROM r.started_at)-86400 AND floor(extract(epoch FROM r.started_at))-1
              AND (c.season_path IS NULL OR c.season_seq=r.run_seq)
              AND ((c.hint->>'is_dir'='false' AND EXISTS (
                  SELECT FROM media_files m WHERE m.task_id=c.task_id AND m.file_id=c.file_id AND m.account_id=$3
                    AND m.last_seen_run_seq=r.run_seq AND m.status='ACTIVE' AND m.local_rel_path IS NOT NULL
                    AND m.remote_rel_path=concat_ws('/',nullif(coalesce(c.season_path,c.path),''),c.hint->>'name')
                    AND m.size_bytes>0 AND m.size_bytes::text=c.hint->>'size'
                    AND lower(m.sha1)=lower(c.hint->>'sha1')))
                OR (c.hint->>'is_dir'='true' AND EXISTS (
                  SELECT FROM organizer_executions e JOIN cloud_dirs d ON d.task_id=c.task_id AND d.dir_id=c.file_id
                  WHERE e.id=h.execution_id AND e.status='COMPLETED'
                    AND CASE WHEN c.hint->>'kind'='20' THEN c.season_path IS NULL WHEN c.season_path IS NULL THEN e.state_json->'steps'->h.directory_step->>'created_id'=c.file_id
                        ELSE e.state_json->'steps' @> jsonb_build_array(jsonb_build_object('created_id',c.file_id)) END
                    AND d.last_seen_run_seq=r.run_seq AND d.remote_rel_path=coalesce(c.season_path,c.path)
                    AND d.parent_dir_id=c.hint->>'parent_id' AND split_part(d.remote_rel_path,'/',-1)=c.hint->>'name')))
              AND j.id=c.id AND j.generation=c.generation AND j.pending AND j.run_generation IS NULL
            RETURNING j.id
        )
        SELECT id FROM covered UNION SELECT id FROM candidates
        WHERE status IN ('waiting','running') AND (issue IS NULL OR issue='busy')
          AND pending_since>now()-interval '120 seconds'
          AND CASE WHEN hint->>'updated' ~ '^[0-9]{10}$' THEN (hint->>'updated')::bigint END
              BETWEEN extract(epoch FROM created_at)-86400 AND floor(extract(epoch FROM created_at))",
    ).bind(ids).bind(generations).bind(account.as_uuid()).bind(revision).fetch_all(pool).await?)
}

pub async fn jobs(pool: &PgPool, task: TaskId) -> Result<Vec<Job>> {
    Ok(sqlx::query_as("SELECT id,task_id,file_id,hint,generation,pending,needs_review,issue_code,last_run_id,pending_since,observed_at FROM task_event_jobs WHERE task_id=$1 AND (pending OR needs_review) ORDER BY updated_at DESC,id DESC LIMIT 100").bind(task.as_uuid()).fetch_all(pool).await?)
}
pub async fn job(pool: &PgPool, task: TaskId, id: Uuid) -> Result<Option<Job>> {
    Ok(sqlx::query_as("SELECT id,task_id,file_id,hint,generation,pending,needs_review,issue_code,last_run_id,pending_since,observed_at FROM task_event_jobs WHERE task_id=$1 AND id=$2")
        .bind(task.as_uuid()).bind(id).fetch_optional(pool).await?)
}
pub async fn batch(pool: &PgPool, task: TaskId, ids: &[Uuid], retry: bool) -> Result<u64> {
    let sql = if retry {
        "UPDATE task_event_jobs SET pending=TRUE,needs_review=FALSE,issue_code=NULL,generation=generation+1,next_attempt_at=NOW(),pending_since=NOW(),observed_at=NOW()-INTERVAL '15 seconds',updated_at=NOW() WHERE task_id=$1 AND id=ANY($2) AND NOT pending"
    } else {
        "DELETE FROM task_event_jobs WHERE task_id=$1 AND id=ANY($2) AND NOT pending AND needs_review"
    };
    Ok(sqlx::query(sql)
        .bind(task.as_uuid())
        .bind(ids)
        .execute(pool)
        .await?
        .rows_affected())
}
pub async fn counts(pool: &PgPool, account: AccountId) -> Result<(i64, i64)> {
    Ok(sqlx::query_as("SELECT COUNT(*) FILTER(WHERE j.pending),COUNT(*) FILTER(WHERE j.needs_review) FROM task_event_jobs j JOIN sync_tasks t ON t.id=j.task_id WHERE t.account_id=$1").bind(account.as_uuid()).fetch_one(pool).await?)
}
/// Generation fencing keeps a newly arrived hint pending while its predecessor completes.
pub async fn settle(
    pool: &PgPool,
    job: &Job,
    run: Option<Uuid>,
    retry: bool,
    issue: Option<EventIssue>,
) -> Result<()> {
    sqlx::query("UPDATE task_event_jobs SET pending=$3,needs_review=$4,issue_code=$5,last_run_id=COALESCE($6,last_run_id),next_attempt_at=NOW()+INTERVAL '60 seconds',updated_at=NOW() WHERE id=$1 AND generation=$2")
        .bind(job.id).bind(job.generation).bind(retry).bind(!retry && issue.is_some()).bind(issue.map(EventIssue::as_str)).bind(run).execute(pool).await?;
    Ok(())
}
pub async fn retry(pool: &PgPool, task: TaskId, job: Uuid) -> Result<bool> {
    Ok(sqlx::query("UPDATE task_event_jobs SET pending=TRUE,needs_review=FALSE,issue_code=NULL,generation=generation+1,next_attempt_at=NOW(),pending_since=NOW(),observed_at=NOW()-INTERVAL '15 seconds',updated_at=NOW() WHERE task_id=$1 AND id=$2").bind(task.as_uuid()).bind(job).execute(pool).await?.rows_affected()==1)
}
/// Clear an operator-reviewed hint explicitly; this never changes files.
pub async fn dismiss(pool: &PgPool, task: TaskId, job: Uuid) -> Result<bool> {
    Ok(
        sqlx::query("DELETE FROM task_event_jobs WHERE task_id=$1 AND id=$2 AND pending=FALSE")
            .bind(task.as_uuid())
            .bind(job)
            .execute(pool)
            .await?
            .rows_affected()
            == 1,
    )
}
pub async fn cleanup(pool: &PgPool) -> Result<()> {
    sqlx::query("DELETE FROM task_event_jobs WHERE pending=FALSE AND needs_review=FALSE AND updated_at<NOW()-INTERVAL '7 days'").execute(pool).await?;
    Ok(())
}

pub fn invalid_snapshot() -> DbError {
    DbError::invariant("invalid normalized event snapshot")
}

/// Operator acknowledgement after manually reviewing affected directories.
pub async fn acknowledge_gap(pool: &PgPool, account: AccountId) -> Result<bool> {
    let result = sqlx::query_scalar::<_, Uuid>(
        // Acknowledging a blind interval must not revive pre-gap location evidence.
        // Keep the original request and run available for audit.
        "WITH acknowledged AS (
            UPDATE account_event_sources SET coverage_gap=FALSE,gap_start=NULL,gap_end=NULL,
                coverage_alert_after=NULL,updated_at=NOW()
            WHERE account_id=$1 AND enabled AND issue_code IS NULL AND gap_end IS NOT NULL
            RETURNING account_id
         ), invalidate AS (
            UPDATE task_event_jobs j SET generation=j.generation+1
            FROM sync_tasks t JOIN acknowledged a ON a.account_id=t.account_id
            WHERE j.task_id=t.id AND NOT j.pending AND NOT j.needs_review
              AND j.run_generation IS NULL AND j.last_run_id IS NOT NULL
         ) SELECT account_id FROM acknowledged",
    )
    .bind(account.as_uuid())
    .fetch_optional(pool)
    .await?;
    Ok(result.is_some())
}

/// Generation-stamped membership persisted before a batch starts network work.
pub struct BatchLink {
    pub job_id: Uuid,
    pub generation: i64,
    pub directory_id: String,
    pub requires_review: bool,
    pub known: bool,
}
pub async fn attach_batch(pool: &PgPool, run: Uuid, links: &[BatchLink]) -> Result<()> {
    let ids: Vec<_> = links.iter().map(|l| l.job_id).collect();
    let generations: Vec<_> = links.iter().map(|l| l.generation).collect();
    let directories: Vec<_> = links.iter().map(|l| l.directory_id.as_str()).collect();
    let review: Vec<_> = links.iter().map(|l| l.requires_review).collect();
    let known: Vec<_> = links.iter().map(|l| l.known).collect();
    sqlx::query("UPDATE task_event_jobs j SET last_run_id=$1,run_generation=b.generation,
        run_directory_id=b.directory_id,run_requires_review=b.review,run_known=b.known,updated_at=NOW()
        FROM UNNEST($2::uuid[],$3::bigint[],$4::varchar[],$5::boolean[],$6::boolean[])
            AS b(id,generation,directory_id,review,known),sync_runs r
        WHERE r.id=$1 AND r.mode=$7 AND r.task_id=j.task_id AND j.id=b.id
            AND j.generation=b.generation AND j.pending=TRUE AND j.run_generation IS NULL")
        .bind(run).bind(ids).bind(generations).bind(directories).bind(review).bind(known)
        .bind(SyncRunMode::Event.as_str()).execute(pool).await?;
    Ok(())
}
#[derive(sqlx::FromRow)]
pub struct LinkedJob {
    pub id: Uuid,
    pub run_id: Uuid,
    pub run_generation: i64,
    pub directory_id: String,
    pub requires_review: bool,
    pub known: bool,
    pub status: String,
    pub stats: Value,
}
/// Terminal results may have been produced by the scheduler after a crash/cooldown.
pub async fn finished_links(pool: &PgPool, account: AccountId) -> Result<Vec<LinkedJob>> {
    Ok(sqlx::query_as("SELECT j.id,j.last_run_id AS run_id,j.run_generation,
        j.run_directory_id AS directory_id,j.run_requires_review AS requires_review,j.run_known AS known,r.status,r.stats
        FROM task_event_jobs j JOIN sync_tasks t ON t.id=j.task_id JOIN sync_runs r ON r.id=j.last_run_id
        WHERE t.account_id=$1 AND j.library_request_id IS NULL AND j.run_generation IS NOT NULL AND r.status<>ALL($2::varchar[])
        ORDER BY j.pending_since,j.id LIMIT 128")
        .bind(account.as_uuid()).bind(vec![SyncRunStatus::Running.as_str(),SyncRunStatus::PausedCooldown.as_str()])
        .fetch_all(pool).await?)
}
/// An older batch can release its association, but cannot acknowledge a newer hint.
pub async fn finish_link(pool: &PgPool, link: &LinkedJob, issue: Option<EventIssue>) -> Result<()> {
    sqlx::query("UPDATE task_event_jobs SET
        pending=CASE WHEN generation=$2 THEN FALSE ELSE pending END,
        needs_review=CASE WHEN generation=$2 THEN $4 ELSE needs_review END,
        issue_code=CASE WHEN generation=$2 THEN $5 ELSE issue_code END,
        run_generation=NULL,run_directory_id=NULL,run_requires_review=FALSE,run_known=FALSE,updated_at=NOW()
        WHERE id=$1 AND run_generation=$2 AND last_run_id=$3")
        .bind(link.id).bind(link.run_generation).bind(link.run_id).bind(issue.is_some()).bind(issue.map(EventIssue::as_str))
        .execute(pool).await?;
    Ok(())
}
#[derive(sqlx::FromRow)]
pub struct QueueMetrics {
    pub pending: i64,
    pub needs_review: i64,
    pub oldest_pending_at: Option<OffsetDateTime>,
}

#[derive(sqlx::FromRow)]
pub struct TaskQueueSample {
    pub task_id: Uuid,
    pub pending: i64,
    pub needs_review: i64,
    pub oldest_pending_at: Option<OffsetDateTime>,
}

/// One bounded set of labels per configured task; never fetch hints or file IDs.
pub async fn queue_samples(pool: &PgPool) -> Result<Vec<TaskQueueSample>> {
    Ok(sqlx::query_as(
        "SELECT t.id AS task_id,COUNT(j.id) FILTER(WHERE j.pending) AS pending,
        COUNT(j.id) FILTER(WHERE j.needs_review) AS needs_review,
        MIN(j.pending_since) FILTER(WHERE j.pending) AS oldest_pending_at
        FROM sync_tasks t LEFT JOIN task_event_jobs j ON j.task_id=t.id
        GROUP BY t.id ORDER BY t.id",
    )
    .fetch_all(pool)
    .await?)
}

#[derive(sqlx::FromRow)]
pub struct SourceSample {
    pub account_id: Uuid,
    pub enabled: bool,
    pub coverage_gap: bool,
    pub last_success_at: Option<OffsetDateTime>,
    pub issue_code: Option<String>,
}

/// Credential-free source health, including sources automatically disabled on auth failure.
pub async fn source_samples(pool: &PgPool) -> Result<Vec<SourceSample>> {
    Ok(sqlx::query_as(
        "SELECT account_id,enabled,coverage_gap,last_success_at,issue_code
        FROM account_event_sources ORDER BY account_id",
    )
    .fetch_all(pool)
    .await?)
}
#[derive(sqlx::FromRow, serde::Serialize)]
pub struct RunMetrics {
    pub batches: String,
    pub directory_requests: String,
    pub merged_reconciliations: String,
}
/// Lifetime event totals independent of history retention; no filenames or credentials enter telemetry.
pub async fn metrics(
    pool: &PgPool,
    account: Option<AccountId>,
    task: Option<TaskId>,
) -> Result<(QueueMetrics, RunMetrics)> {
    let queue = sqlx::query_as(
        "SELECT COUNT(*) FILTER(WHERE j.pending) AS pending,
        COUNT(*) FILTER(WHERE j.needs_review) AS needs_review,
        MIN(j.pending_since) FILTER(WHERE j.pending) AS oldest_pending_at
        FROM task_event_jobs j JOIN sync_tasks t ON t.id=j.task_id
        WHERE ($1::uuid IS NULL OR t.account_id=$1) AND ($2::uuid IS NULL OR t.id=$2)",
    )
    .bind(account.map(|a| a.as_uuid()))
    .bind(task.map(|t| t.as_uuid()))
    .fetch_one(pool)
    .await?;
    let runs = sqlx::query_as(
        "SELECT COALESCE(SUM(r.batches),0)::text AS batches,
        COALESCE(SUM(r.directory_requests),0)::text AS directory_requests,
        COALESCE(SUM(r.merged_reconciliations),0)::text AS merged_reconciliations
        FROM task_event_totals r JOIN sync_tasks t ON t.id=r.task_id WHERE TRUE
        AND ($1::uuid IS NULL OR t.account_id=$1) AND ($2::uuid IS NULL OR t.id=$2)",
    )
    .bind(account.map(|a| a.as_uuid()))
    .bind(task.map(|t| t.as_uuid()))
    .fetch_one(pool)
    .await?;
    Ok((queue, runs))
}

/// An old queue entry alone cannot prove removal. Require the exact hint in
/// the current complete account snapshot and reject newer or tied evidence.
pub async fn current_file_deletion(
    pool: &PgPool,
    task: TaskId,
    file_id: &str,
    seen: OffsetDateTime,
) -> Result<Option<(i64, i64, Value)>> {
    Ok(sqlx::query_as("SELECT s.generation,j.generation,j.hint
        FROM sync_tasks t JOIN task_event_jobs j ON j.task_id=coalesce(t.source_task_id,t.id)
        JOIN account_event_sources s ON s.account_id=t.account_id
        WHERE t.id=$1 AND j.file_id=$2 AND s.enabled AND NOT s.coverage_gap
        AND s.issue_code IS NULL AND s.partial_snapshot='[]'::jsonb
        AND j.hint->>'file_id'=j.file_id AND j.hint->>'kind'='22'
        AND j.hint->'is_dir'='false'::jsonb AND s.snapshot @> jsonb_build_array(j.hint)
        AND s.last_success_at >= j.observed_at AND j.observed_at>=now()-interval '1 day'
        AND CASE WHEN j.hint->>'updated' ~ '^[0-9]{10}$' THEN to_timestamp((j.hint->>'updated')::bigint) END
            BETWEEN greatest($3::timestamptz,now()-interval '1 day') AND j.observed_at
        AND NOT EXISTS(SELECT FROM jsonb_array_elements(s.snapshot) h
            WHERE h->>'file_id'=j.file_id AND h<>j.hint AND
            (coalesce(h->>'updated','') !~ '^[0-9]{10}$' OR h->>'updated'>=j.hint->>'updated'))")
        .bind(task.as_uuid()).bind(file_id).bind(seen).fetch_optional(pool).await?)
}
