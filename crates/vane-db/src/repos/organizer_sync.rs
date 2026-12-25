//! Transactional archive completion and immutable, at-most-once sync requests.
//! All external verification and sync admission happen outside these transactions.
use crate::{DbError, error::Result};
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_organizer::{
    CompletionSnapshot, ExecutionCompletion, ExecutionJournal, OrganizerPlan, SyncHandoff,
    SyncTaskBinding, enums::OrganizerExecutionEnvironment as Environment,
    enums::OrganizerSyncStatus as Status,
};

const COLUMNS: &str = "id,execution_id,directory_step,status,task_id,task_root_id,task_root_path,relative_path,binding_hash,sync_run_id,issue_code,retry_after,archived_result";

#[derive(sqlx::FromRow)]
struct CompletionRow {
    state_hash: String,
    state_json: serde_json::Value,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    execution_id: Uuid,
    directory_step: i32,
    status: String,
    task_id: Option<Uuid>,
    task_root_id: Option<String>,
    task_root_path: Option<String>,
    relative_path: Option<String>,
    binding_hash: String,
    sync_run_id: Option<Uuid>,
    archived_result: Option<String>,
    issue_code: Option<String>,
    retry_after: OffsetDateTime,
}

pub struct StoredSyncRequest {
    pub handoff: SyncHandoff,
    pub execution: super::organizer_executions::StoredExecution,
    pub completion: ExecutionCompletion,
    pub status: Status,
    pub sync_run_id: Option<Uuid>,
    pub archived_result: Option<vane_library::enums::SyncRunStatus>,
    pub issue_code: Option<String>,
    pub retry_after: OffsetDateTime,
}

#[derive(sqlx::FromRow)]
struct TaskRoot {
    id: Uuid,
    remote_root_id: String,
    remote_root_path: String,
    library_generation: i64,
}

fn matching_task(
    roots: &[TaskRoot],
    path: &str,
    allow_root: bool,
) -> (Status, Option<SyncTaskBinding>, Option<&'static str>) {
    let mut longest: Option<(&TaskRoot, &str)> = None;
    let mut tied = false;
    for root in roots {
        if !vane_core::path::RemotePath::new(&root.remote_root_path)
            .is_ok_and(|p| p.as_str() == root.remote_root_path)
            || root.remote_root_path.contains('\\')
            || root.remote_root_path.chars().any(char::is_control)
            || root.remote_root_path.len() > 4096
            || vane_core::ids::FileId::new(&root.remote_root_id).is_err()
            || (root.remote_root_id != "0" && root.remote_root_id.starts_with('0'))
        {
            return (Status::NeedsReview, None, Some("task_root_invalid"));
        }
        let relative = if path == root.remote_root_path {
            Some("")
        } else {
            path.strip_prefix(&format!("{}/", root.remote_root_path.trim_end_matches('/')))
        };
        let Some(relative) = relative else { continue };
        match longest {
            Some((old, _)) if old.remote_root_path.len() > root.remote_root_path.len() => {}
            Some((old, _)) if old.remote_root_path.len() == root.remote_root_path.len() => {
                tied = true
            }
            _ => {
                longest = Some((root, relative));
                tied = false;
            }
        }
    }
    if tied {
        return (Status::NeedsReview, None, Some("task_root_ambiguous"));
    }
    let Some((root, relative)) = longest else {
        return (Status::NoMatch, None, None);
    };
    let invalid = if relative.is_empty() {
        !allow_root
    } else {
        vane_core::path::validate_relative_path(relative).is_err()
    };
    if invalid {
        return (Status::NeedsReview, None, Some("task_scope_invalid"));
    }
    (
        Status::Pending,
        Some(SyncTaskBinding {
            task_id: root.id.to_string(),
            root_id: root.remote_root_id.clone(),
            root_path: root.remote_root_path.clone(),
            relative_path: relative.into(),
        }),
        None,
    )
}

/// Called only inside the final journal CAS transaction. Insertion is strict:
/// a conflicting completion cannot silently replace or merge its requests.
pub(super) async fn capture(
    conn: &mut PgConnection,
    plan: &OrganizerPlan,
    journal: &ExecutionJournal,
    environment: Environment,
    library_policy: &str,
) -> Result<()> {
    let rule_id = uuid(&journal.snapshot().rule_id)?;
    let rule = super::organizer::get_for_share(conn, rule_id)
        .await?
        .ok_or_else(|| DbError::invariant("completion rule disappeared"))?
        .rule()?;
    let completion = ExecutionCompletion::new(plan, journal, &rule)?;
    let id = uuid(&completion.snapshot().execution_id)?;
    sqlx::query("INSERT INTO organizer_sync_completions(execution_id,state_hash,state_json) VALUES($1,$2,$3)")
        .bind(id).bind(completion.hash()?).bind(serde_json::to_value(completion.snapshot())?)
        .execute(&mut *conn).await?;
    let enabled = environment == Environment::Open115 && rule.params().auto_trigger_sync;
    let roots = if enabled {
        let roots = sqlx::query_as::<_,TaskRoot>("SELECT id,remote_root_id,remote_root_path,library_generation FROM sync_tasks WHERE account_id=$1 AND source_task_id IS NULL ORDER BY id LIMIT 1025 FOR SHARE")
            .bind(uuid(&rule.params().account_id)?).fetch_all(&mut *conn).await?;
        if roots.len() > 1024 {
            return Err(DbError::invariant(
                "sync task registry exceeds its completion bound",
            ));
        }
        roots
    } else {
        Vec::new()
    };
    for directory in completion.directories() {
        let single = completion.single_level(directory);
        let (mut status, mut task, mut issue) = if enabled {
            matching_task(&roots, &directory.absolute_path, single)
        } else {
            (
                Status::Skipped,
                None,
                Some(if environment == Environment::Offline {
                    "offline_execution"
                } else {
                    "auto_sync_disabled"
                }),
            )
        };
        if task
            .as_ref()
            .is_some_and(|t| (t.root_id == directory.directory_id) != t.relative_path.is_empty())
        {
            status = Status::NeedsReview;
            task = None;
            issue = Some("task_scope_invalid");
        }
        let request_id = Uuid::now_v7();
        let handoff = SyncHandoff::new(
            &completion,
            request_id.to_string(),
            directory.step_index,
            task,
        )?;
        let task = handoff.snapshot().task.as_ref();
        sqlx::query("INSERT INTO organizer_sync_requests(id,execution_id,directory_step,status,task_id,task_root_id,task_root_path,relative_path,binding_hash,issue_code) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
            .bind(request_id).bind(id).bind(i32::try_from(directory.step_index).map_err(|_|DbError::invariant("directory step overflow"))?)
            .bind(status.as_str()).bind(task.map(|t|uuid(&t.task_id)).transpose()?)
            .bind(task.map(|t|&t.root_id)).bind(task.map(|t|&t.root_path)).bind(task.map(|t|&t.relative_path))
            .bind(handoff.hash()?).bind(issue).execute(&mut *conn).await?;
        if status == Status::Pending {
            let task = task.ok_or_else(|| DbError::invariant("library handoff task missing"))?;
            let root = roots
                .iter()
                .find(|r| r.id.to_string() == task.task_id)
                .ok_or_else(|| DbError::invariant("library handoff root missing"))?;
            let target = vane_library::Target {
                binding: vane_library::Binding {
                    task_id: root.id,
                    account_id: uuid(&rule.params().account_id)?,
                    root_id: root.remote_root_id.clone(),
                    root_path: root.remote_root_path.clone(),
                    generation: root.library_generation,
                    revision: library_policy.to_owned(),
                },
                relative_path: task.relative_path.clone(),
                directory_id: directory.directory_id.clone(),
            };
            let scope = if single {
                vane_library::Scope::Directory
            } else {
                vane_library::Scope::Subtree
            };
            target
                .validate_scope(scope)
                .map_err(|_| DbError::invariant("invalid library handoff target"))?;
            sqlx::query("INSERT INTO library_requests(id,organizer_request_id,task_id,idempotency_key,target,source,scope_kind) VALUES($1,$1,$2,$3,$4,'organizer',$5)")
                .bind(request_id).bind(root.id).bind(format!("organizer:{id}:{}",directory.step_index))
                .bind(serde_json::to_value(target)?).bind(if single {"directory"} else {"subtree"}).execute(&mut *conn).await?;
        }
    }
    Ok(())
}

fn uuid(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| DbError::invariant("invalid sync handoff UUID"))
}

async fn validated(pool: &PgPool, row: Row) -> Result<StoredSyncRequest> {
    let execution = super::organizer_executions::get(pool, row.execution_id)
        .await?
        .ok_or_else(|| DbError::invariant("sync completion execution disappeared"))?;
    let completion = completion_for_recovery(pool, row.execution_id, &execution).await?;
    let task = match (
        row.task_id,
        row.task_root_id,
        row.task_root_path,
        row.relative_path,
    ) {
        (Some(id), Some(root_id), Some(root_path), Some(relative_path)) => Some(SyncTaskBinding {
            task_id: id.to_string(),
            root_id,
            root_path,
            relative_path,
        }),
        (None, None, None, None) => None,
        _ => return Err(DbError::invariant("incomplete sync task binding")),
    };
    let handoff = SyncHandoff::new(
        &completion,
        row.id.to_string(),
        usize::try_from(row.directory_step)
            .map_err(|_| DbError::invariant("invalid sync directory step"))?,
        task,
    )?;
    let status: Status = row.status.parse()?;
    let enabled = execution.environment == Environment::Open115
        && completion.snapshot().rule.auto_trigger_sync;
    if handoff.hash()? != row.binding_hash
        || row
            .issue_code
            .as_deref()
            .is_some_and(|issue| !valid_issue(issue))
        || match status {
            Status::Pending | Status::Accepted => !enabled || handoff.snapshot().task.is_none(),
            Status::Skipped => enabled || handoff.snapshot().task.is_some(),
            Status::NoMatch => !enabled || handoff.snapshot().task.is_some(),
            Status::NeedsReview => !enabled,
        }
        || (status == Status::Accepted && row.sync_run_id != Some(row.id))
        || row.sync_run_id.is_some_and(|run| {
            run != row.id || !matches!(status, Status::Accepted | Status::NeedsReview)
        })
    {
        return Err(DbError::invariant("sync handoff row binding mismatch"));
    }
    if row.sync_run_id.is_some() && row.archived_result.is_none() {
        bound_run(pool, &handoff)
            .await?
            .ok_or_else(|| DbError::invariant("accepted sync run disappeared"))?;
    }
    Ok(StoredSyncRequest {
        handoff,
        execution,
        completion,
        status,
        sync_run_id: row.sync_run_id,
        archived_result: row
            .archived_result
            .as_deref()
            .map(str::parse)
            .transpose()
            .map_err(|_| DbError::invariant("invalid archived sync result"))?,
        issue_code: row.issue_code,
        retry_after: row.retry_after,
    })
}

/// Validate completions even when their delivery rows are missing after restore.
pub(super) async fn completion_for_recovery(
    pool: &PgPool,
    id: Uuid,
    execution: &super::organizer_executions::StoredExecution,
) -> Result<ExecutionCompletion> {
    let saved = sqlx::query_as::<_, CompletionRow>(
        "SELECT state_hash,state_json FROM organizer_sync_completions WHERE execution_id=$1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| DbError::invariant("sync completion disappeared"))?;
    let snapshot: CompletionSnapshot = serde_json::from_value(saved.state_json)?;
    let completion = ExecutionCompletion::restore(&execution.plan, &execution.journal, snapshot)?;
    if completion.hash()? != saved.state_hash {
        return Err(DbError::invariant("sync completion hash mismatch"));
    }
    Ok(completion)
}

/// Also authenticates an admission committed before the request was associated.
pub async fn bound_run(
    pool: &PgPool,
    handoff: &SyncHandoff,
) -> Result<Option<crate::rows::SyncRunRow>> {
    let run = super::sync_runs::get(
        pool,
        vane_core::ids::SyncRunId::from_uuid(uuid(&handoff.snapshot().request_id)?),
    )
    .await?;
    if let Some(run) = &run {
        let task = handoff
            .snapshot()
            .task
            .as_ref()
            .ok_or_else(|| DbError::invariant("accepted sync task missing"))?;
        if run.task_id.to_string() != task.task_id
            || run.mode()? != vane_library::enums::SyncRunMode::PathTrigger
            || run.scope_path.as_deref() != Some(task.relative_path.as_str())
            || run.requested_target_id.as_deref() != Some(handoff.directory().directory_id.as_str())
        {
            return Err(DbError::invariant("accepted sync run binding mismatch"));
        }
    }
    Ok(run)
}

pub async fn captured(pool: &PgPool, execution: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM organizer_sync_completions WHERE execution_id=$1)",
    )
    .bind(execution)
    .fetch_one(pool)
    .await?)
}

pub async fn page(
    pool: &PgPool,
    execution: Uuid,
    after_step: i32,
    limit: i64,
) -> Result<Vec<StoredSyncRequest>> {
    if after_step < -1 || !(1..=101).contains(&limit) {
        return Err(DbError::invariant("invalid sync handoff page"));
    }
    let rows = sqlx::query_as::<_, Row>(&format!("SELECT {COLUMNS} FROM organizer_sync_requests WHERE execution_id=$1 AND directory_step>$2 ORDER BY directory_step LIMIT $3"))
        .bind(execution).bind(after_step).bind(limit).fetch_all(pool).await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        result.push(validated(pool, row).await?);
    }
    Ok(result)
}

pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<StoredSyncRequest>> {
    let Some(row) = sqlx::query_as::<_, Row>(&format!(
        "SELECT {COLUMNS} FROM organizer_sync_requests WHERE id=$1"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(validated(pool, row).await?))
}

/// Bounded cursor-free work selection. The dispatcher still takes a request lock.
pub async fn due(pool: &PgPool, limit: i64) -> Result<Vec<Uuid>> {
    if !(1..=32).contains(&limit) {
        return Err(DbError::invariant("invalid sync dispatch batch"));
    }
    Ok(sqlx::query_scalar("SELECT q.id FROM organizer_sync_requests q WHERE q.retry_after<=now() AND (q.status=$1 OR (q.status=$2 AND EXISTS(SELECT 1 FROM sync_runs r WHERE r.id=q.sync_run_id AND r.status IN ($3,$4)))) ORDER BY q.retry_after,q.id LIMIT $5")
        .bind(Status::Pending.as_str()).bind(Status::Accepted.as_str())
        .bind(vane_library::enums::SyncRunStatus::Running.as_str()).bind(vane_library::enums::SyncRunStatus::PausedCooldown.as_str())
        .bind(limit).fetch_all(pool).await?)
}

/// Only a verified fixed-ID reservation may become ACCEPTED. If this transaction
/// fails after admission, the dispatcher finds the same durable run on retry.
pub async fn accept(pool: &PgPool, handoff: &SyncHandoff) -> Result<()> {
    let id = uuid(&handoff.snapshot().request_id)?;
    let task = handoff
        .snapshot()
        .task
        .as_ref()
        .ok_or_else(|| DbError::invariant("sync task missing"))?;
    let changed = sqlx::query("UPDATE organizer_sync_requests q SET status=$2,sync_run_id=id,issue_code=NULL,retry_after=now()+interval '30 seconds',updated_at=now() WHERE id=$1 AND status IN ($2,$3) AND binding_hash=$4 AND EXISTS(SELECT 1 FROM sync_runs r WHERE r.id=q.id AND r.task_id=q.task_id AND r.mode=$5 AND r.scope_path=$6 AND r.requested_target_id=$7)")
        .bind(id).bind(Status::Accepted.as_str()).bind(Status::Pending.as_str()).bind(handoff.hash()?)
        .bind(vane_library::enums::SyncRunMode::PathTrigger.as_str()).bind(&task.relative_path).bind(&handoff.directory().directory_id)
        .execute(pool).await?.rows_affected();
    if changed != 1 {
        return Err(DbError::invariant(
            "sync handoff acceptance changed concurrently",
        ));
    }
    Ok(())
}

/// Retry/read-review reasons are fixed codes supplied by the dispatcher.
fn valid_issue(issue: &str) -> bool {
    matches!(
        issue,
        "task_root_invalid"
            | "task_root_ambiguous"
            | "task_scope_invalid"
            | "offline_execution"
            | "auto_sync_disabled"
            | "task_busy"
            | "task_disabled"
            | "rate_limited"
            | "upstream_unavailable"
            | "task_binding_changed"
            | "archive_facts_changed"
            | "archive_root_changed"
            | "sync_admission_failed"
            | "server_stopping"
    )
}

pub async fn defer(
    pool: &PgPool,
    handoff: &SyncHandoff,
    needs_review: bool,
    issue: &'static str,
) -> Result<()> {
    defer_status(pool, handoff, Status::Pending, needs_review, issue).await
}

/// CAS from the observed dispatch state. An accepted request under review keeps
/// its original run association; this never changes or resets a sync run.
pub async fn defer_status(
    pool: &PgPool,
    handoff: &SyncHandoff,
    expected: Status,
    needs_review: bool,
    issue: &'static str,
) -> Result<()> {
    if !matches!(expected, Status::Pending | Status::Accepted) {
        return Err(DbError::invariant("invalid sync handoff defer state"));
    }
    if !matches!(
        issue,
        "task_busy"
            | "task_disabled"
            | "rate_limited"
            | "upstream_unavailable"
            | "task_binding_changed"
            | "archive_facts_changed"
            | "archive_root_changed"
            | "sync_admission_failed"
            | "server_stopping"
    ) {
        return Err(DbError::invariant("invalid sync handoff issue code"));
    }
    let changed = sqlx::query("UPDATE organizer_sync_requests SET status=$2,issue_code=$3,retry_after=now()+interval '30 seconds',updated_at=now() WHERE id=$1 AND status=$4 AND binding_hash=$5")
        .bind(uuid(&handoff.snapshot().request_id)?).bind(if needs_review {Status::NeedsReview} else {expected}.as_str())
        .bind(issue).bind(expected.as_str()).bind(handoff.hash()?).execute(pool).await?.rows_affected();
    if changed != 1 {
        return Err(DbError::invariant("sync handoff changed concurrently"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn root(path: &str) -> TaskRoot {
        TaskRoot {
            id: Uuid::now_v7(),
            remote_root_id: "20".into(),
            remote_root_path: path.into(),
            library_generation: 1,
        }
    }

    #[test]
    fn root_selection_uses_component_boundaries_and_unique_longest_root() {
        let roots = vec![root("/"), root("/Archive"), root("/Archive/Movies")];
        let (status, task, _) = matching_task(&roots, "/Archive/Movies/ABP-123", false);
        assert_eq!(status, Status::Pending);
        assert_eq!(task.unwrap().task_id, roots[2].id.to_string());
        assert_eq!(
            matching_task(&[root("/Archive")], "/Archive2/ABP-123", false).0,
            Status::NoMatch
        );
        assert_eq!(
            matching_task(
                &[root("/Archive"), root("/Archive")],
                "/Archive/ABP-123",
                false
            )
            .0,
            Status::NeedsReview
        );
        assert_eq!(
            matching_task(&[root("/Archive/ABP-123")], "/Archive/ABP-123", false).0,
            Status::NeedsReview
        );
        assert_eq!(
            matching_task(&[root("/Archive//bad")], "/Archive/ABP-123", false).0,
            Status::NeedsReview
        );
    }
}
