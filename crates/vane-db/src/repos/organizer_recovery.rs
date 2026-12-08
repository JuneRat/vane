//! Read-only restoration checks. Never reserve, resume, migrate or dispatch work.
use std::collections::{BTreeMap, BTreeSet};

use sqlx::PgPool;
use uuid::Uuid;

use crate::{DbError, error::Result};

const TABLES: &[(i64, &str, &str)] = &[
    (19, "organizer_rules", "id"),
    (19, "organizer_runs", "id"),
    (20, "organizer_executions", "id"),
    (21, "organizer_execution_checkpoints", "execution_id"),
    (21, "organizer_execution_controls", "id"),
    (22, "organizer_sync_completions", "execution_id"),
    (22, "organizer_sync_requests", "id"),
    (26, "organizer_execution_dispositions", "execution_id"),
];

/// Each table is selected only when its migration exists. Older backups stay
/// readable without applying newer migrations. Domain records use bounded pages.
pub async fn verify(pool: &PgPool) -> Result<BTreeMap<&'static str, i64>> {
    let versions: BTreeSet<i64> = sqlx::query_scalar::<_, i64>(
        "SELECT version FROM _sqlx_migrations WHERE success AND version BETWEEN 19 AND 27",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();
    for version in &versions {
        if (19..*version).any(|prior| !versions.contains(&prior)) {
            return Err(DbError::invariant("incomplete organizer migrations"));
        }
    }
    let mut counts = BTreeMap::new();
    for &(version, table, primary) in TABLES {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(format!("public.{table}"))
            .fetch_one(pool)
            .await?;
        if present != versions.contains(&version) {
            return Err(DbError::invariant("restored organizer table mismatch"));
        }
        if !present {
            continue;
        }
        let count = sqlx::query_scalar::<_, i64>(&format!("SELECT count(*) FROM {table}"))
            .fetch_one(pool)
            .await?;
        counts.insert(table, count);
        if matches!(
            table,
            "organizer_execution_checkpoints" | "organizer_execution_controls"
        ) {
            continue;
        }
        let mut after: Option<Uuid> = None;
        loop {
            // Identifiers come exclusively from TABLES; no caller-provided SQL.
            let ids: Vec<Uuid> = sqlx::query_scalar(&format!(
                "SELECT {primary} FROM {table} WHERE ($1::uuid IS NULL OR {primary}>$1) ORDER BY {primary} LIMIT 128"
            ))
            .bind(after)
            .fetch_all(pool)
            .await?;
            if ids.is_empty() {
                break;
            }
            for id in &ids {
                verify_row(
                    pool,
                    table,
                    *id,
                    versions.contains(&21),
                    versions.contains(&27),
                )
                .await?;
            }
            after = ids.last().copied();
        }
    }
    if versions.contains(&21) {
        verify_audit(pool).await?;
    }
    if versions.contains(&27) {
        let invalid: bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM organizer_execution_checkpoints c JOIN organizer_executions e ON e.id=c.execution_id WHERE c.details_archived_at IS NOT NULL AND (
            e.status<>'COMPLETED' OR c.revision=e.revision OR c.revision=(SELECT min(revision) FROM organizer_execution_checkpoints WHERE execution_id=e.id) OR c.detail_json<>'{\"archived\":true}'::jsonb))")
            .fetch_one(pool).await?;
        if invalid {
            return Err(DbError::invariant("invalid archived organizer audit"));
        }
    }
    let has_scopes: bool =
        sqlx::query_scalar("SELECT to_regclass('public.organizer_claim_scopes') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if has_scopes {
        let mut after: Option<Uuid> = None;
        let mut count = 0;
        loop {
            let scopes: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as("SELECT execution_id,account_id,root_id,root_path FROM organizer_claim_scopes WHERE ($1::uuid IS NULL OR execution_id>$1) ORDER BY execution_id LIMIT 128")
                .bind(after).fetch_all(pool).await?;
            if scopes.is_empty() {
                break;
            }
            for (id, account, root, path) in &scopes {
                vane_core::ids::FileId::new(root)?;
                vane_core::path::RemotePath::new(path)?;
                let saved = super::organizer_executions::get(pool, *id)
                    .await?
                    .ok_or_else(|| DbError::invariant("organizer claim execution missing"))?;
                if saved.environment
                    != vane_organizer::enums::OrganizerExecutionEnvironment::Open115
                    || saved.plan.snapshot().binding.as_ref().is_none_or(|b| {
                        b.account_id != account.to_string() || b.target_dir_id != *root
                    })
                {
                    return Err(DbError::invariant("organizer claim binding mismatch"));
                }
            }
            count += scopes.len() as i64;
            after = scopes.last().map(|s| s.0);
        }
        counts.insert("organizer_claim_scopes", count);
        counts.insert(
            "organizer_task_claims",
            sqlx::query_scalar("SELECT count(*) FROM organizer_task_claims")
                .fetch_one(pool)
                .await?,
        );
    }
    Ok(counts)
}

async fn verify_row(
    pool: &PgPool,
    table: &str,
    id: Uuid,
    has_controls: bool,
    lifecycle: bool,
) -> Result<()> {
    let missing = || DbError::invariant("restored organizer record disappeared");
    match table {
        "organizer_rules" => {
            super::organizer::get_for_recovery(pool, id, lifecycle)
                .await?
                .ok_or_else(missing)?
                .rule()?;
        }
        "organizer_runs" => {
            super::organizer::get_plan(pool, id)
                .await?
                .ok_or_else(missing)?;
        }
        "organizer_executions" => {
            let execution = super::organizer_executions::get_for_recovery(pool, id, has_controls)
                .await?
                .ok_or_else(missing)?;
            if has_controls {
                verify_initial_checkpoint(pool, id, &execution).await?;
            }
        }
        "organizer_sync_completions" => {
            let execution = super::organizer_executions::get(pool, id)
                .await?
                .ok_or_else(missing)?;
            let completion =
                super::organizer_sync::completion_for_recovery(pool, id, &execution).await?;
            let steps: Vec<i32> = sqlx::query_scalar(
                "SELECT directory_step FROM organizer_sync_requests WHERE execution_id=$1 ORDER BY directory_step",
            ).bind(id).fetch_all(pool).await?;
            let expected = completion
                .directories()
                .iter()
                .map(|directory| {
                    i32::try_from(directory.step_index)
                        .map_err(|_| DbError::invariant("restored directory step overflow"))
                })
                .collect::<Result<Vec<_>>>()?;
            if steps != expected {
                return Err(DbError::invariant(
                    "restored completion requests are incomplete",
                ));
            }
        }
        "organizer_sync_requests" => {
            let request = super::organizer_sync::get(pool, id)
                .await?
                .ok_or_else(missing)?;
            // Also authenticate the crash window before a reservation is linked.
            if let Some(run) = super::organizer_sync::bound_run(pool, &request.handoff).await? {
                run.status()?;
            }
        }
        "organizer_execution_dispositions" => {
            super::organizer_dispositions::get(pool, id)
                .await?
                .ok_or_else(missing)?;
        }
        _ => return Err(DbError::invariant("unsupported recovery table")),
    }
    Ok(())
}

async fn verify_initial_checkpoint(
    pool: &PgPool,
    id: Uuid,
    execution: &super::organizer_executions::StoredExecution,
) -> Result<()> {
    let (status, hash, detail): (String, String, serde_json::Value) = sqlx::query_as(
        "SELECT status,state_hash,detail_json FROM organizer_execution_checkpoints WHERE execution_id=$1 ORDER BY revision LIMIT 1",
    ).bind(id).fetch_optional(pool).await?
        .ok_or_else(|| DbError::invariant("restored initial checkpoint missing"))?;
    let snapshot: vane_organizer::ExecutionSnapshot = serde_json::from_value(detail)?;
    let initial = vane_organizer::ExecutionJournal::restore(&execution.plan, snapshot)?;
    if initial.snapshot().execution_id != id.to_string()
        || initial.snapshot().preview_run_id != execution.journal.snapshot().preview_run_id
        || initial.snapshot().rule_id != execution.journal.snapshot().rule_id
        || initial.snapshot().status.as_str() != status
        || initial.hash()? != hash
    {
        return Err(DbError::invariant("restored initial checkpoint mismatch"));
    }
    Ok(())
}

async fn verify_audit(pool: &PgPool) -> Result<()> {
    // Migrated offline rows may start at a nonzero revision. All subsequent
    // revisions must be contiguous, and the latest audit authenticates the row.
    let invalid: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM organizer_executions e
         LEFT JOIN LATERAL (SELECT min(revision) AS first,count(*) AS total,
             max(revision) AS last FROM organizer_execution_checkpoints WHERE execution_id=e.id) a ON true
         LEFT JOIN organizer_execution_checkpoints c ON c.execution_id=e.id AND c.revision=e.revision
         WHERE c.execution_id IS NULL OR c.status<>e.status OR c.state_hash<>e.state_hash
             OR a.last<>e.revision OR a.total<>a.last-a.first+1)",
    ).fetch_one(pool).await?;
    if invalid {
        return Err(DbError::invariant("restored execution audit mismatch"));
    }
    Ok(())
}
