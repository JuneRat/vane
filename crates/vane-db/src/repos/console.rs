//! Bounded console snapshots. Aggregations execute once per resource, never per row.
use crate::{
    error::Result,
    rows::{AccountQuotaStateRow, PendingDeleteRow, SyncTaskRow, TaskMediaServerRow},
};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

pub async fn quotas(pool: &PgPool) -> Result<HashMap<Uuid, AccountQuotaStateRow>> {
    let rows: Vec<AccountQuotaStateRow> = sqlx::query_as("SELECT * FROM account_quota_states")
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().map(|r| (r.account_id, r)).collect())
}
pub async fn bindings(pool: &PgPool) -> Result<Vec<TaskMediaServerRow>> {
    Ok(
        sqlx::query_as("SELECT * FROM task_media_servers ORDER BY task_id,media_server_id")
            .fetch_all(pool)
            .await?,
    )
}
pub async fn tasks(pool: &PgPool) -> Result<Vec<SyncTaskRow>> {
    Ok(sqlx::query_as("SELECT * FROM sync_tasks ORDER BY name,id")
        .fetch_all(pool)
        .await?)
}
pub async fn pending(
    pool: &PgPool,
    task: Option<Uuid>,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<PendingDeleteRow>> {
    Ok(sqlx::query_as("SELECT * FROM pending_deletes WHERE resolution='PENDING' AND ($1::uuid IS NULL OR task_id=$1) AND ($2::uuid IS NULL OR id>$2) ORDER BY id LIMIT $3")
        .bind(task).bind(after).bind(limit.clamp(1,500)).fetch_all(pool).await?)
}
pub async fn account_events(pool: &PgPool) -> Result<HashMap<Uuid, serde_json::Value>> {
    let rows: Vec<(Uuid, serde_json::Value)> = sqlx::query_as("WITH queue AS (
        SELECT t.account_id,COUNT(*) FILTER(WHERE j.pending) AS pending,COUNT(*) FILTER(WHERE j.needs_review) AS needs_review,
            MIN(j.pending_since) FILTER(WHERE j.pending) AS oldest_pending_at
        FROM task_event_jobs j JOIN sync_tasks t ON t.id=j.task_id GROUP BY t.account_id
    ), totals AS (
        SELECT t.account_id,SUM(r.batches)::text AS batches,SUM(r.directory_requests)::text AS directory_requests,
            SUM(r.merged_reconciliations)::text AS merged_reconciliations
        FROM task_event_totals r JOIN sync_tasks t ON t.id=r.task_id GROUP BY t.account_id
    ) SELECT a.id,jsonb_build_object('configured',s.account_id IS NOT NULL,'enabled',COALESCE(s.enabled,false),
        'coverage_gap',COALESCE(s.coverage_gap,false),'gap_start',s.gap_start,'gap_end',s.gap_end,'last_poll_at',s.last_poll_at,'last_success_at',s.last_success_at,
        'next_poll_at',s.next_poll_at,'issue_code',s.issue_code,'pending',COALESCE(q.pending,0)::text,'needs_review',COALESCE(q.needs_review,0)::text,
        'metrics',jsonb_build_object('pending',COALESCE(q.pending,0)::text,'needs_review',COALESCE(q.needs_review,0)::text,
        'oldest_pending_at',q.oldest_pending_at,'batches',COALESCE(r.batches,'0'),'directory_requests',COALESCE(r.directory_requests,'0'),
        'merged_reconciliations',COALESCE(r.merged_reconciliations,'0'),'quiet_seconds',15,'max_wait_seconds',120,'batch_max_hints',64))
        FROM accounts a LEFT JOIN account_event_sources s ON s.account_id=a.id LEFT JOIN queue q ON q.account_id=a.id LEFT JOIN totals r ON r.account_id=a.id")
        .fetch_all(pool).await?;
    Ok(rows.into_iter().collect())
}
pub async fn task_summaries(
    pool: &PgPool,
    task: Option<Uuid>,
) -> Result<HashMap<Uuid, serde_json::Value>> {
    let rows: Vec<(Uuid,serde_json::Value)> = sqlx::query_as("WITH files AS (
        SELECT task_id,COUNT(*) AS conflicts FROM media_files
        WHERE status IN ('CONFLICT_CREATE','CONFLICT_MOVE') AND ($1::uuid IS NULL OR task_id=$1) GROUP BY task_id
    ), pending AS (SELECT task_id,COUNT(*) AS count FROM pending_deletes WHERE resolution='PENDING' AND ($1::uuid IS NULL OR task_id=$1) GROUP BY task_id),
    bindings AS (
        SELECT b.task_id,COUNT(*) AS count,
            jsonb_agg(jsonb_build_object('id',ms.id,'name',ms.name,'server_kind',ms.server_kind,'enabled',ms.enabled,'library_id',b.library_id) ORDER BY ms.name,ms.id) AS servers
        FROM task_media_servers b JOIN media_servers ms ON ms.id=b.media_server_id
        WHERE ($1::uuid IS NULL OR b.task_id=$1) GROUP BY b.task_id
    ),
    jobs AS (SELECT task_id,COUNT(*) FILTER(WHERE pending) AS pending,COUNT(*) FILTER(WHERE needs_review) AS review FROM task_event_jobs WHERE ($1::uuid IS NULL OR task_id=$1) GROUP BY task_id),
    prewarm_q AS (SELECT task_id,COUNT(*) FILTER (WHERE isfinite(next_attempt_at)) AS pending FROM prewarm_targets WHERE ($1::uuid IS NULL OR task_id=$1) GROUP BY task_id),
    active AS (SELECT DISTINCT ON(task_id) task_id,jsonb_build_object('id',id,'run_seq',run_seq,'mode',mode,'status',status,'cancel_requested',cancel_requested,'started_at',started_at) AS run
        FROM sync_runs WHERE status IN ('RUNNING','PAUSED_COOLDOWN') AND ($1::uuid IS NULL OR task_id=$1) ORDER BY task_id,started_at DESC,id DESC)
    SELECT t.id,jsonb_build_object('has_records',(SELECT m.id FROM media_files m WHERE m.task_id=t.id ORDER BY m.id LIMIT 1) IS NOT NULL OR EXISTS(SELECT 1 FROM sync_runs r WHERE r.task_id=t.id) OR p.task_id IS NOT NULL,
        'initial_scan',CASE
            WHEN EXISTS(SELECT 1 FROM sync_runs r WHERE r.task_id=t.id AND r.mode='FULL'
                AND r.scope_kind='subtree' AND r.scope_path='' AND r.status='COMPLETED' AND r.failed_dirs=0)
            THEN 'complete'
            ELSE COALESCE((SELECT CASE
                    WHEN r.status='CANCELLED' THEN 'cancelled'
                    WHEN r.status='COMPLETED' AND r.failed_dirs=0 AND r.scope_path<>'' THEN 'sampled'
                    WHEN r.status='ABORTED_ERROR' OR r.failed_dirs>0 THEN 'failed'
                    ELSE 'unconfirmed' END
                FROM sync_runs r WHERE r.task_id=t.id AND r.mode='FULL' AND r.scope_kind='subtree'
                ORDER BY r.run_seq DESC LIMIT 1),'unconfirmed') END,
        'output_catchup',CASE WHEN t.needs_output_catchup THEN (SELECT jsonb_agg(path ORDER BY path) FROM jsonb_object_keys(t.catchup_dirs) AS paths(path)) END,
        'output_review',t.needs_output_catchup AND t.catchup_dirs IS NULL,
        'multi_output',t.source_task_id IS NOT NULL OR EXISTS(SELECT 1 FROM sync_tasks output WHERE output.source_task_id=t.id),
        'active_run',a.run,'server_count',COALESCE(b.count,0)::text,'bound_servers',COALESCE(b.servers,'[]'::jsonb),
        'conflict_count',COALESCE(f.conflicts,0)::text,'pending_delete_count',COALESCE(p.count,0)::text,
        'events_pending',COALESCE(j.pending,0)::text,'events_needs_review',COALESCE(j.review,0)::text,
        'prewarm_enabled',COALESCE(pw.enabled,false),'prewarm_auto_new',COALESCE(pw.auto_new,false),
        'prewarm_manual_requested',COALESCE(pw.manual_requested,false),
        'prewarm_status',COALESCE(NULLIF(pw.state->>'status',''),'IDLE'),
        'prewarm_automatic_pending',COALESCE(pwq.pending,0)::text)
    FROM sync_tasks t LEFT JOIN files f ON f.task_id=t.id LEFT JOIN pending p ON p.task_id=t.id LEFT JOIN bindings b ON b.task_id=t.id
    LEFT JOIN jobs j ON j.task_id=t.id LEFT JOIN task_prewarm pw ON pw.task_id=t.id LEFT JOIN prewarm_q pwq ON pwq.task_id=t.id
    LEFT JOIN active a ON a.task_id=t.id WHERE (($1::uuid IS NULL) OR t.id=$1)").bind(task).fetch_all(pool).await?;
    Ok(rows.into_iter().collect())
}
/// No credentials, path details, checkpoints or issue arrays enter the resident snapshot.
pub async fn overview(pool: &PgPool) -> Result<serde_json::Value> {
    Ok(sqlx::query_scalar("WITH alerts AS (
        SELECT CASE WHEN status='REAUTH_REQUIRED' THEN 'reauth_required' ELSE 'token_expiring' END AS kind,'account' AS entity_type,id AS entity_id,name AS entity_name,1::bigint AS count,refresh_token_expires_at AS expires_at
        FROM accounts WHERE status='REAUTH_REQUIRED' OR refresh_token_expires_at <= NOW()+INTERVAL '30 days'
        UNION ALL SELECT 'organizer_needs_review','organizer_execution',e.id,r.name,1,NULL
        FROM organizer_executions e JOIN organizer_rules r ON r.id=e.rule_id
        WHERE e.status='NEEDS_REVIEW' AND NOT EXISTS
            (SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=e.id)
        UNION ALL SELECT 'pending_deletes','task',t.id,t.name,COUNT(*),NULL FROM pending_deletes p JOIN sync_tasks t ON t.id=p.task_id WHERE p.resolution='PENDING' GROUP BY t.id
        UNION ALL SELECT 'conflict_files','task',t.id,t.name,COUNT(*),NULL FROM media_files f JOIN sync_tasks t ON t.id=f.task_id WHERE f.status IN ('CONFLICT_CREATE','CONFLICT_MOVE') GROUP BY t.id
        UNION ALL SELECT 'events_needs_review','task',t.id,t.name,COUNT(*),NULL FROM task_event_jobs j JOIN sync_tasks t ON t.id=j.task_id WHERE j.needs_review GROUP BY t.id
        UNION ALL SELECT 'events_coverage_gap','account',a.id,a.name,1,NULL FROM account_event_sources s JOIN accounts a ON a.id=s.account_id WHERE s.coverage_gap
    ), recent AS (SELECT id,task_id,run_seq,mode,status,cancel_requested,started_at,finished_at,failed_dirs,'{}'::jsonb AS stats,scope_path FROM sync_runs ORDER BY started_at DESC,id DESC LIMIT 10)
    SELECT jsonb_build_object('counts',jsonb_build_object(
        'accounts_total',(SELECT COUNT(*)::text FROM accounts),'accounts_reauth_required',(SELECT COUNT(*)::text FROM accounts WHERE status='REAUTH_REQUIRED'),
        'accounts_expiring_soon',(SELECT COUNT(*)::text FROM accounts WHERE refresh_token_expires_at <= NOW()+INTERVAL '30 days'),
        'servers_total',(SELECT COUNT(*)::text FROM media_servers),'tasks_total',(SELECT COUNT(*)::text FROM sync_tasks),
        'active_runs',(SELECT COUNT(*)::text FROM sync_runs WHERE status IN ('RUNNING','PAUSED_COOLDOWN')),
        'pending_deletes',(SELECT COUNT(*)::text FROM pending_deletes WHERE resolution='PENDING'),
        'conflict_files',(SELECT COUNT(*)::text FROM media_files WHERE status IN ('CONFLICT_CREATE','CONFLICT_MOVE')),
        'events_pending',(SELECT COUNT(*)::text FROM task_event_jobs WHERE pending),'events_needs_review',(SELECT COUNT(*)::text FROM task_event_jobs WHERE needs_review),
        'organizer_needs_review',(SELECT COUNT(*)::text FROM alerts WHERE kind='organizer_needs_review'),
        'events_coverage_gap',(SELECT COUNT(*)::text FROM account_event_sources WHERE coverage_gap)),
        'alerts',COALESCE((SELECT jsonb_agg(to_jsonb(a)||jsonb_build_object('count',a.count::text) ORDER BY kind,entity_id) FROM alerts a),'[]'::jsonb),
        'recent_runs',COALESCE((SELECT jsonb_agg(to_jsonb(r) ORDER BY started_at DESC,id DESC) FROM recent r),'[]'::jsonb))")
        .fetch_one(pool).await?)
}

/// Keep the exact catalog count out of the fast, application-wide overview poll.
pub async fn video_count(pool: &PgPool) -> Result<String> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*)::text FROM media_files WHERE file_category='VIDEO'
                       AND status='ACTIVE' AND local_rel_path IS NOT NULL",
    )
    .fetch_one(pool)
    .await?)
}

/// Read current account availability even when the catalog count is cached.
pub async fn home_metrics(pool: &PgPool) -> Result<serde_json::Value> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object(
           'accounts',COALESCE(jsonb_agg(jsonb_build_object(
             'id',a.id,'name',a.name,'active',a.status='ACTIVE',
             'events',COALESCE(s.enabled,false)) ORDER BY a.name,a.id),'[]'::jsonb))
         FROM accounts a LEFT JOIN account_event_sources s ON s.account_id=a.id",
    )
    .fetch_one(pool)
    .await?)
}

/// Registration order (UUIDv7), unaffected by subsequent scans.
pub async fn recent_videos(pool: &PgPool) -> Result<Vec<serde_json::Value>> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object('id',f.id,'task_id',t.id,'library',t.name,
            'path',f.local_rel_path,'created_at',f.created_at)
         FROM media_files f JOIN sync_tasks t ON t.id=f.task_id
         WHERE f.file_category='VIDEO' AND f.status='ACTIVE' AND f.local_rel_path IS NOT NULL
           ORDER BY f.id DESC LIMIT 6",
    )
    .fetch_all(pool)
    .await?)
}

/// Executions use UUIDv7. Read only summary fields, never plans or journals.
pub async fn recent_organizing(pool: &PgPool) -> Result<Vec<serde_json::Value>> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object('id',e.id,'rule',r.name,'status',e.status,'updated_at',e.updated_at)
         FROM organizer_executions e JOIN organizer_rules r ON r.id=e.rule_id
         WHERE e.environment <> 'OFFLINE' ORDER BY e.id DESC LIMIT 6",
    )
    .fetch_all(pool)
    .await?)
}

/// Validate process-local download snapshots without reading any credentials.
pub async fn active_download_versions(pool: &PgPool) -> Result<HashMap<Uuid, i64>> {
    let rows = sqlx::query_as("SELECT id,token_version FROM accounts WHERE status='ACTIVE'")
        .fetch_all(pool)
        .await?;
    Ok(rows.into_iter().collect())
}

/// Only report the exact run that last observed this version of the file.
/// A later manual scan or history retention can remove the organizer link.
pub async fn file_observation(
    pool: &PgPool,
    id: Uuid,
    version: i64,
) -> Result<Option<serde_json::Value>> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object('run_id',r.id,'status',r.status,'execution_id',o.execution_id)
         FROM media_files f JOIN sync_runs r ON r.task_id=f.task_id AND r.run_seq=f.last_seen_run_seq
         LEFT JOIN organizer_sync_requests o ON o.id=r.id AND o.sync_run_id=r.id AND o.task_id=r.task_id
         WHERE f.id=$1 AND f.row_version=$2",
    ).bind(id).bind(version).fetch_optional(pool).await?)
}
