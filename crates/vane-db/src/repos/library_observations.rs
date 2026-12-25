//! Durable directory evidence and targeted event admission. All transactions are local only.
use crate::{
    DbError, LockDomain,
    lock::lock_key,
    rows::{CloudDirRecord, StagedItem},
};
use sqlx::{FromRow, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::ids::{MediaFileId, SyncRunId, TaskId};
use vane_library::{
    Actions, Binding, Error, Origin, Request, Scope, State, Target,
    observation::{self, Progress},
};

#[derive(Debug, FromRow, serde::Serialize)]
pub struct Observation {
    pub request_id: Uuid,
    pub details_archived_at: Option<OffsetDateTime>,
    pub started_at: OffsetDateTime,
    pub completed_at: Option<OffsetDateTime>,
    pub pages: i32,
    pub next_offset: i64,
    pub total: Option<i64>,
    pub exhausted: bool,
    pub state: String,
    pub gap_reason: Option<String>,
}
impl Observation {
    pub fn progress(&self) -> Result<Progress, DbError> {
        Progress::restore(
            self.total
                .map(u64::try_from)
                .transpose()
                .map_err(|_| DbError::invariant("invalid observation total"))?,
            u64::try_from(self.next_offset)
                .map_err(|_| DbError::invariant("invalid observation offset"))?,
            u32::try_from(self.pages)
                .map_err(|_| DbError::invariant("invalid observation pages"))?,
            self.exhausted,
        )
        .map_err(|_| DbError::invariant("invalid observation progress"))
    }
}
pub async fn get(pool: &PgPool, id: Uuid) -> Result<Option<Observation>, DbError> {
    sqlx::query_as("SELECT * FROM library_observations WHERE request_id=$1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(Into::into)
}
pub async fn begin(pool: &PgPool, id: Uuid) -> Result<Observation, DbError> {
    sqlx::query("INSERT INTO library_observations(request_id) VALUES($1) ON CONFLICT DO NOTHING")
        .bind(id)
        .execute(pool)
        .await?;
    get(pool, id)
        .await?
        .ok_or_else(|| DbError::invariant("observation vanished"))
}
pub async fn gap(pool: &PgPool, id: Uuid, reason: &str) -> Result<(), DbError> {
    sqlx::query("UPDATE library_observations SET state='gap',gap_reason=$2,completed_at=NULL,updated_at=now() WHERE request_id=$1")
        .bind(id).bind(reason).execute(pool).await?;
    Ok(())
}

/// False means the page contains an identity already observed on another page.
/// Page facts, staging, discovered directories and cursor commit together.
#[allow(clippy::too_many_arguments)]
pub async fn commit_page(
    pool: &PgPool,
    request: &Request,
    expected_offset: u64,
    next: Progress,
    objects: &[(String, serde_json::Value)],
    items: &[StagedItem],
    dirs: &[CloudDirRecord],
    seq: u64,
) -> Result<bool, DbError> {
    let mut tx = pool.begin().await?;
    let saved: Observation =
        sqlx::query_as("SELECT * FROM library_observations WHERE request_id=$1 FOR UPDATE")
            .bind(request.id())
            .fetch_one(&mut *tx)
            .await?;
    let old = saved.progress()?;
    if saved.state != "open"
        || old.offset() != expected_offset
        || next.pages() != old.pages() + 1
        || next.offset() != expected_offset + objects.len() as u64
        || old
            .page(
                next.total(),
                objects.len(),
                (!next.complete()).then_some(next.offset()),
            )
            .ok()
            != Some(next)
    {
        return Err(DbError::invariant("observation cursor changed"));
    }
    let ids: Vec<_> = objects.iter().map(|(id, _)| id.clone()).collect();
    let duplicate: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library_observation_objects WHERE request_id=$1 AND file_id=ANY($2))")
        .bind(request.id()).bind(&ids).fetch_one(&mut *tx).await?;
    if duplicate {
        return Ok(false);
    }
    let facts: Vec<_> = objects.iter().map(|(_, facts)| facts.clone()).collect();
    sqlx::query("INSERT INTO library_observation_objects(request_id,file_id,facts) SELECT $1,id,facts FROM UNNEST($2::text[],$3::jsonb[]) AS p(id,facts)")
        .bind(request.id()).bind(ids).bind(facts).execute(&mut *tx).await?;
    super::sync_runs::stage_items(&mut tx, SyncRunId::from_uuid(request.id()), items).await?;
    let dir_ids: Vec<_> = dirs.iter().map(|d| d.dir_id.clone()).collect();
    let parents: Vec<_> = dirs.iter().map(|d| d.parent_dir_id.clone()).collect();
    let paths: Vec<_> = dirs.iter().map(|d| d.remote_rel_path.clone()).collect();
    let mtimes: Vec<_> = dirs.iter().map(|d| d.remote_mtime).collect();
    let seq = i64::try_from(seq).map_err(|_| DbError::invariant("sequence overflow"))?;
    sqlx::query("INSERT INTO cloud_dirs(task_id,dir_id,parent_dir_id,remote_rel_path,remote_mtime,last_seen_run_seq)
        SELECT $1,id,parent,path,mtime,$6 FROM UNNEST($2::varchar[],$3::varchar[],$4::text[],$5::timestamptz[]) AS d(id,parent,path,mtime)
        ON CONFLICT(task_id,dir_id) DO UPDATE SET parent_dir_id=EXCLUDED.parent_dir_id,remote_rel_path=EXCLUDED.remote_rel_path,remote_mtime=EXCLUDED.remote_mtime,last_seen_run_seq=EXCLUDED.last_seen_run_seq,updated_at=now()")
        .bind(request.target().binding.task_id).bind(dir_ids).bind(parents).bind(paths).bind(mtimes).bind(seq)
        .execute(&mut *tx).await?;
    let ids: Vec<_> = dirs.iter().map(|d| d.dir_id.clone()).collect();
    let paths: Vec<_> = dirs.iter().map(|d| d.remote_rel_path.clone()).collect();
    sqlx::query("INSERT INTO library_coverage(task_id,directory_id,binding_generation,relative_path)
        SELECT $1,id,$2,path FROM UNNEST($3::text[],$4::text[]) AS d(id,path)
        ON CONFLICT(task_id,directory_id) DO UPDATE SET relative_path=EXCLUDED.relative_path,binding_generation=EXCLUDED.binding_generation,
        last_complete_at=CASE WHEN library_coverage.relative_path=EXCLUDED.relative_path AND library_coverage.binding_generation=EXCLUDED.binding_generation THEN library_coverage.last_complete_at END,
        next_due=CASE WHEN library_coverage.relative_path=EXCLUDED.relative_path AND library_coverage.binding_generation=EXCLUDED.binding_generation THEN library_coverage.next_due ELSE now() END WHERE library_coverage.binding_generation<>EXCLUDED.binding_generation OR library_coverage.relative_path<>EXCLUDED.relative_path")
        .bind(request.target().binding.task_id).bind(request.target().binding.generation).bind(ids).bind(paths).execute(&mut *tx).await?;
    sqlx::query("UPDATE library_observations SET pages=$2,next_offset=$3,total=$4,exhausted=$5,updated_at=now() WHERE request_id=$1")
        .bind(request.id()).bind(next.pages() as i32).bind(next.offset() as i64).bind(next.total().map(|v| v as i64))
        .bind(next.complete())
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE sync_runs SET bfs_checkpoint=$2 WHERE id=$1")
        .bind(request.id()).bind(serde_json::json!({"target":request.target().relative_path,"directory_observation":true}))
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}
/// Identity revalidation has already finished outside this transaction.
pub async fn complete(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    let saved = get(pool, id)
        .await?
        .ok_or_else(|| DbError::invariant("observation vanished"))?;
    // Last page is durable but not yet trusted; only a post-listing identity
    // check may publish complete coverage.
    if saved.state == "gap" || !saved.progress()?.complete() {
        return Err(DbError::invariant(
            "incomplete observation cannot be published",
        ));
    }
    sqlx::query("UPDATE library_observations SET state='complete',completed_at=COALESCE(completed_at,now()),updated_at=now() WHERE request_id=$1 AND state<>'gap'")
        .bind(id).execute(pool).await?;
    Ok(())
}

/// Retain request identity and coverage summary, trim only superseded complete
/// evidence. One pass locks one observation and removes at most 1000 objects.
pub async fn prune_details(pool: &PgPool, days: u32, count: u32) -> Result<u64, DbError> {
    if days > 36500 || count > 10_000_000 {
        return Err(DbError::invariant("invalid history retention bounds"));
    }
    if days == 0 && count == 0 {
        return Ok(0);
    }
    let trimmed = super::library_subtrees::prune(pool, days, count).await?;
    if trimmed > 0 {
        return Ok(trimmed);
    }
    let mut tx = pool.begin().await?;
    let saved: Option<Observation> = sqlx::query_as("WITH ranked AS (
        SELECT q.id,row_number() OVER(PARTITION BY q.task_id ORDER BY o.completed_at DESC,q.id DESC) AS rank
        FROM library_requests q JOIN library_observations o ON o.request_id=q.id WHERE q.status='succeeded' AND o.state='complete'
    ) SELECT o.* FROM library_observations o JOIN library_requests q ON q.id=o.request_id
        JOIN ranked k ON k.id=q.id JOIN sync_runs r ON r.id=q.id
        WHERE r.status='COMPLETED' AND r.finished_at IS NOT NULL
        AND (($1>0 AND o.completed_at<NOW()-make_interval(days=>$1)) OR ($2>0 AND k.rank>$2))
        AND NOT EXISTS(SELECT 1 FROM library_coverage c WHERE c.request_id=q.id)
        AND NOT EXISTS(SELECT 1 FROM library_missing m WHERE m.last_observation_id=q.id)
        AND NOT EXISTS(SELECT 1 FROM library_subtree_reviews t WHERE t.request_id=q.id AND t.state<>'archived')
        AND NOT EXISTS(SELECT 1 FROM pending_deletes p WHERE p.sync_run_id=q.id)
        AND (o.details_archived_at IS NULL OR EXISTS(SELECT 1 FROM library_observation_objects p WHERE p.request_id=q.id))
        ORDER BY o.completed_at,o.request_id LIMIT 1 FOR UPDATE OF o,q,r SKIP LOCKED")
        .bind(days as i32).bind(i64::from(count)).fetch_optional(&mut *tx).await?;
    let Some(saved) = saved else {
        return Ok(0);
    };
    if !saved.progress()?.complete() {
        return Err(DbError::invariant("invalid archive observation"));
    }
    // Recheck after row locks: a reference may have committed while this SELECT
    // waited for a previously acquired observation SHARE lock.
    let protected: bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library_coverage WHERE request_id=$1) OR EXISTS(SELECT 1 FROM library_missing WHERE last_observation_id=$1) OR EXISTS(SELECT 1 FROM pending_deletes WHERE sync_run_id=$1)").bind(saved.request_id).fetch_one(&mut *tx).await?;
    if protected {
        return Ok(0);
    }

    if saved.details_archived_at.is_none() {
        let total: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM library_observation_objects WHERE request_id=$1",
        )
        .bind(saved.request_id)
        .fetch_one(&mut *tx)
        .await?;
        if total != saved.next_offset {
            return Err(DbError::invariant("archive observation facts mismatch"));
        }
        sqlx::query(
            "UPDATE library_observations SET details_archived_at=now() WHERE request_id=$1",
        )
        .bind(saved.request_id)
        .execute(&mut *tx)
        .await?;
    }
    let removed = sqlx::query("DELETE FROM library_observation_objects WHERE (request_id,file_id) IN (
        SELECT request_id,file_id FROM library_observation_objects WHERE request_id=$1 ORDER BY file_id LIMIT 1000)")
        .bind(saved.request_id).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    Ok(removed)
}

pub async fn seed(pool: &PgPool, binding: &Binding) -> Result<(), DbError> {
    sqlx::query("INSERT INTO library_coverage(task_id,directory_id,binding_generation,relative_path)
        SELECT $1,d.dir_id,$2,d.remote_rel_path FROM cloud_dirs d WHERE d.task_id=$1 AND NOT EXISTS(SELECT 1 FROM library_coverage c WHERE c.task_id=d.task_id AND c.directory_id=d.dir_id AND c.binding_generation=$2 AND c.relative_path=d.remote_rel_path)
        UNION SELECT $1,$3,$2,''
        ON CONFLICT(task_id,directory_id) DO UPDATE SET binding_generation=EXCLUDED.binding_generation,relative_path=EXCLUDED.relative_path,
        last_complete_at=CASE WHEN library_coverage.binding_generation=EXCLUDED.binding_generation AND library_coverage.relative_path=EXCLUDED.relative_path THEN library_coverage.last_complete_at END,
        next_due=CASE WHEN library_coverage.binding_generation=EXCLUDED.binding_generation AND library_coverage.relative_path=EXCLUDED.relative_path THEN library_coverage.next_due ELSE now() END
        WHERE library_coverage.binding_generation<>EXCLUDED.binding_generation
            OR library_coverage.relative_path<>EXCLUDED.relative_path")
        .bind(binding.task_id).bind(binding.generation).bind(&binding.root_id).execute(pool).await?;
    Ok(())
}
pub async fn candidates(
    pool: &PgPool,
    task: Uuid,
    limit: usize,
) -> Result<Vec<(String, String, bool)>, DbError> {
    if !(1..=observation::ROTATION_CANDIDATES).contains(&limit) {
        return Err(DbError::invariant("invalid directory candidate limit"));
    }
    sqlx::query_as("SELECT directory_id,relative_path,event_hint FROM library_coverage c WHERE task_id=$1 AND event_hint AND next_due<=now()
        AND NOT EXISTS(SELECT 1 FROM library_requests q WHERE q.task_id=c.task_id AND q.target->>'directory_id'=c.directory_id AND q.source IN ('scheduled','event') AND q.status IN ('waiting','running'))
        ORDER BY next_due,directory_id LIMIT $2")
        .bind(task).bind(limit as i64).fetch_all(pool).await.map_err(Into::into)
}
/// An excluded scope consumes only a scheduling attempt, never an observation.
/// Lock the task generation and compare the directory location so an old filter
/// decision cannot postpone a newly configured or moved scope.
pub async fn defer_excluded(pool: &PgPool, target: &Target) -> Result<bool, Error> {
    target.validate_scope(Scope::Directory)?;
    let mut tx = pool.begin().await.map_err(|_| Error::Unavailable)?;
    let current: Option<(i64, bool)> =
        sqlx::query_as("SELECT library_generation,enabled FROM sync_tasks WHERE id=$1 FOR UPDATE")
            .bind(target.binding.task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| Error::Unavailable)?;
    if current != Some((target.binding.generation, true)) {
        return Err(Error::Changed);
    }
    let updated = sqlx::query("UPDATE library_coverage c SET last_attempt_at=now(),next_due=now()+interval '1 hour',event_hint=false,issue='directory excluded by current sync options'
        WHERE task_id=$1 AND directory_id=$2 AND binding_generation=$3 AND relative_path=$4 AND next_due<=now()
        AND NOT EXISTS(SELECT 1 FROM library_requests q WHERE q.task_id=c.task_id AND q.target->>'directory_id'=c.directory_id AND q.source IN ('scheduled','event') AND q.status IN ('waiting','running'))")
        .bind(target.binding.task_id).bind(&target.directory_id).bind(target.binding.generation).bind(&target.relative_path)
        .execute(&mut *tx).await.map_err(|_| Error::Unavailable)?.rows_affected();
    tx.commit().await.map_err(|_| Error::Unavailable)?;
    Ok(updated == 1)
}
pub async fn rotation_tasks(pool: &PgPool, limit: usize) -> Result<Vec<Uuid>, DbError> {
    rotation_tasks_except(pool, limit, &[]).await
}

/// Exclude busy accounts before applying the fair page limit. Skipping a
/// rotation must not advance its coverage cursor or consume its event hint.
pub async fn rotation_tasks_except(
    pool: &PgPool,
    limit: usize,
    excluded: &[Uuid],
) -> Result<Vec<Uuid>, DbError> {
    if !(1..=32).contains(&limit) {
        return Err(DbError::invariant("invalid rotation limit"));
    }
    sqlx::query_scalar("SELECT t.id FROM sync_tasks t JOIN accounts a ON a.id=t.account_id
        WHERE t.enabled AND a.status='ACTIVE' AND t.account_id <> ALL($2::uuid[])
        AND NOT EXISTS(SELECT 1 FROM library_requests q WHERE q.task_id=t.id AND q.status IN ('waiting','running'))
        AND NOT EXISTS(SELECT 1 FROM account_quota_states q WHERE q.account_id=t.account_id AND q.sync_cooldown_until>now())
        AND EXISTS(SELECT 1 FROM library_coverage c WHERE c.task_id=t.id AND c.event_hint AND c.next_due<=now())
        ORDER BY COALESCE((SELECT max(last_attempt_at) FROM library_coverage c WHERE c.task_id=t.id),'epoch'::timestamptz),t.id LIMIT $1")
        .bind(limit as i64).bind(excluded).fetch_all(pool).await.map_err(Into::into)
}
/// Events only prioritize a known directory. They do not certify coverage.
pub(super) async fn prioritize(
    conn: &mut sqlx::PgConnection,
    task: Uuid,
    directory: &str,
) -> Result<(), DbError> {
    sqlx::query("INSERT INTO library_coverage(task_id,directory_id,binding_generation,relative_path,event_hint)
        SELECT t.id,d.dir_id,t.library_generation,d.remote_rel_path,true FROM cloud_dirs d JOIN sync_tasks t ON t.id=d.task_id WHERE t.id=$1 AND d.dir_id=$2
        ON CONFLICT(task_id,directory_id) DO UPDATE SET next_due=now(),event_hint=true,binding_generation=excluded.binding_generation,relative_path=excluded.relative_path")
        .bind(task).bind(directory).execute(conn).await?;
    Ok(())
}
/// Bounded admission, preserving one fixed target and one active scheduled run per task.
pub async fn enqueue(pool: &PgPool, target: Target, origin: Origin) -> Result<Option<Uuid>, Error> {
    enqueue_directory(pool, target, origin, Actions::Reconcile).await
}

/// Transfer one scope into a durable upsert in the same transaction as its removal.
pub async fn enqueue_output(pool: &PgPool, target: Target) -> Result<Option<Uuid>, Error> {
    enqueue_directory(pool, target, Origin::Scheduled, Actions::Upsert).await
}

async fn enqueue_directory(
    pool: &PgPool,
    target: Target,
    origin: Origin,
    actions: Actions,
) -> Result<Option<Uuid>, Error> {
    target.validate_scope(Scope::Directory)?;
    let source = match origin {
        Origin::Scheduled => "scheduled",
        Origin::Event => "event",
        _ => return Err(Error::Invalid),
    };
    let id = Uuid::now_v7();
    let request = Request::restore_scoped(
        id,
        origin,
        if actions == Actions::Upsert {
            format!("output-catchup:{id}")
        } else {
            format!("directory-{id}")
        },
        target,
        State::Waiting,
        None,
        false,
        Scope::Directory,
        actions,
    )?;
    let target = request.target();
    let mut tx = pool.begin().await.map_err(|_| Error::Unavailable)?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key(LockDomain::LibraryAdmission, Uuid::nil()))
        .execute(&mut *tx)
        .await
        .map_err(|_| Error::Unavailable)?;
    let generation: Option<(i64, bool)> =
        sqlx::query_as("SELECT library_generation,enabled FROM sync_tasks WHERE id=$1 FOR UPDATE")
            .bind(target.binding.task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| Error::Unavailable)?;
    if generation != Some((target.binding.generation, true)) {
        return Err(Error::Changed);
    }
    let (total,own): (i64,i64) = sqlx::query_as("SELECT count(*),count(*) FILTER(WHERE task_id=$1 AND status IN ('waiting','running')) FROM library_requests WHERE status NOT IN ('succeeded','failed','cancelled')")
        .bind(target.binding.task_id).fetch_one(&mut *tx).await.map_err(|_| Error::Unavailable)?;
    if total >= 10_000 || own > 0 {
        return Ok(None);
    }
    sqlx::query("INSERT INTO library_requests(id,task_id,idempotency_key,target,source,scope_kind,actions) VALUES($1,$2,$3,$4,$5,'directory',$6)")
        .bind(id).bind(target.binding.task_id).bind(request.key()).bind(serde_json::to_value(target).map_err(|_| Error::Invalid)?).bind(source).bind(if actions==Actions::Upsert {"upsert"} else {"reconcile"})
        .execute(&mut *tx).await.map_err(|_| Error::Unavailable)?;
    if actions == Actions::Upsert {
        let changed=sqlx::query("UPDATE sync_tasks SET catchup_dirs=NULLIF(catchup_dirs-$2::text,'{}'::jsonb),
            needs_output_catchup=(catchup_dirs-$2::text)<>'{}'::jsonb,catchup_at=CASE WHEN (catchup_dirs-$2::text)<>'{}'::jsonb THEN catchup_at END,updated_at=now()
            WHERE id=$1 AND source_task_id IS NOT NULL AND needs_output_catchup AND catchup_dirs->>$2=$3")
            .bind(target.binding.task_id).bind(&target.relative_path).bind(&target.directory_id)
            .execute(&mut *tx).await.map_err(|_|Error::Unavailable)?;
        if changed.rows_affected() != 1 {
            return Ok(None);
        }
    } else {
        let updated=sqlx::query("UPDATE library_coverage SET request_id=$3,last_attempt_at=now(),event_hint=false,next_due=now()+interval '1 hour' WHERE task_id=$1 AND directory_id=$2 AND relative_path=$4 AND ($5 OR (event_hint AND next_due<=now()))")
        .bind(target.binding.task_id).bind(&target.directory_id).bind(id).bind(&target.relative_path).bind(origin==Origin::Scheduled).execute(&mut *tx).await.map_err(|_| Error::Unavailable)?;
        if origin == Origin::Event && updated.rows_affected() != 1 {
            return Ok(None);
        }
    }
    tx.commit().await.map_err(|_| Error::Unavailable)?;
    Ok(Some(id))
}
pub(crate) async fn settle_in_tx(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    state: State,
    issue: Option<String>,
) -> Result<(), DbError> {
    if !state.terminal() && state != State::NeedsReview {
        return Ok(());
    }
    // Only an explicit, complete root scan started after the most recent gap
    // can retire an unknown scope. Concurrent failed fan-out keeps its marker.
    if state == State::Succeeded {
        sqlx::query("UPDATE sync_tasks t SET needs_output_catchup=false,catchup_dirs=NULL,catchup_at=NULL
            FROM library_requests q JOIN sync_runs r ON r.id=q.run_id
            WHERE q.id=$1 AND q.status='succeeded' AND q.task_id=t.id AND t.needs_output_catchup
            AND q.source='manual' AND q.manual_options->>'mode'='FULL' AND q.target->>'relative_path'=''
            AND r.failed_dirs=0 AND r.status='COMPLETED' AND t.catchup_at<q.created_at")
            .bind(id).execute(&mut *conn).await?;
    }
    sqlx::query("UPDATE library_coverage c SET last_complete_at=CASE WHEN $2 AND o.state='complete' THEN o.completed_at ELSE c.last_complete_at END,
        next_due=CASE WHEN c.event_hint THEN now() ELSE now()+make_interval(secs=>$3) END,issue=$4 FROM library_requests q LEFT JOIN library_observations o ON o.request_id=q.id WHERE c.request_id=$1 AND q.id=$1")
        .bind(id).bind(state==State::Succeeded).bind(if state==State::Succeeded { observation::REVISIT_SECONDS as f64 } else { 3600.0 }).bind(issue)
        .execute(conn).await?;
    Ok(())
}
/// Per-object grace resets on a newer presence fact or binding generation.
pub async fn missing(
    pool: &PgPool,
    request: &Request,
    file: MediaFileId,
    seq: u64,
    version: u64,
) -> Result<Option<(i32, OffsetDateTime)>, DbError> {
    let evidence = get(pool, request.id())
        .await?
        .ok_or_else(|| DbError::invariant("directory evidence missing"))?;
    if evidence.state != "complete" {
        return Ok(None);
    }
    let snapshot = vane_library::cleanup::Snapshot::new(
        request.target().binding.clone(),
        request.scope(),
        request.target().relative_path.clone(),
    )
    .map_err(|_| DbError::invariant("invalid cleanup snapshot"))?;
    super::library_cleanup::begin(pool, request.id(), &snapshot).await?;
    super::library_cleanup::complete(
        pool,
        request.id(),
        &request.target().directory_id,
        evidence
            .completed_at
            .ok_or_else(|| DbError::invariant("directory completion missing"))?,
    )
    .await?;
    super::library_cleanup::missing(pool, request.id(), file, seq, version).await
}
pub async fn live_directory(
    pool: &PgPool,
    task: TaskId,
    directory: &str,
) -> Result<Vec<vane_library::entity::MediaFile>, DbError> {
    super::media_files::list_live_directory(pool, task, directory).await
}

/// A current-ID positive resets grace atomically while preserving administrator
/// protection and any concurrently replaced row. No external call in the transaction.
pub async fn record_presence(
    pool: &PgPool,
    id: MediaFileId,
    version: u64,
    seq: u64,
) -> Result<(), DbError> {
    let version = i64::try_from(version).map_err(|_| DbError::invariant("version overflow"))?;
    let seq = i64::try_from(seq).map_err(|_| DbError::invariant("sequence overflow"))?;
    let mut tx = pool.begin().await?;
    sqlx::query("UPDATE media_files SET last_seen_run_seq=$2,last_seen_at=now(),row_version=row_version+1,updated_at=now() WHERE id=$1 AND row_version=$3 AND last_seen_run_seq<=$2")
        .bind(id.as_uuid()).bind(seq).bind(version).execute(&mut *tx).await?;
    // A positive original-ID fact invalidates derived grace even when a
    // concurrent registration edit prevents its row CAS from matching.
    sqlx::query("DELETE FROM library_missing WHERE media_file_id=$1")
        .bind(id.as_uuid())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

#[derive(Debug, FromRow, serde::Serialize)]
pub struct Coverage {
    pub directory_id: String,
    pub binding_generation: i64,
    pub relative_path: String,
    pub request_id: Option<Uuid>,
    pub last_attempt_at: Option<OffsetDateTime>,
    pub last_complete_at: Option<OffsetDateTime>,
    pub next_due: OffsetDateTime,
    pub issue: Option<String>,
}
pub async fn coverage_page(
    pool: &PgPool,
    task: Uuid,
    after: Option<String>,
) -> Result<Vec<Coverage>, DbError> {
    sqlx::query_as("SELECT * FROM library_coverage WHERE task_id=$1 AND ($2::text IS NULL OR directory_id>$2) ORDER BY directory_id LIMIT 100")
        .bind(task).bind(after).fetch_all(pool).await.map_err(Into::into)
}

/// Restore verifies evidence and fixed scope, not live cloud presence. An open
/// observation remains open and must be revalidated by its original executor.
pub async fn verify_restore(pool: &PgPool) -> Result<usize, DbError> {
    crate::pool::verify_schema(pool).await?;
    super::library_subtrees::verify_restore(pool).await?;
    super::library_cleanup::verify_restore(pool).await?;
    let archive_validation = "(o.details_archived_at IS NULL AND o.next_offset<>(SELECT count(*) FROM library_observation_objects p WHERE p.request_id=o.request_id)) OR (o.details_archived_at IS NOT NULL AND (o.state<>'complete' OR q.status<>'succeeded' OR r.status<>'COMPLETED' OR r.finished_at IS NULL OR o.next_offset<(SELECT count(*) FROM library_observation_objects p WHERE p.request_id=o.request_id) OR EXISTS(SELECT 1 FROM library_coverage c WHERE c.request_id=o.request_id) OR EXISTS(SELECT 1 FROM library_missing m WHERE m.last_observation_id=o.request_id)))";
    let invalid:bool=sqlx::query_scalar(&format!("SELECT EXISTS(SELECT 1 FROM library_observations o JOIN library_requests q ON q.id=o.request_id
        LEFT JOIN sync_runs r ON r.id=q.id WHERE q.scope_kind<>'directory' OR r.scope_kind<>'directory' OR r.id IS NULL
        OR r.task_id<>q.task_id OR r.scope_path IS DISTINCT FROM q.target->>'relative_path'
        OR r.requested_target_id IS DISTINCT FROM q.target->>'directory_id'
        OR (r.finished_at IS NULL AND r.bfs_checkpoint->>'directory_observation' IS DISTINCT FROM 'true')
        OR {archive_validation})"))
        .fetch_one(pool).await?;
    if invalid {
        return Err(DbError::invariant(
            "invalid library observation recovery binding",
        ));
    }
    let projection = "*";
    let mut after = None;
    let mut count = 0;
    loop {
        let rows:Vec<Observation>=sqlx::query_as(&format!("SELECT {projection} FROM library_observations WHERE ($1::uuid IS NULL OR request_id>$1) ORDER BY request_id LIMIT 100"))
            .bind(after).fetch_all(pool).await?;
        if rows.is_empty() {
            return Ok(count);
        }
        for row in rows {
            row.progress()?;
            after = Some(row.request_id);
            count += 1;
        }
    }
}
