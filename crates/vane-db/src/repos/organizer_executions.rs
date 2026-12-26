//! CAS journal checkpoints, each committed independently of all external HTTP.
use crate::{DbError, error::Result};
use sqlx::PgPool;
use uuid::Uuid;
use vane_organizer::{
    ExecutionJournal, ExecutionSnapshot, OrganizerPlan, enums::OrganizerExecutionEnvironment,
    enums::OrganizerExecutionStatus,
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
    scoped_authorization: bool,
    closure: Option<ClosureRow>,
}

type ClosureRow = (i64, i64, String, serde_json::Value);

/// Read each journal, its preview and any closure at the same snapshot.
pub async fn history(
    pool: &PgPool,
    rule: Uuid,
) -> Result<
    Vec<(
        StoredExecution,
        Option<vane_organizer::ExecutionDisposition>,
        bool,
    )>,
> {
    let rows = sqlx::query_as::<_, HistoryRow>(
        "SELECT e.id,e.preview_run_id,e.rule_id,e.status,e.environment,e.cancel_requested,
                e.revision,e.state_hash,e.state_json,
                p.rule_id AS plan_rule_id,p.mode,p.status AS plan_status,p.plan_hash,p.plan_json,p.scoped_authorization,
                CASE WHEN d.execution_id IS NOT NULL THEN
                    ROW(d.expected_revision,d.closed_revision,d.journal_hash,d.disposition)
                END AS closure
         FROM organizer_executions e
         LEFT JOIN organizer_runs p ON p.id=e.preview_run_id
         LEFT JOIN organizer_execution_dispositions d ON d.execution_id=e.id
         WHERE e.rule_id=$1 ORDER BY e.created_at DESC,e.id DESC LIMIT 50",
    )
    .bind(rule)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            let (plan_rule, plan) = super::organizer::restore_plan(row.plan)?;
            let stored = restore(row.execution, plan_rule, plan)?;
            let disposition = match row.closure {
                None => None,
                Some((expected, closed, hash, value)) => {
                    Some(super::organizer_dispositions::restore(
                        &stored, expected, closed, &hash, value,
                    )?)
                }
            };
            Ok((stored, disposition, row.scoped_authorization))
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
    insert_for_admission(
        pool,
        plan,
        journal,
        environment,
        claims,
        fallback,
        AdmissionSource::Saved,
    )
    .await
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AdmissionSource {
    Draft,
    Saved,
    Automatic { observation: Uuid },
}

pub async fn insert_for_admission(
    pool: &PgPool,
    plan: &OrganizerPlan,
    journal: &ExecutionJournal,
    environment: OrganizerExecutionEnvironment,
    claims: &[Uuid],
    fallback: usize,
    source: AdmissionSource,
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
    let rule = Uuid::parse_str(&s.rule_id)
        .map_err(|_| DbError::invariant("invalid organizer rule UUID"))?;
    let automatic = matches!(source, AdmissionSource::Automatic { .. });
    let changed =
        matches!(source, AdmissionSource::Automatic { observation } if observation != preview);
    let freeze = source == AdmissionSource::Draft || changed;
    if !freeze {
        let (owner, saved) = super::organizer::get_plan(pool, preview)
            .await?
            .ok_or_else(|| DbError::invariant("missing preview"))?;
        if saved.hash() != plan.hash() || owner != rule {
            return Err(DbError::invariant("execution preview mismatch"));
        }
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
    if automatic {
        let current = super::organizer::get_for_share(&mut tx, rule)
            .await?
            .ok_or_else(|| DbError::invariant("missing inbox"))?
            .rule()?;
        let saved = &current.params().config;
        let observed = &plan.snapshot().config;
        if !current.runnable()
            || !saved.auto_execute
            || !observed.auto_execute
            || !matches!((&saved.inbox_baseline, &observed.inbox_baseline),
                (Some(a),Some(b)) if a.revision == b.revision && a.protected == b.protected)
        {
            return Err(DbError::invariant("automatic write authorization changed"));
        }
    }
    // Serialize automatic admission with events arriving during remote preflight.
    if automatic
        && sqlx::query(
            "UPDATE organizer_checks c SET checked_at=now(),attempts=0,
        event_due=CASE WHEN $2 THEN now()+interval '60 seconds' END
        FROM organizer_rules r WHERE r.id=c.rule_id AND c.rule_id=$1 AND c.rule_updated_at=r.updated_at AND c.event_due IS NULL
        AND c.attempts>0 AND c.checked_at IS NULL AND c.stable_hash IS NULL AND r.enabled AND r.retired_at IS NULL RETURNING c.rule_id",
        )
        .bind(rule)
        .bind(changed)
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
    {
        return Err(DbError::invariant("automatic organizer check superseded"));
    }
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
    if !current_rule.runnable() || !current_rule.matches_plan(plan)? {
        return Err(DbError::invariant("organizer rule is inactive"));
    }
    if freeze {
        super::organizer::insert_snapshot(&mut tx, preview, rule, plan).await?;
    } else {
        let superseded: Option<String> = sqlx::query_scalar(
            "SELECT stats_json->>'superseded_by' FROM organizer_runs WHERE id=$1 AND scoped_authorization FOR UPDATE",
        )
        .bind(preview)
        .fetch_one(&mut *tx)
        .await?;
        if superseded.is_some() {
            return Err(DbError::invariant("organizer preview was superseded"));
        }
    }
    sqlx::query("INSERT INTO organizer_executions(id,preview_run_id,rule_id,status,state_hash,state_json,environment) VALUES ($1,$2,$3,$4,$5,$6,$7)")
        .bind(id).bind(preview).bind(rule).bind(s.status.as_str()).bind(journal.hash()?).bind(serde_json::to_value(s)?).bind(environment.as_str()).execute(&mut *tx).await?;
    if environment == OrganizerExecutionEnvironment::Open115 {
        let rule = current_rule.plan_target(plan)?;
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
    if s.status == OrganizerExecutionStatus::Completed {
        super::organizer_sync::capture(&mut tx, plan, journal, old.environment, library_policy)
            .await?;
    }
    tx.commit().await?;
    Ok(updated)
}

/// Cancellation survives worker death. Repeating the request is idempotent.
pub async fn request_cancel(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query("UPDATE organizer_executions SET cancel_requested=true,updated_at=now() WHERE id=$1 AND NOT cancel_requested AND status <> ALL($2::text[])")
        .bind(id)
        .bind(vec![
            OrganizerExecutionStatus::Completed.as_str(),
            OrganizerExecutionStatus::Failed.as_str(),
        ])
        .execute(pool)
        .await?;
    Ok(())
}

/// Only the owner of both organizer locks may call this for explicit resume.
pub async fn request_resume(pool: &PgPool, id: Uuid) -> Result<()> {
    let changed = sqlx::query(
        "UPDATE organizer_executions SET cancel_requested=false,updated_at=now() WHERE id=$1 AND NOT EXISTS(SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=organizer_executions.id)",
    )
    .bind(id)
    .execute(pool)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(DbError::invariant("closed execution cannot resume"));
    }
    Ok(())
}

pub async fn cancel_requested(pool: &PgPool, id: Uuid) -> Result<bool> {
    sqlx::query_scalar("SELECT cancel_requested FROM organizer_executions WHERE id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| DbError::invariant("execution disappeared"))
}

/// Caller holds the root registry guard. Component boundaries avoid prefix aliases.
pub async fn affected_tasks(pool: &PgPool, rule: Uuid, target: Option<&str>) -> Result<Vec<Uuid>> {
    let tasks = sqlx::query_scalar("SELECT t.id FROM sync_tasks t JOIN (SELECT account_id,COALESCE($2,target_dir_path) AS target_dir_path FROM organizer_rules WHERE id=$1) r ON r.account_id=t.account_id WHERE (t.remote_root_path='/' OR t.remote_root_path=r.target_dir_path OR starts_with(r.target_dir_path,t.remote_root_path||'/') OR starts_with(t.remote_root_path,r.target_dir_path||'/')) ORDER BY t.id LIMIT 1025")
        .bind(rule).bind(target).fetch_all(pool).await?;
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
