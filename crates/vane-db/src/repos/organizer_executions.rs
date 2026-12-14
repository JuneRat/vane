//! CAS journal checkpoints, each committed independently of all external HTTP.
use crate::{DbError, error::Result};
use sqlx::PgPool;
use uuid::Uuid;
use vane_organizer::{
    ExecutionJournal, ExecutionSnapshot, OrganizerPlan, enums::OrganizerControlKind,
    enums::OrganizerExecutionEnvironment, enums::OrganizerExecutionStatus,
};

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    preview_run_id: Uuid,
    rule_id: Uuid,
    status: String,
    environment: String,
    cancel_requested: bool,
    revision: i64,
    state_hash: String,
    state_json: serde_json::Value,
}
pub struct StoredExecution {
    pub journal: ExecutionJournal,
    pub revision: i64,
    pub plan: OrganizerPlan,
    pub environment: OrganizerExecutionEnvironment,
    pub cancel_requested: bool,
}

async fn validated(pool: &PgPool, row: Row) -> Result<StoredExecution> {
    let (rule, plan) = super::organizer::get_plan(pool, row.preview_run_id)
        .await?
        .ok_or_else(|| DbError::invariant("execution preview disappeared"))?;
    restore(row, rule, plan)
}

fn restore(row: Row, rule: Uuid, plan: OrganizerPlan) -> Result<StoredExecution> {
    let snapshot: ExecutionSnapshot = serde_json::from_value(row.state_json)?;
    if snapshot.execution_id != row.id.to_string()
        || snapshot.preview_run_id != row.preview_run_id.to_string()
        || snapshot.rule_id != row.rule_id.to_string()
        || rule != row.rule_id
        || snapshot.status != row.status.parse::<OrganizerExecutionStatus>()?
        || row.revision < 0
    {
        return Err(DbError::invariant("execution journal row binding mismatch"));
    }
    let journal = ExecutionJournal::restore(&plan, snapshot)?;
    if journal.hash()? != row.state_hash {
        return Err(DbError::invariant("execution journal hash mismatch"));
    }
    Ok(StoredExecution {
        journal,
        revision: row.revision,
        plan,
        environment: row.environment.parse()?,
        cancel_requested: row.cancel_requested,
    })
}
#[derive(sqlx::FromRow)]
struct HistoryRow {
    #[sqlx(flatten)]
    execution: Row,
    #[sqlx(flatten)]
    plan: super::organizer::PlanRow,
    closure: Option<ClosureRow>,
}

type ClosureRow = (
    i64,
    i64,
    String,
    serde_json::Value,
    Option<serde_json::Value>,
);

/// Read each journal, its preview and any closure at the same snapshot.
pub async fn history(
    pool: &PgPool,
    rule: Uuid,
) -> Result<
    Vec<(
        StoredExecution,
        Option<vane_organizer::ExecutionDisposition>,
    )>,
> {
    let rows=sqlx::query_as::<_,HistoryRow>(
        "SELECT e.id,e.preview_run_id,e.rule_id,e.status,e.environment,e.cancel_requested,
                e.revision,e.state_hash,e.state_json,
                p.rule_id AS plan_rule_id,p.mode,p.status AS plan_status,p.plan_hash,p.plan_json,
                CASE WHEN d.execution_id IS NOT NULL THEN
                    ROW(d.expected_revision,d.closed_revision,d.journal_hash,d.disposition,
                        (SELECT final.detail_json FROM organizer_execution_checkpoints prior
                         JOIN organizer_execution_checkpoints final ON final.execution_id=prior.execution_id
                         WHERE prior.execution_id=e.id AND prior.revision=d.expected_revision
                           AND final.revision=d.closed_revision AND prior.state_hash=d.journal_hash
                           AND final.state_hash=d.journal_hash AND prior.status=e.status AND final.status=e.status))
                END AS closure
         FROM organizer_executions e
         LEFT JOIN organizer_runs p ON p.id=e.preview_run_id
         LEFT JOIN organizer_execution_dispositions d ON d.execution_id=e.id
         WHERE e.rule_id=$1 ORDER BY e.created_at DESC,e.id DESC LIMIT 50"
    ).bind(rule).fetch_all(pool).await?;
    rows.into_iter()
        .map(|row| {
            let (plan_rule, plan) = super::organizer::restore_plan(row.plan)?;
            let stored = restore(row.execution, plan_rule, plan)?;
            let disposition = match row.closure {
                None => None,
                Some((expected, closed, hash, value, detail)) => {
                    let d = super::organizer_dispositions::restore(
                        &stored, expected, closed, &hash, value,
                    )?;
                    if detail != Some(serde_json::json!({"disposition":d.snapshot()})) {
                        return Err(DbError::invariant("disposition audit mismatch"));
                    }
                    Some(d)
                }
            };
            Ok((stored, disposition))
        })
        .collect()
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<StoredExecution>> {
    let Some(row)=sqlx::query_as::<_,Row>("SELECT id,preview_run_id,rule_id,status,environment,cancel_requested,revision,state_hash,state_json FROM organizer_executions WHERE id=$1").bind(id).fetch_optional(pool).await? else {return Ok(None)};
    Ok(Some(validated(pool, row).await?))
}

pub async fn for_preview(pool: &PgPool, id: Uuid) -> Result<Option<StoredExecution>> {
    let Some(row)=sqlx::query_as::<_,Row>("SELECT id,preview_run_id,rule_id,status,environment,cancel_requested,revision,state_hash,state_json FROM organizer_executions WHERE preview_run_id=$1").bind(id).fetch_optional(pool).await? else {return Ok(None)};
    Ok(Some(validated(pool, row).await?))
}

pub async fn insert(pool: &PgPool, plan: &OrganizerPlan, journal: &ExecutionJournal) -> Result<()> {
    insert_in(pool, plan, journal, OrganizerExecutionEnvironment::Offline).await
}

pub async fn insert_in(
    pool: &PgPool,
    plan: &OrganizerPlan,
    journal: &ExecutionJournal,
    environment: OrganizerExecutionEnvironment,
) -> Result<()> {
    insert_with_claims(pool, plan, journal, environment, &[]).await
}

pub async fn insert_with_claims(
    pool: &PgPool,
    plan: &OrganizerPlan,
    journal: &ExecutionJournal,
    environment: OrganizerExecutionEnvironment,
    claims: &[Uuid],
) -> Result<()> {
    insert_bounded(
        pool,
        plan,
        journal,
        environment,
        claims,
        vane_core::resources::ResourceParams::default().organizer_unfinished,
    )
    .await
}

/// Serialize new journals with policy publication. Existing unresolved writes remain protected.
/// Capacity reductions never remove records and never block explicit recovery of old work.
pub async fn insert_bounded(
    pool: &PgPool,
    plan: &OrganizerPlan,
    journal: &ExecutionJournal,
    environment: OrganizerExecutionEnvironment,
    claims: &[Uuid],
    fallback: usize,
) -> Result<()> {
    if !(1..=1024).contains(&fallback) {
        return Err(DbError::invariant("invalid organizer capacity"));
    }

    if claims.len() > 1024 {
        return Err(DbError::invariant("organizer claims exceed bound"));
    }
    let s = journal.snapshot();
    ExecutionJournal::restore(plan, s.clone())?;
    let preview = Uuid::parse_str(&s.preview_run_id)
        .map_err(|_| DbError::invariant("invalid preview UUID"))?;
    let (rule, saved) = super::organizer::get_plan(pool, preview)
        .await?
        .ok_or_else(|| DbError::invariant("missing preview"))?;
    if saved.hash() != plan.hash() || rule.to_string() != s.rule_id {
        return Err(DbError::invariant("execution preview mismatch"));
    }
    if s.status != OrganizerExecutionStatus::Pending {
        return Err(DbError::invariant("journal must start pending"));
    }
    let id = Uuid::parse_str(&s.execution_id)
        .map_err(|_| DbError::invariant("invalid execution UUID"))?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT revision FROM route_config_state WHERE singleton=TRUE FOR UPDATE")
        .execute(&mut *tx)
        .await?;
    let saved: Option<String> =
        sqlx::query_scalar("SELECT value FROM application_settings WHERE key='resources'")
            .fetch_optional(&mut *tx)
            .await?;
    let limit = saved
        .map(|value| serde_json::from_str::<vane_core::resources::ResourcePolicy>(&value))
        .transpose()?
        .map_or(fallback, |policy| policy.params().organizer_unfinished);
    let used: i64 = sqlx::query_scalar("SELECT count(*) FROM (SELECT e.id FROM organizer_executions e WHERE e.status<>'COMPLETED' AND NOT EXISTS(SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=e.id) LIMIT $1) pending")
        .bind(limit as i64).fetch_one(&mut *tx).await?;
    if used >= limit as i64 {
        return Err(DbError::OrganizerCapacity);
    }
    let current_rule = super::organizer::get_for_share(&mut tx, rule)
        .await?
        .ok_or_else(|| DbError::invariant("organizer rule missing"))?
        .rule()?;
    if !current_rule.runnable() {
        return Err(DbError::invariant("organizer rule is inactive"));
    }
    let superseded: Option<String> = sqlx::query_scalar(
        "SELECT stats_json->>'superseded_by' FROM organizer_runs WHERE id=$1 FOR UPDATE",
    )
    .bind(preview)
    .fetch_one(&mut *tx)
    .await?;
    if superseded.is_some() {
        return Err(DbError::invariant("organizer preview was superseded"));
    }
    sqlx::query("INSERT INTO organizer_executions(id,preview_run_id,rule_id,status,state_hash,state_json,environment) VALUES ($1,$2,$3,$4,$5,$6,$7)")
        .bind(id).bind(preview).bind(rule).bind(s.status.as_str()).bind(journal.hash()?).bind(serde_json::to_value(s)?).bind(environment.as_str()).execute(&mut *tx).await?;
    append_checkpoint(&mut tx, id, serde_json::to_value(s)?).await?;
    if environment == OrganizerExecutionEnvironment::Open115 {
        let rule = super::organizer::get_for_share(&mut tx, rule)
            .await?
            .ok_or_else(|| DbError::invariant("organizer claim rule missing"))?
            .rule()?;
        sqlx::query("INSERT INTO organizer_claim_scopes(execution_id,account_id,root_id,root_path) VALUES($1,$2,$3,$4)")
            .bind(id).bind(Uuid::parse_str(&rule.params().account_id).map_err(|_| DbError::invariant("invalid claim account"))?)
            .bind(&rule.params().target_dir_id).bind(&rule.params().target_dir_path).execute(&mut *tx).await?;
        for task in claims {
            sqlx::query("INSERT INTO organizer_task_claims(execution_id,task_id) VALUES($1,$2)")
                .bind(id)
                .bind(task)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// The composition root supplies the immutable materialization policy revision.
pub async fn checkpoint(
    pool: &PgPool,
    plan: &OrganizerPlan,
    journal: &ExecutionJournal,
    revision: i64,
    library_policy: &str,
) -> Result<i64> {
    ExecutionJournal::restore(plan, journal.snapshot().clone())?;
    if revision < 0 {
        return Err(DbError::invariant("invalid journal revision"));
    }
    let s = journal.snapshot();
    let id = Uuid::parse_str(&s.execution_id)
        .map_err(|_| DbError::invariant("invalid execution UUID"))?;
    let old = get(pool, id)
        .await?
        .ok_or_else(|| DbError::invariant("execution disappeared"))?;
    if old.revision != revision || old.plan.hash() != plan.hash() {
        return Err(DbError::invariant("execution journal changed concurrently"));
    }
    old.journal.validate_successor(journal)?;
    let mut tx = pool.begin().await?;
    let updated=sqlx::query_scalar::<_,i64>("UPDATE organizer_executions SET status=$1,state_hash=$2,state_json=$3,revision=revision+1,updated_at=now() WHERE id=$4 AND revision=$5 AND NOT EXISTS(SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=organizer_executions.id) AND environment=$8 AND preview_run_id::text=$6 AND rule_id::text=$7 RETURNING revision")
        .bind(s.status.as_str()).bind(journal.hash()?).bind(serde_json::to_value(s)?).bind(id).bind(revision).bind(&s.preview_run_id).bind(&s.rule_id).bind(old.environment.as_str()).fetch_optional(&mut *tx).await?;
    let updated =
        updated.ok_or_else(|| DbError::invariant("execution journal changed concurrently"))?;
    let changes: Vec<_> = old.journal.snapshot().steps.iter().zip(&s.steps).enumerate()
        .filter(|(_, (a,b))| a != b)
        .map(|(index, (previous, next))| serde_json::json!({"index":index,"previous":previous,"next":next})).collect();
    append_checkpoint(
        &mut tx,
        id,
        serde_json::json!({"failure":s.failure,"step_changes":changes}),
    )
    .await?;
    if s.status == OrganizerExecutionStatus::Completed {
        super::organizer_sync::capture(&mut tx, plan, journal, old.environment, library_policy)
            .await?;
    }
    tx.commit().await?;
    Ok(updated)
}

pub(super) async fn append_checkpoint(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    detail: serde_json::Value,
) -> Result<()> {
    sqlx::query("INSERT INTO organizer_execution_checkpoints(execution_id,revision,status,state_hash,detail_json) SELECT id,revision,status,state_hash,$2 FROM organizer_executions WHERE id=$1")
        .bind(id).bind(detail).execute(&mut **tx).await?;
    Ok(())
}

/// Cancellation survives worker death. Repeating the request is idempotent.
pub async fn request_cancel(pool: &PgPool, id: Uuid) -> Result<()> {
    let mut tx = pool.begin().await?;
    let changed = sqlx::query("UPDATE organizer_executions SET cancel_requested=true,updated_at=now() WHERE id=$1 AND NOT cancel_requested AND status <> ALL($2::text[])")
        .bind(id).bind(vec![OrganizerExecutionStatus::Completed.as_str(),OrganizerExecutionStatus::Failed.as_str()]).execute(&mut *tx).await?.rows_affected();
    if changed > 0 {
        sqlx::query("INSERT INTO organizer_execution_controls(execution_id,kind) VALUES($1,$2)")
            .bind(id)
            .bind(OrganizerControlKind::CancelRequested.as_str())
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Only the owner of both organizer locks may call this for explicit resume.
pub async fn request_resume(pool: &PgPool, id: Uuid) -> Result<()> {
    let mut tx = pool.begin().await?;
    let changed = sqlx::query(
        "UPDATE organizer_executions SET cancel_requested=false,updated_at=now() WHERE id=$1 AND NOT EXISTS(SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=organizer_executions.id)",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?.rows_affected();
    if changed != 1 {
        return Err(DbError::invariant("closed execution cannot resume"));
    }
    sqlx::query("INSERT INTO organizer_execution_controls(execution_id,kind) VALUES($1,$2)")
        .bind(id)
        .bind(OrganizerControlKind::ResumeRequested.as_str())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn cancel_requested(pool: &PgPool, id: Uuid) -> Result<bool> {
    sqlx::query_scalar("SELECT cancel_requested FROM organizer_executions WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| DbError::invariant("execution disappeared"))
}

/// Bounded audit page. Each revision carries one transition, not a copy of the entire tree.
pub async fn audit(
    pool: &PgPool,
    id: Uuid,
    after_revision: i64,
    limit: i64,
) -> Result<serde_json::Value> {
    if after_revision < -1 || !(1..=100).contains(&limit) {
        return Err(DbError::invariant("invalid organizer audit page"));
    }
    let checkpoints: serde_json::Value = sqlx::query_scalar("SELECT COALESCE(jsonb_agg(jsonb_build_object('revision',revision::text,'status',status,'state_hash',state_hash,'detail',detail_json,'details_archived_at',details_archived_at,'recorded_at',recorded_at) ORDER BY revision),'[]'::jsonb) FROM (SELECT * FROM organizer_execution_checkpoints WHERE execution_id=$1 AND revision>$2 ORDER BY revision LIMIT $3) page").bind(id).bind(after_revision).bind(limit).fetch_one(pool).await?;
    let controls: serde_json::Value = sqlx::query_scalar("SELECT COALESCE(jsonb_agg(jsonb_build_object('kind',kind,'recorded_at',recorded_at) ORDER BY recorded_at,id),'[]'::jsonb) FROM (SELECT * FROM organizer_execution_controls WHERE execution_id=$1 ORDER BY recorded_at DESC,id DESC LIMIT 100) page").bind(id).fetch_one(pool).await?;
    let next = checkpoints
        .as_array()
        .and_then(|v| v.last())
        .and_then(|v| v.get("revision"))
        .cloned();
    Ok(serde_json::json!({"checkpoints":checkpoints,"controls":controls,"next_revision":next}))
}

/// Complete journals retain their plan, current/initial facts and every revision
/// hash. Only intermediate transition payloads may be compacted, 1000 per pass.
pub async fn prune_audit_details(pool: &PgPool, days: u32, count: u32) -> Result<u64> {
    if days > 36500 || count > 10_000_000 {
        return Err(DbError::invariant("invalid history retention bounds"));
    }
    if days == 0 && count == 0 {
        return Ok(0);
    }
    let candidate: Option<Uuid> = sqlx::query_scalar("WITH ranked AS (
        SELECT id,row_number() OVER(PARTITION BY rule_id ORDER BY updated_at DESC,id DESC) AS rank FROM organizer_executions WHERE status='COMPLETED'
    ) SELECT e.id FROM organizer_executions e JOIN ranked k ON k.id=e.id
    WHERE (($1>0 AND e.updated_at<NOW()-make_interval(days=>$1)) OR ($2>0 AND k.rank>$2))
    AND EXISTS(SELECT 1 FROM organizer_execution_checkpoints c WHERE c.execution_id=e.id AND c.revision>(SELECT min(revision) FROM organizer_execution_checkpoints WHERE execution_id=e.id) AND c.revision<e.revision AND c.details_archived_at IS NULL)
    AND NOT EXISTS(SELECT 1 FROM organizer_sync_requests s LEFT JOIN library_requests q ON q.id=s.id WHERE s.execution_id=e.id AND
        (s.status='NEEDS_REVIEW' OR (s.status IN ('PENDING','ACCEPTED') AND (q.id IS NULL OR q.status NOT IN ('succeeded','failed','cancelled')))))
    ORDER BY e.updated_at,e.id LIMIT 1")
        .bind(days as i32).bind(i64::from(count)).fetch_optional(pool).await?;
    let Some(id) = candidate else {
        return Ok(0);
    };
    let saved = get(pool, id)
        .await?
        .ok_or_else(|| DbError::invariant("archive execution missing"))?;
    if saved.journal.snapshot().status != OrganizerExecutionStatus::Completed {
        return Err(DbError::invariant("archive execution not complete"));
    }
    let n=sqlx::query("UPDATE organizer_execution_checkpoints SET detail_json='{\"archived\":true}',details_archived_at=now() WHERE (execution_id,revision) IN (
        SELECT c.execution_id,c.revision FROM organizer_execution_checkpoints c JOIN organizer_executions e ON e.id=c.execution_id
        WHERE e.id=$1 AND e.status='COMPLETED' AND e.revision=$2 AND e.state_hash=$3
        AND c.revision>(SELECT min(revision) FROM organizer_execution_checkpoints WHERE execution_id=e.id)
        AND c.revision<e.revision AND c.details_archived_at IS NULL ORDER BY c.revision LIMIT 1000 FOR UPDATE OF c SKIP LOCKED)")
        .bind(id).bind(saved.revision).bind(saved.journal.hash()?).execute(pool).await?.rows_affected();
    Ok(n)
}

/// Caller holds the root registry guard. Component boundaries avoid prefix aliases.
pub async fn affected_tasks(pool: &PgPool, rule: Uuid) -> Result<Vec<Uuid>> {
    let tasks = sqlx::query_scalar("SELECT t.id FROM sync_tasks t JOIN organizer_rules r ON r.account_id=t.account_id WHERE r.id=$1 AND (t.remote_root_path='/' OR t.remote_root_path=r.target_dir_path OR starts_with(r.target_dir_path,t.remote_root_path||'/') OR starts_with(t.remote_root_path,r.target_dir_path||'/')) ORDER BY t.id LIMIT 1025")
        .bind(rule).fetch_all(pool).await?;
    if tasks.len() > 1024 {
        return Err(DbError::invariant("organizer claims exceed bound"));
    }
    Ok(tasks)
}

pub async fn claims(pool: &PgPool, execution: Uuid) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT task_id FROM organizer_task_claims WHERE execution_id=$1 ORDER BY task_id",
    )
    .bind(execution)
    .fetch_all(pool)
    .await?)
}

/// Validate closure facts through the domain before releasing a persistent claim.
/// Pages bound memory even when closed executions accumulate in history.
pub async fn blocks_task(pool: &PgPool, task: Uuid) -> Result<bool> {
    let mut after: Option<Uuid> = None;
    loop {
        let ids: Vec<Uuid> = sqlx::query_scalar("SELECT e.id FROM organizer_executions e WHERE e.status<>'COMPLETED' AND ($2::uuid IS NULL OR e.id>$2) AND (EXISTS(SELECT 1 FROM organizer_task_claims c WHERE c.execution_id=e.id AND c.task_id=$1) OR EXISTS(SELECT 1 FROM organizer_claim_scopes c JOIN sync_tasks t ON t.account_id=c.account_id WHERE c.execution_id=e.id AND t.id=$1 AND (t.remote_root_path='/' OR t.remote_root_path=c.root_path OR starts_with(c.root_path,t.remote_root_path||'/') OR starts_with(t.remote_root_path,c.root_path||'/')))) ORDER BY e.id LIMIT 128")
            .bind(task).bind(after).fetch_all(pool).await?;
        if ids.is_empty() {
            return Ok(false);
        }
        for id in &ids {
            if super::organizer_dispositions::get(pool, *id)
                .await?
                .is_none()
            {
                return Ok(true);
            }
        }
        after = ids.last().copied();
    }
}

/// Number of protected unfinished records; completed or explicitly disposed records release capacity.
pub async fn unfinished_count(pool: &PgPool) -> Result<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM organizer_executions e WHERE e.status<>'COMPLETED' AND NOT EXISTS(SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=e.id)").fetch_one(pool).await?)
}
