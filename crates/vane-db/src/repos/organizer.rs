//! Validated organizer rules and immutable dry-run snapshots. No upstream calls.
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_organizer::{
    OrganizerPlan, OrganizerRule, OrganizerRuleConfig, OrganizerRuleParams, PlanSnapshot,
};
use vane_organizer::{enums::OrganizerRunMode, enums::OrganizerRunStatus};

use crate::{DbError, error::Result};

const RULE_COLUMNS: &str = "id, name, account_id, COALESCE(source_dir_id,'') AS source_dir_id, COALESCE(source_dir_path,'') AS source_dir_path, target_dir_id, target_dir_path, trash_dir_id, trash_dir_path, config_json, auto_trigger_sync, enabled, retired_at, created_at, updated_at";

#[derive(Debug, sqlx::FromRow)]
pub struct RuleRow {
    pub enabled: bool,
    pub retired_at: Option<OffsetDateTime>,
    pub id: Uuid,
    pub name: String,
    pub account_id: Uuid,
    pub source_dir_id: String,
    pub source_dir_path: String,
    pub target_dir_id: String,
    pub target_dir_path: String,
    pub trash_dir_id: Option<String>,
    pub trash_dir_path: Option<String>,
    pub config_json: serde_json::Value,
    pub auto_trigger_sync: bool,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
}

impl RuleRow {
    pub fn rule(&self) -> Result<OrganizerRule> {
        let config: OrganizerRuleConfig = serde_json::from_value(self.config_json.clone())?;
        Ok(OrganizerRule::restore_lifecycle(
            OrganizerRuleParams {
                id: self.id.to_string(),
                name: self.name.clone(),
                account_id: self.account_id.to_string(),
                source_dir_id: self.source_dir_id.clone(),
                source_dir_path: self.source_dir_path.clone(),
                target_dir_id: self.target_dir_id.clone(),
                target_dir_path: self.target_dir_path.clone(),
                trash_dir_id: self.trash_dir_id.clone(),
                trash_dir_path: self.trash_dir_path.clone(),
                config,
                auto_trigger_sync: self.auto_trigger_sync,
            },
            self.enabled,
            self.retired_at,
        )?)
    }
}

pub async fn list(pool: &PgPool) -> Result<Vec<RuleRow>> {
    let rows = sqlx::query_as::<_, RuleRow>(&format!(
        "SELECT {RULE_COLUMNS} FROM organizer_rules WHERE retired_at IS NULL ORDER BY name, id LIMIT 513"
    ))
    .fetch_all(pool)
    .await?;
    if rows.len() > 512 {
        return Err(DbError::invariant(
            "organizer rule registry exceeds 512 rules",
        ));
    }
    Ok(rows)
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<RuleRow>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {RULE_COLUMNS} FROM organizer_rules WHERE id=$1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

pub async fn retired_page(pool: &PgPool, after: Option<Uuid>) -> Result<Vec<RuleRow>> {
    Ok(sqlx::query_as(&format!("SELECT {RULE_COLUMNS} FROM organizer_rules WHERE retired_at IS NOT NULL AND ($1::uuid IS NULL OR id>$1) ORDER BY id LIMIT 101"))
        .bind(after).fetch_all(pool).await?)
}

/// Caller holds the organizer session lock; no execution facts or roots change.
pub async fn retire(conn: &mut PgConnection, id: Uuid) -> Result<bool> {
    Ok(sqlx::query("UPDATE organizer_rules SET enabled=false,retired_at=COALESCE(retired_at,now()),updated_at=now() WHERE id=$1")
        .bind(id).execute(conn).await?.rows_affected()==1)
}

/// A runtime switch needs no provider access and cannot revive retirement.
pub async fn set_enabled(pool: &PgPool, id: Uuid, enabled: bool) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE organizer_rules SET enabled=$2,updated_at=now() WHERE id=$1 AND retired_at IS NULL",
    )
    .bind(id)
    .bind(enabled)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

pub async fn save(conn: &mut PgConnection, rule: &OrganizerRule, create: bool) -> Result<()> {
    if rule.retired_at().is_some() {
        return Err(DbError::invariant("retired rule cannot be saved as active"));
    }
    let p = rule.params();
    let sql = if create {
        "INSERT INTO organizer_rules (id,name,account_id,source_dir_id,source_dir_path,target_dir_id,target_dir_path,trash_dir_id,trash_dir_path,config_json,auto_trigger_sync,enabled) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)"
    } else {
        "UPDATE organizer_rules SET name=$2,account_id=$3,source_dir_id=$4,source_dir_path=$5,target_dir_id=$6,target_dir_path=$7,trash_dir_id=$8,trash_dir_path=$9,config_json=$10,auto_trigger_sync=$11,enabled=$12,updated_at=now() WHERE id=$1 AND retired_at IS NULL"
    };
    let id =
        Uuid::parse_str(&p.id).map_err(|_| DbError::invariant("invalid organizer rule UUID"))?;
    let account = Uuid::parse_str(&p.account_id)
        .map_err(|_| DbError::invariant("invalid organizer account UUID"))?;
    let result = sqlx::query(sql)
        .bind(id)
        .bind(&p.name)
        .bind(account)
        .bind((!rule.manual()).then_some(&p.source_dir_id))
        .bind((!rule.manual()).then_some(&p.source_dir_path))
        .bind(&p.target_dir_id)
        .bind(&p.target_dir_path)
        .bind(&p.trash_dir_id)
        .bind(&p.trash_dir_path)
        .bind(serde_json::to_value(&p.config)?)
        .bind(p.auto_trigger_sync)
        .bind(rule.runnable())
        .execute(conn)
        .await?;
    if result.rows_affected() != 1 {
        return Err(DbError::invariant("organizer rule disappeared"));
    }
    Ok(())
}

pub async fn delete(conn: &mut PgConnection, id: Uuid) -> Result<bool> {
    Ok(sqlx::query("DELETE FROM organizer_rules WHERE id=$1")
        .bind(id)
        .execute(conn)
        .await?
        .rows_affected()
        == 1)
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RootRecord {
    pub kind: String,
    pub id: Uuid,
    pub source_id: String,
    pub target_id: Option<String>,
    pub trash_id: Option<String>,
}

/// Identical registry read before HTTP and under the short root-registry transaction.
pub async fn roots(conn: &mut PgConnection, account: Uuid) -> Result<Vec<RootRecord>> {
    let rows=sqlx::query_as::<_,RootRecord>("SELECT 'task' AS kind,id,remote_root_id AS source_id,NULL::text AS target_id,NULL::text AS trash_id FROM sync_tasks WHERE account_id=$1 UNION ALL SELECT CASE WHEN source_dir_id IS NULL THEN 'policy' ELSE 'organizer' END,id,COALESCE(source_dir_id,target_dir_id),target_dir_id,trash_dir_id FROM organizer_rules WHERE account_id=$1 ORDER BY kind,id LIMIT 1025")
        .bind(account).fetch_all(conn).await?;
    if rows.len() > 1024 {
        return Err(DbError::invariant("directory registry exceeds work limit"));
    }
    Ok(rows)
}

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct RunSummary {
    pub run_id: Uuid,
    pub rule_id: Uuid,
    pub mode: String,
    pub status: String,
    pub stats: serde_json::Value,
    #[serde(serialize_with = "timestamp")]
    pub started_at: OffsetDateTime,
}

fn timestamp<S: serde::Serializer>(
    time: &OffsetDateTime,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    serializer.serialize_str(
        &time
            .format(&time::format_description::well_known::Rfc3339)
            .map_err(serde::ser::Error::custom)?,
    )
}

pub async fn recent(pool: &PgPool, ids: &[Uuid]) -> Result<Vec<RunSummary>> {
    Ok(sqlx::query_as("SELECT DISTINCT ON(rule_id) id AS run_id,rule_id,mode,status,stats_json AS stats,started_at FROM organizer_runs WHERE rule_id=ANY($1) ORDER BY rule_id,started_at DESC,id DESC").bind(ids).fetch_all(pool).await?)
}

pub async fn save_plan(pool: &PgPool, rule: Uuid, plan: &OrganizerPlan) -> Result<Uuid> {
    save_plan_inner(pool, rule, plan, None).await
}

pub async fn save_successor(
    pool: &PgPool,
    rule: Uuid,
    parent: Uuid,
    plan: &OrganizerPlan,
) -> Result<Uuid> {
    save_plan_inner(pool, rule, plan, Some(parent)).await
}

async fn save_plan_inner(
    pool: &PgPool,
    rule: Uuid,
    plan: &OrganizerPlan,
    parent: Option<Uuid>,
) -> Result<Uuid> {
    let mut tx = pool.begin().await?;
    let current = get_for_share(&mut tx, rule)
        .await?
        .ok_or_else(|| DbError::invariant("organizer rule missing"))?
        .rule()?;
    if !current.runnable() {
        return Err(DbError::invariant("organizer rule is inactive"));
    }

    if plan
        .snapshot()
        .binding
        .as_ref()
        .is_none_or(|b| b.rule_id != rule.to_string())
    {
        return Err(DbError::invariant("organizer plan rule mismatch"));
    }
    if !current.matches_plan(plan)? {
        return Err(DbError::invariant("organizer rule changed"));
    }
    if let Some(parent) = parent {
        let original: Option<(Uuid, serde_json::Value, String)> = sqlx::query_as(
            "SELECT rule_id,stats_json,plan_hash FROM organizer_runs WHERE id=$1 FOR UPDATE",
        )
        .bind(parent)
        .fetch_optional(&mut *tx)
        .await?;
        let (owner, stats, _) =
            original.ok_or_else(|| DbError::invariant("original naming plan missing"))?;
        let consumed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM organizer_executions WHERE preview_run_id=$1)",
        )
        .bind(parent)
        .fetch_one(&mut *tx)
        .await?;
        if owner != rule || !stats["superseded_by"].is_null() || consumed {
            return Err(DbError::invariant(
                "original naming plan is consumed or superseded",
            ));
        }
    }
    let snapshot = serde_json::to_value(plan.snapshot())?;
    // Round-trip validation fences callers and catches accidental snapshot corruption.
    OrganizerPlan::restore(plan.snapshot().clone(), plan.hash())?;
    let stats = serde_json::json!({"items":plan.items().len(),"ready":plan.items().iter().filter(|i| i.status()==vane_organizer::ItemStatus::Ready).count()});
    let id = sqlx::query_scalar("INSERT INTO organizer_runs (rule_id,mode,status,plan_hash,plan_json,stats_json,finished_at) VALUES ($1,$2,$3,$4,$5,$6,now()) RETURNING id")
        .bind(rule).bind(OrganizerRunMode::DryRun.as_str()).bind(OrganizerRunStatus::Planned.as_str()).bind(plan.hash()).bind(snapshot).bind(stats).fetch_one(&mut *tx).await?;
    if let Some(parent) = parent {
        sqlx::query("UPDATE organizer_runs SET stats_json=stats_json || jsonb_build_object('superseded_by',$2::uuid::text) WHERE id=$1").bind(parent).bind(id).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(id)
}

#[derive(sqlx::FromRow)]
pub(super) struct PlanRow {
    #[sqlx(rename = "plan_rule_id")]
    rule_id: Uuid,
    mode: String,
    #[sqlx(rename = "plan_status")]
    status: String,
    plan_hash: String,
    plan_json: serde_json::Value,
}

pub async fn get_plan(pool: &PgPool, id: Uuid) -> Result<Option<(Uuid, OrganizerPlan)>> {
    let Some(row) = sqlx::query_as::<_, PlanRow>(
        "SELECT rule_id AS plan_rule_id,mode,status AS plan_status,plan_hash,plan_json FROM organizer_runs WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    restore_plan(row).map(Some)
}

pub(super) fn restore_plan(row: PlanRow) -> Result<(Uuid, OrganizerPlan)> {
    if row.mode.parse::<OrganizerRunMode>()? != OrganizerRunMode::DryRun
        || row.status.parse::<OrganizerRunStatus>()? != OrganizerRunStatus::Planned
    {
        return Err(DbError::invariant("unsupported organizer run state"));
    }
    let snapshot: PlanSnapshot = serde_json::from_value(row.plan_json)?;
    let plan = OrganizerPlan::restore(snapshot, &row.plan_hash)?;
    if plan
        .snapshot()
        .binding
        .as_ref()
        .is_none_or(|b| b.rule_id != row.rule_id.to_string())
    {
        return Err(DbError::invariant("organizer plan binding mismatch"));
    }
    Ok((row.rule_id, plan))
}

/// Capture preferences inside the final journal transaction, after acquiring
/// the organizer and root-registry session locks. No external calls here.
pub(super) async fn get_for_share(conn: &mut PgConnection, id: Uuid) -> Result<Option<RuleRow>> {
    Ok(sqlx::query_as(&format!(
        "SELECT {RULE_COLUMNS} FROM organizer_rules WHERE id=$1 FOR SHARE"
    ))
    .bind(id)
    .fetch_optional(conn)
    .await?)
}

/// An edited plan remains readable but cannot start another execution.
pub async fn superseded_by(pool: &PgPool, id: Uuid) -> Result<Option<Uuid>> {
    let value: Option<String> =
        sqlx::query_scalar("SELECT stats_json->>'superseded_by' FROM organizer_runs WHERE id=$1")
            .bind(id)
            .fetch_optional(pool)
            .await?
            .flatten();
    value
        .map(|v| Uuid::parse_str(&v).map_err(|_| DbError::invariant("invalid naming successor")))
        .transpose()
}

pub async fn due_checks(pool: &PgPool) -> Result<Vec<Uuid>> {
    Ok(sqlx::query_scalar(
        "SELECT r.id FROM organizer_rules r LEFT JOIN organizer_checks c ON c.rule_id=r.id
        WHERE r.enabled AND r.retired_at IS NULL AND r.config_json ? 'check_minutes'
        AND (c.rule_updated_at IS DISTINCT FROM r.updated_at OR c.next_check<=now())
        ORDER BY c.next_check NULLS FIRST,r.id LIMIT 16",
    )
    .fetch_all(pool)
    .await?)
}

pub struct Check {
    pub previous: Option<String>,
}

/// Under the organizer session lock. Consume the last observation before any
/// network work so an interrupted scan cannot count towards stability.
pub async fn begin_check(pool: &PgPool, row: &RuleRow, minutes: u16) -> Result<Option<Check>> {
    let previous:Option<Option<String>>=sqlx::query_scalar("INSERT INTO organizer_checks(rule_id,rule_updated_at,next_check)
        SELECT id,updated_at,now()+make_interval(mins=>$3) FROM organizer_rules
        WHERE id=$1 AND enabled AND retired_at IS NULL AND updated_at=$2
        ON CONFLICT(rule_id) DO UPDATE SET rule_updated_at=excluded.rule_updated_at,next_check=excluded.next_check,stable_hash=NULL
        WHERE organizer_checks.rule_updated_at<>excluded.rule_updated_at OR organizer_checks.next_check<=now()
        RETURNING CASE WHEN OLD.rule_updated_at=NEW.rule_updated_at THEN OLD.stable_hash END")
        .bind(row.id).bind(row.updated_at).bind(i32::from(minutes)).fetch_optional(pool).await?;
    Ok(previous.map(|previous| Check { previous }))
}

pub async fn finish_check(
    pool: &PgPool,
    row: &RuleRow,
    minutes: u16,
    hash: Option<&str>,
) -> Result<()> {
    sqlx::query("UPDATE organizer_checks SET next_check=now()+make_interval(mins=>$3),stable_hash=$4 WHERE rule_id=$1 AND rule_updated_at=$2")
        .bind(row.id).bind(row.updated_at).bind(i32::from(minutes)).bind(hash).execute(pool).await?;
    Ok(())
}

pub async fn unresolved(pool: &PgPool, rule: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM organizer_executions e WHERE e.rule_id=$1 AND e.status<>'COMPLETED'
        AND NOT EXISTS(SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=e.id))").bind(rule).fetch_one(pool).await?)
}

pub async fn latest_matches(pool: &PgPool, rule: Uuid, hash: &str) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT plan_hash=$2 FROM organizer_runs WHERE rule_id=$1 ORDER BY started_at DESC,id DESC LIMIT 1")
        .bind(rule).bind(hash).fetch_optional(pool).await?.unwrap_or(false))
}
