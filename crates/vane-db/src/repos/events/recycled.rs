//! A verified recycle can explain a deletion, never authorize another one.
use super::*;
use crate::repos::organizer_executions;
use std::collections::BTreeMap;
use vane_organizer::ExecutionCommand;

pub async fn settle_recycled(
    pool: &PgPool,
    account: AccountId,
    source_generation: i64,
    jobs: &[Job],
) -> Result<Vec<Uuid>> {
    let mut ids = Vec::new();
    let mut generations = Vec::new();
    for j in jobs {
        if j.hint["kind"] == 22 || (j.hint["kind"] == 6 && j.hint["is_dir"] == true) {
            ids.push(j.id);
            generations.push(j.generation);
        }
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    // Older queues could retain the disappeared directory move instead of
    // its replacement. Only a strictly newer live deletion can supersede it.
    let rows = sqlx::query_as::<_, (Uuid, Uuid, i64, Value)>(
        "SELECT e.id,j.id,j.generation,h
         FROM unnest($1::uuid[],$2::bigint[]) b(id,generation)
         JOIN task_event_jobs j USING(id,generation)
         JOIN sync_tasks t ON t.id=j.task_id AND t.account_id=$3
         JOIN account_event_sources s ON s.account_id=t.account_id AND s.generation=$4
         CROSS JOIN LATERAL jsonb_array_elements(s.snapshot) h
         JOIN organizer_executions e ON e.status='COMPLETED' AND e.environment='OPEN115'
           AND CASE WHEN h->>'updated' ~ '^[0-9]{10}$' THEN (h->>'updated')::bigint END
               BETWEEN floor(extract(epoch FROM e.created_at)) AND floor(extract(epoch FROM e.updated_at))
         JOIN organizer_rules r ON r.id=e.rule_id AND r.account_id=t.account_id
         WHERE h->>'kind'='22' AND h->>'file_id'=j.file_id AND j.hint->>'file_id'=j.file_id
           AND (j.hint=h OR (j.hint->>'kind'='6' AND j.hint->'is_dir'='true'::jsonb
             AND h->'is_dir'='true'::jsonb AND j.hint->>'updated' ~ '^[0-9]{10}$'
             AND j.hint->>'updated' < h->>'updated'))")
        .bind(ids).bind(generations).bind(account.as_uuid()).bind(source_generation)
        .fetch_all(pool).await?;
    let mut by_execution = BTreeMap::new();
    for (execution, id, generation, hint) in rows {
        by_execution
            .entry(execution)
            .or_insert_with(Vec::new)
            .push((id, generation, hint));
    }
    let mut settled = Vec::new();
    for (execution, candidates) in by_execution {
        let Ok(Some(stored)) = organizer_executions::get(pool, execution).await else {
            // Missing or invalid evidence falls back to normal reconciliation.
            continue;
        };
        let Some(binding) = &stored.plan.snapshot().binding else {
            continue;
        };
        let Some(path) = &binding.manual_source_path else {
            continue;
        };
        if binding.account_id != account.as_uuid().to_string() || stored.cancel_requested {
            continue;
        }
        // Journal restoration requires every step of a completed execution
        // to be VERIFIED. The baseline alone also contains retained objects.
        let journal = &stored.journal;
        let mut accepted = Vec::new();
        for (id, generation, hint) in candidates {
            let Some(file) = hint["file_id"].as_str() else {
                continue;
            };
            let Some(fact) = journal.snapshot().baseline.get(file) else {
                continue;
            };
            if hint["name"] == fact.name && hint["is_dir"] == fact.is_dir
                && journal.commands().iter().any(|cmd| matches!(cmd,
                    ExecutionCommand::Recycle {file_id,parent_id} if file_id == file && parent_id == &fact.parent_id))
            {
                accepted.push(serde_json::json!({"id":id,"generation":generation,"hint":hint}));
            }
        }
        if accepted.is_empty() {
            continue;
        }
        // Recheck the live snapshot, ownership and both generations at settlement.
        let changed = sqlx::query_scalar::<_,Uuid>(
            "UPDATE task_event_jobs j SET pending=false,hint=b.hint,issue_code=NULL,updated_at=now()
             FROM jsonb_to_recordset($1) b(id uuid,generation bigint,hint jsonb),
                  sync_tasks t,account_event_sources s,organizer_executions e
             WHERE j.id=b.id AND j.generation=b.generation AND j.file_id=b.hint->>'file_id'
               AND j.pending AND NOT j.needs_review AND j.run_generation IS NULL
               AND e.id=$2 AND e.environment='OPEN115' AND e.revision=$3 AND e.status='COMPLETED' AND NOT e.cancel_requested
               AND t.id=j.task_id AND t.enabled AND t.account_id=$4
               AND t.remote_root_id NOT IN ('0',$5,j.file_id)
               AND NOT starts_with(rtrim(t.remote_root_path,'/')||'/',rtrim($6,'/')||'/')
               AND NOT starts_with(rtrim($6,'/')||'/',rtrim(t.remote_root_path,'/')||'/')
               AND s.account_id=t.account_id AND s.generation=$7 AND s.enabled AND NOT s.coverage_gap
               AND s.last_success_at IS NOT NULL AND s.issue_code IS NULL AND s.partial_snapshot='[]'::jsonb
               AND (SELECT jsonb_agg(h) FROM jsonb_array_elements(s.snapshot) h
                    WHERE h->>'file_id'=j.file_id)=jsonb_build_array(b.hint)
               AND NOT EXISTS(SELECT FROM media_files WHERE task_id=t.id AND file_id=j.file_id)
               AND NOT EXISTS(SELECT FROM cloud_dirs WHERE task_id=t.id AND
                    (dir_id IN (j.file_id,$5) OR parent_dir_id=j.file_id))
             RETURNING j.id")
            .bind(Value::Array(accepted)).bind(execution).bind(stored.revision)
            .bind(account.as_uuid()).bind(&binding.source_dir_id).bind(path).bind(source_generation)
            .fetch_all(pool).await?;
        settled.extend(changed);
    }
    Ok(settled)
}
