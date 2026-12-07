//! Validated organizer rules and immutable dry-run snapshots. No upstream calls.
use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::enums::{OrganizerRunMode, OrganizerRunStatus};
use vane_core::organizer::{
    OrganizerPlan, OrganizerRule, OrganizerRuleConfig, OrganizerRuleParams, PlanSnapshot,
};

use crate::{DbError, error::Result};

const RULE_COLUMNS: &str = "id, name, account_id, source_dir_id, source_dir_path, target_dir_id, target_dir_path, trash_dir_id, trash_dir_path, config_json, auto_trigger_sync, created_at, updated_at";

#[derive(Debug, sqlx::FromRow)]
pub struct RuleRow {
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
        Ok(OrganizerRule::new(OrganizerRuleParams {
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
        })?)
    }
}

pub async fn list(pool: &PgPool) -> Result<Vec<RuleRow>> {
    let rows = sqlx::query_as::<_, RuleRow>(&format!(
        "SELECT {RULE_COLUMNS} FROM organizer_rules ORDER BY name, id LIMIT 513"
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

pub async fn save(conn: &mut PgConnection, rule: &OrganizerRule, create: bool) -> Result<()> {
    let p = rule.params();
    let sql = if create {
        "INSERT INTO organizer_rules (id,name,account_id,source_dir_id,source_dir_path,target_dir_id,target_dir_path,trash_dir_id,trash_dir_path,config_json,auto_trigger_sync) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)"
    } else {
        "UPDATE organizer_rules SET name=$2,account_id=$3,source_dir_id=$4,source_dir_path=$5,target_dir_id=$6,target_dir_path=$7,trash_dir_id=$8,trash_dir_path=$9,config_json=$10,auto_trigger_sync=$11,updated_at=now() WHERE id=$1"
    };
    let id =
        Uuid::parse_str(&p.id).map_err(|_| DbError::invariant("invalid organizer rule UUID"))?;
    let account = Uuid::parse_str(&p.account_id)
        .map_err(|_| DbError::invariant("invalid organizer account UUID"))?;
    let result = sqlx::query(sql)
        .bind(id)
        .bind(&p.name)
        .bind(account)
        .bind(&p.source_dir_id)
        .bind(&p.source_dir_path)
        .bind(&p.target_dir_id)
        .bind(&p.target_dir_path)
        .bind(&p.trash_dir_id)
        .bind(&p.trash_dir_path)
        .bind(serde_json::to_value(&p.config)?)
        .bind(p.auto_trigger_sync)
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
    let rows=sqlx::query_as::<_,RootRecord>("SELECT 'task' AS kind,id,remote_root_id AS source_id,NULL::text AS target_id,NULL::text AS trash_id FROM sync_tasks WHERE account_id=$1 UNION ALL SELECT 'organizer',id,source_dir_id,target_dir_id,trash_dir_id FROM organizer_rules WHERE account_id=$1 ORDER BY kind,id LIMIT 1025")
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

pub async fn recent(pool: &PgPool) -> Result<Vec<RunSummary>> {
    Ok(sqlx::query_as("SELECT DISTINCT ON(rule_id) id AS run_id,rule_id,mode,status,stats_json AS stats,started_at FROM organizer_runs ORDER BY rule_id,started_at DESC,id DESC").fetch_all(pool).await?)
}

pub async fn save_plan(pool: &PgPool, rule: Uuid, plan: &OrganizerPlan) -> Result<Uuid> {
    if plan
        .snapshot()
        .binding
        .as_ref()
        .is_none_or(|b| b.rule_id != rule.to_string())
    {
        return Err(DbError::invariant("organizer plan rule mismatch"));
    }
    let snapshot = serde_json::to_value(plan.snapshot())?;
    // Round-trip validation fences callers and catches accidental snapshot corruption.
    OrganizerPlan::restore(plan.snapshot().clone(), plan.hash())?;
    let stats = serde_json::json!({"items":plan.items().len(),"ready":plan.items().iter().filter(|i| i.status()==vane_core::organizer::ItemStatus::Ready).count()});
    Ok(sqlx::query_scalar("INSERT INTO organizer_runs (rule_id,mode,status,plan_hash,plan_json,stats_json,finished_at) VALUES ($1,$2,$3,$4,$5,$6,now()) RETURNING id")
        .bind(rule).bind(OrganizerRunMode::DryRun.as_str()).bind(OrganizerRunStatus::Planned.as_str()).bind(plan.hash()).bind(snapshot).bind(stats).fetch_one(pool).await?)
}

#[derive(sqlx::FromRow)]
struct PlanRow {
    rule_id: Uuid,
    mode: String,
    status: String,
    plan_hash: String,
    plan_json: serde_json::Value,
}

pub async fn get_plan(pool: &PgPool, id: Uuid) -> Result<Option<(Uuid, OrganizerPlan)>> {
    let Some(row) = sqlx::query_as::<_, PlanRow>(
        "SELECT rule_id,mode,status,plan_hash,plan_json FROM organizer_runs WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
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
    Ok(Some((row.rule_id, plan)))
}
