//! Persistent known-member reviews. All writes are local transactions.
use crate::DbError;
use sqlx::{FromRow, PgPool, Postgres, Transaction};
use uuid::Uuid;
use vane_core::ids::MediaFileId;
use vane_library::{
    Error, Request, Target,
    subtree::{self, Fact, Kind, Member, Plan, Probe},
};

fn invalid() -> DbError {
    DbError::invariant("invalid known subtree review")
}
#[derive(Debug, FromRow)]
struct Review {
    id: Uuid,
    target: serde_json::Value,
    directory_id: String,
    relative_path: String,
    member_count: i32,
    state: String,
}
#[derive(Debug, FromRow)]
struct SavedMember {
    object_id: String,
    member: serde_json::Value,
    fact: Option<String>,
}
fn fact(value: &str) -> Result<Fact, DbError> {
    match value {
        "missing" => Ok(Fact::Missing),
        "present" => Ok(Fact::Present),
        "unknown" => Ok(Fact::Unknown),
        _ => Err(invalid()),
    }
}
async fn members(pool: &PgPool, id: Uuid) -> Result<Vec<SavedMember>, DbError> {
    sqlx::query_as("SELECT object_id,member,fact FROM library_subtree_members WHERE review_id=$1 ORDER BY object_id LIMIT 50001").bind(id).fetch_all(pool).await.map_err(Into::into)
}
fn restore(review: &Review, rows: &[SavedMember]) -> Result<Plan, DbError> {
    let target: Target = serde_json::from_value(review.target.clone()).map_err(|_| invalid())?;
    if rows.len() != review.member_count as usize {
        return Err(invalid());
    }
    let mut ms = Vec::with_capacity(rows.len());
    for row in rows {
        let m: Member = serde_json::from_value(row.member.clone()).map_err(|_| invalid())?;
        if m.id() != row.object_id {
            return Err(invalid());
        }
        ms.push(m);
    }
    Plan::new(
        target,
        review.directory_id.clone(),
        review.relative_path.clone(),
        ms,
    )
    .map_err(|_| invalid())
}
/// Fence local publication against cancellation, binding changes and recovery.
/// All locks are released before the next cloud call.
async fn admit(tx: &mut Transaction<'_, Postgres>, request: Uuid) -> Result<Target, DbError> {
    sqlx::query("LOCK TABLE recovery_admission,recovery_admission_audit IN SHARE MODE")
        .execute(&mut **tx)
        .await?;
    let allowed: bool = sqlx::query_scalar("SELECT COALESCE((SELECT NOT held FROM recovery_admission WHERE singleton),NOT EXISTS(SELECT 1 FROM recovery_admission_audit))")
        .fetch_one(&mut **tx).await?;
    if !allowed {
        return Err(DbError::RecoveryHeld);
    }
    let saved: Option<(serde_json::Value,)> = sqlx::query_as("SELECT q.target FROM library_requests q JOIN sync_tasks t ON t.id=q.task_id JOIN accounts a ON a.id=t.account_id WHERE q.id=$1 AND q.status='running' AND NOT q.cancel_requested AND t.enabled AND t.retired_at IS NULL AND a.status='ACTIVE' AND q.actions='reconcile' AND q.scope_kind='directory' FOR SHARE OF q,t,a")
        .bind(request).fetch_optional(&mut **tx).await?;
    let target: Target =
        serde_json::from_value(saved.ok_or_else(invalid)?.0).map_err(|_| invalid())?;
    target
        .validate_scope(vane_library::Scope::Directory)
        .map_err(|_| invalid())?;
    let binding: (Uuid,String,String,i64) = sqlx::query_as("SELECT account_id,remote_root_id,remote_root_path,library_generation FROM sync_tasks WHERE id=$1")
        .bind(target.binding.task_id).fetch_one(&mut **tx).await?;
    if binding
        != (
            target.binding.account_id,
            target.binding.root_id.clone(),
            target.binding.root_path.clone(),
            target.binding.generation,
        )
    {
        return Err(invalid());
    }
    Ok(target)
}
/// Only a complete parent observation nominates direct children. Its absence
/// says nothing about the original IDs of descendants.
pub async fn register(
    pool: &PgPool,
    request: &Request,
    seq: u64,
    options: &vane_library::sync_options::SyncOptions,
) -> Result<(), DbError> {
    if request.actions() != vane_library::Actions::Reconcile {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    if admit(&mut tx, request.id()).await? != *request.target() {
        return Err(invalid());
    }
    let saved:(String,bool,bool)=sqlx::query_as("SELECT o.state,o.subtrees_registered,o.details_archived_at IS NULL FROM library_observations o WHERE request_id=$1 FOR UPDATE")
        .bind(request.id()).fetch_one(&mut *tx).await?;
    if saved.1 {
        return Ok(());
    }
    if saved.0 != "complete" || !saved.2 || request.actions() != vane_library::Actions::Reconcile {
        return Err(invalid());
    }
    let target = request.target();
    let seq = i64::try_from(seq).map_err(|_| invalid())?;
    let roots:Vec<(String,String)>=sqlx::query_as("SELECT dir_id,remote_rel_path FROM cloud_dirs d WHERE task_id=$1 AND parent_dir_id=$2 AND last_seen_run_seq<$3 AND NOT EXISTS(SELECT 1 FROM library_observation_objects o WHERE o.request_id=$4 AND o.file_id=d.dir_id) ORDER BY dir_id LIMIT 101")
        .bind(target.binding.task_id).bind(&target.directory_id).bind(seq).bind(request.id()).fetch_all(&mut *tx).await?;
    if roots.len() > 100 {
        return Err(invalid());
    }
    let mut total_members = 0;
    for (id, path) in roots {
        if !options.includes_directory(&path) {
            continue;
        }
        let raw:Vec<serde_json::Value>=sqlx::query_scalar("SELECT member FROM (
            SELECT dir_id AS object_id,jsonb_build_object('object_id',dir_id,'parent_id',parent_dir_id,'relative_path',remote_rel_path,'kind','directory','media_id',NULL,'row_version',NULL) AS member FROM cloud_dirs WHERE task_id=$1 AND (remote_rel_path=$2 OR starts_with(remote_rel_path,$2||'/'))
            UNION ALL SELECT file_id,jsonb_build_object('object_id',file_id,'parent_id',(SELECT d.dir_id FROM cloud_dirs d WHERE d.task_id=f.task_id AND d.remote_rel_path=regexp_replace(f.remote_rel_path,'(^|/)[^/]+$','')),'relative_path',remote_rel_path,'kind','file','media_id',id,'row_version',row_version) FROM media_files f WHERE task_id=$1 AND status<>'DELETED' AND starts_with(remote_rel_path,$2||'/')
            ) s ORDER BY object_id LIMIT 50001")
            .bind(target.binding.task_id).bind(&path).fetch_all(&mut *tx).await?;
        let ms = raw
            .into_iter()
            .map(serde_json::from_value::<Member>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| invalid())?;
        let plan = Plan::new(target.clone(), id, path, ms).map_err(|_| invalid())?;
        total_members += plan.members().len();
        if total_members > subtree::MAX_MEMBERS {
            return Err(invalid());
        }
        let review = Uuid::now_v7();
        sqlx::query("INSERT INTO library_subtree_reviews(id,request_id,target,directory_id,relative_path,member_count) VALUES($1,$2,$3,$4,$5,$6)")
            .bind(review).bind(request.id()).bind(serde_json::to_value(target)?).bind(plan.root()).bind(plan.path()).bind(plan.members().len() as i32).execute(&mut *tx).await?;
        let ids: Vec<_> = plan.members().iter().map(|m| m.id().to_owned()).collect();
        let values: Vec<_> = plan
            .members()
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()?;
        sqlx::query("INSERT INTO library_subtree_members(review_id,object_id,member) SELECT $1,id,member FROM UNNEST($2::text[],$3::jsonb[]) AS m(id,member)")
            .bind(review).bind(ids).bind(values).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE library_observations SET subtrees_registered=true WHERE request_id=$1")
        .bind(request.id())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}
pub struct Store {
    pub pool: PgPool,
    pub request: Uuid,
    pub seq: u64,
}
#[async_trait::async_trait]
impl subtree::Store for Store {
    async fn next(&self) -> Result<Option<Probe>, Error> {
        let row:Option<(Uuid,String,serde_json::Value)>=sqlx::query_as("SELECT r.id,m.object_id,m.member FROM library_subtree_reviews r JOIN library_subtree_members m ON m.review_id=r.id WHERE r.request_id=$1 AND r.state='open' AND m.fact IS NULL ORDER BY r.id,m.object_id LIMIT 1")
            .bind(self.request).fetch_optional(&self.pool).await.map_err(|_|Error::Unavailable)?;
        row.map(|(review_id, id, value)| {
            let member: Member = serde_json::from_value(value).map_err(|_| Error::Invalid)?;
            if member.id() != id {
                return Err(Error::Invalid);
            }
            Ok(Probe { review_id, member })
        })
        .transpose()
    }
    async fn record(&self, probe: &Probe, value: Fact) -> Result<(), Error> {
        let value = match value {
            Fact::Missing => "missing",
            Fact::Present => "present",
            Fact::Unknown => "unknown",
        };
        let mut tx = self.pool.begin().await.map_err(|_| Error::Unavailable)?;
        let target = admit(&mut tx, self.request)
            .await
            .map_err(|_| Error::Changed)?;
        let changed=sqlx::query("UPDATE library_subtree_members m SET fact=$3,observed_at=now() FROM library_subtree_reviews r JOIN library_observations o ON o.request_id=r.request_id WHERE m.review_id=$1 AND m.object_id=$2 AND m.member=$4 AND m.fact IS NULL AND r.id=m.review_id AND r.request_id=$5 AND r.state='open' AND r.target=$6 AND o.state='complete' AND o.details_archived_at IS NULL")
            .bind(probe.review_id).bind(probe.member.id()).bind(value).bind(serde_json::to_value(&probe.member).map_err(|_|Error::Invalid)?).bind(self.request).bind(serde_json::to_value(target).map_err(|_|Error::Invalid)?).execute(&mut *tx).await.map_err(|_|Error::Unavailable)?.rows_affected();
        if changed != 1 {
            return Err(Error::Changed);
        }
        if value == "present"
            && let (Some(id), Some(version)) = (probe.member.media_id(), probe.member.version())
        {
            sqlx::query("UPDATE media_files SET last_seen_run_seq=$2,last_seen_at=now(),missing_scans=0,row_version=row_version+1,updated_at=now() WHERE id=$1 AND row_version=$3 AND last_seen_run_seq<=$2")
                .bind(id).bind(i64::try_from(self.seq).map_err(|_|Error::Invalid)?).bind(i64::try_from(version).map_err(|_|Error::Invalid)?).execute(&mut *tx).await.map_err(|_|Error::Unavailable)?;
            // Keep the fact and grace reset atomic; a stale registration
            // version cannot preserve earlier Missing eligibility.
            sqlx::query("DELETE FROM library_missing WHERE media_file_id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(|_| Error::Unavailable)?;
        }
        tx.commit().await.map_err(|_| Error::Unavailable)?;
        Ok(())
    }
    async fn finish(&self) -> Result<(), Error> {
        let mut tx = self.pool.begin().await.map_err(|_| Error::Unavailable)?;
        admit(&mut tx, self.request)
            .await
            .map_err(|_| Error::Changed)?;
        sqlx::query("UPDATE library_subtree_reviews r SET state=CASE WHEN EXISTS(SELECT 1 FROM library_subtree_members m WHERE m.review_id=r.id AND m.fact<>'missing') THEN 'deferred' ELSE 'complete' END,completed_at=now(),issue=CASE WHEN EXISTS(SELECT 1 FROM library_subtree_members m WHERE m.review_id=r.id AND m.fact<>'missing') THEN 'object_not_missing' END WHERE request_id=$1 AND state='open' AND NOT EXISTS(SELECT 1 FROM library_subtree_members m WHERE m.review_id=r.id AND m.fact IS NULL)")
            .bind(self.request).execute(&mut *tx).await.map_err(|_|Error::Unavailable)?;
        tx.commit().await.map_err(|_| Error::Unavailable)?;
        Ok(())
    }
}
#[derive(Debug)]
pub struct Ready {
    pub review_id: Uuid,
    pub root_id: String,
    pub files: Vec<(MediaFileId, u64)>,
}
/// Checked snapshots can extend the selected local cleanup scope. Each file
/// still needs a new point-of-effect lookup and its original row version.
pub async fn ready(pool: &PgPool, request: &Request, seq: u64) -> Result<Vec<Ready>, DbError> {
    let reviews:Vec<Review>=sqlx::query_as("SELECT * FROM library_subtree_reviews WHERE request_id=$1 AND state='complete' AND completed_at>now()-interval '24 hours' ORDER BY id LIMIT 101")
        .bind(request.id()).fetch_all(pool).await?;
    if reviews.len() > 100 {
        return Err(invalid());
    }
    let mut ready = Vec::new();
    let mut total_members = 0;
    for r in reviews {
        let rows = members(pool, r.id).await?;
        total_members += rows.len();
        if total_members > subtree::MAX_MEMBERS {
            return Err(invalid());
        }
        let plan = restore(&r, &rows)?;
        if plan.target() != request.target() {
            return Err(invalid());
        }
        let facts = rows
            .iter()
            .map(|m| m.fact.as_deref().ok_or_else(invalid).and_then(fact))
            .collect::<Result<Vec<_>, _>>()?;
        if !subtree::confirmed_missing(&plan, &facts) {
            continue;
        }
        let mut files = Vec::new();
        let mut unchanged = true;
        for m in plan.members() {
            match m.kind() {
                Kind::Directory => {
                    let current = super::cloud_dirs::by_dir_id(
                        pool,
                        vane_core::ids::TaskId::from_uuid(request.target().binding.task_id),
                        m.id(),
                    )
                    .await?;
                    unchanged &= current.is_some_and(|d| {
                        d.remote_rel_path == m.path()
                            && d.parent_dir_id.as_deref() == Some(m.parent())
                            && d.last_seen_run_seq < i64::try_from(seq).unwrap_or(i64::MIN)
                    });
                }
                Kind::File => {
                    let id = MediaFileId::from_uuid(m.media_id().ok_or_else(invalid)?);
                    let version = m.version().ok_or_else(invalid)?;
                    let current = super::media_files::get(pool, id).await?;
                    unchanged &= current.is_some_and(|f| {
                        f.task_id().as_uuid() == request.target().binding.task_id
                            && f.file_id().as_str() == m.id()
                            && f.remote_rel_path() == m.path()
                            && f.row_version() == version
                            && f.last_seen_run_seq() < seq
                    });
                    files.push((id, version));
                }
            }
        }
        if unchanged {
            ready.push(Ready {
                review_id: r.id,
                root_id: r.directory_id,
                files,
            });
        }
    }
    Ok(ready)
}
pub async fn defer(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    sqlx::query("UPDATE library_subtree_reviews SET state='deferred',issue='current_root_not_missing' WHERE id=$1").bind(id).execute(pool).await?;
    Ok(())
}
/// A budget approval may use only an originally reviewed member. Freezing
/// increments its row version once; it does not change the saved identity.
pub async fn approval_root(
    pool: &PgPool,
    request: Uuid,
    file: &vane_library::entity::MediaFile,
) -> Result<Option<String>, DbError> {
    reviewed_root(pool, request, file, 1).await
}
pub async fn observed_root(
    pool: &PgPool,
    request: Uuid,
    file: &vane_library::entity::MediaFile,
) -> Result<Option<String>, DbError> {
    reviewed_root(pool, request, file, 0).await
}
async fn reviewed_root(
    pool: &PgPool,
    request: Uuid,
    file: &vane_library::entity::MediaFile,
    increment: u64,
) -> Result<Option<String>, DbError> {
    let reviews: Vec<Review> = sqlx::query_as("SELECT r.* FROM library_subtree_reviews r JOIN library_subtree_members m ON m.review_id=r.id WHERE r.request_id=$1 AND r.state='complete' AND m.object_id=$2 AND m.member->>'media_id'=$3 LIMIT 2")
        .bind(request).bind(file.file_id().as_str()).bind(file.id().as_uuid().to_string()).fetch_all(pool).await?;
    if reviews.len() != 1 {
        return Ok(None);
    }
    let review = &reviews[0];
    let rows = members(pool, review.id).await?;
    let plan = restore(review, &rows)?;
    let facts = rows
        .iter()
        .map(|m| m.fact.as_deref().ok_or_else(invalid).and_then(fact))
        .collect::<Result<Vec<_>, _>>()?;
    if !subtree::confirmed_missing(&plan, &facts) {
        return Ok(None);
    }
    Ok(plan
        .members()
        .iter()
        .find(|m| {
            m.media_id() == Some(file.id().as_uuid())
                && m.id() == file.file_id().as_str()
                && m.path() == file.remote_rel_path()
                && m.version().and_then(|v| v.checked_add(increment)) == Some(file.row_version())
        })
        .map(|_| review.directory_id.clone()))
}
pub async fn verify_restore(pool: &PgPool) -> Result<usize, DbError> {
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.library_subtree_reviews') IS NOT NULL")
            .fetch_one(pool)
            .await?;
    if !exists {
        return Ok(0);
    }
    let invalid_rows:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library_subtree_reviews r JOIN library_requests q ON q.id=r.request_id JOIN library_observations o ON o.request_id=r.request_id WHERE r.target<>q.target OR NOT o.subtrees_registered OR q.scope_kind<>'directory' OR q.actions<>'reconcile' OR o.state<>'complete' OR (r.state='archived' AND q.status NOT IN ('succeeded','failed','cancelled')))")
        .fetch_one(pool).await?;
    if invalid_rows {
        return Err(invalid());
    }
    let mut after = None;
    let mut count = 0;
    loop {
        let reviews:Vec<Review>=sqlx::query_as("SELECT * FROM library_subtree_reviews WHERE ($1::uuid IS NULL OR id>$1) ORDER BY id LIMIT 100").bind(after).fetch_all(pool).await?;
        if reviews.is_empty() {
            return Ok(count);
        }
        for r in reviews {
            let rows = members(pool, r.id).await?;
            if r.state != "archived" {
                let plan = restore(&r, &rows)?;
                if matches!(r.state.as_str(), "complete" | "deferred")
                    && rows.iter().any(|m| m.fact.is_none())
                {
                    return Err(invalid());
                }
                if r.state == "complete" {
                    let facts = rows
                        .iter()
                        .map(|m| m.fact.as_deref().ok_or_else(invalid).and_then(fact))
                        .collect::<Result<Vec<_>, _>>()?;
                    if !subtree::confirmed_missing(&plan, &facts) {
                        return Err(invalid());
                    }
                }
            } else {
                if rows.len() > r.member_count as usize {
                    return Err(invalid());
                }
                let target: Target =
                    serde_json::from_value(r.target.clone()).map_err(|_| invalid())?;
                let ms = rows
                    .iter()
                    .map(|row| {
                        let member: Member =
                            serde_json::from_value(row.member.clone()).map_err(|_| invalid())?;
                        if member.id() != row.object_id {
                            return Err(invalid());
                        }
                        Ok(member)
                    })
                    .collect::<Result<Vec<_>, DbError>>()?;
                Plan::validate_archived(&target, &r.directory_id, &r.relative_path, &ms)
                    .map_err(|_| invalid())?;
            }
            after = Some(r.id);
            count += 1;
        }
    }
}

/// Trim only terminal, superseded review details under the existing history
/// policy. Archived summaries never grant execution or Missing eligibility.
pub async fn prune(pool: &PgPool, days: u32, count: u32) -> Result<u64, DbError> {
    if days > 36500 || count > 10_000_000 {
        return Err(invalid());
    }
    if days == 0 && count == 0 {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let id:Option<Uuid>=sqlx::query_scalar("WITH ranked AS (
        SELECT o.request_id,row_number() OVER(PARTITION BY q.task_id ORDER BY o.completed_at DESC,o.request_id DESC) AS rank FROM library_observations o JOIN library_requests q ON q.id=o.request_id WHERE q.status IN ('succeeded','failed','cancelled') AND o.state='complete'
        ) SELECT r.id FROM library_subtree_reviews r JOIN ranked k ON k.request_id=r.request_id JOIN library_observations o ON o.request_id=r.request_id JOIN library_requests q ON q.id=r.request_id JOIN sync_runs s ON s.id=r.request_id
        WHERE (($1>0 AND o.completed_at<now()-make_interval(days=>$1)) OR ($2>0 AND k.rank>$2))
        AND s.status NOT IN ('RUNNING','PAUSED_COOLDOWN') AND s.finished_at IS NOT NULL
        AND NOT EXISTS(SELECT 1 FROM library_coverage c WHERE c.request_id=r.request_id)
        AND NOT EXISTS(SELECT 1 FROM library_missing m WHERE m.last_observation_id=r.request_id)
        AND NOT EXISTS(SELECT 1 FROM pending_deletes p WHERE p.sync_run_id=r.request_id)
        AND (r.state<>'archived' OR EXISTS(SELECT 1 FROM library_subtree_members m WHERE m.review_id=r.id))
        ORDER BY o.completed_at,r.id LIMIT 1 FOR UPDATE OF r,o,q,s SKIP LOCKED")
        .bind(days as i32).bind(i64::from(count)).fetch_optional(&mut *tx).await?;
    let Some(id) = id else {
        return Ok(0);
    };
    // A new reference can commit while row locks are being acquired.
    let protected: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM library_coverage c JOIN library_subtree_reviews r ON r.request_id=c.request_id WHERE r.id=$1) OR EXISTS(SELECT 1 FROM library_missing m JOIN library_subtree_reviews r ON r.request_id=m.last_observation_id WHERE r.id=$1) OR EXISTS(SELECT 1 FROM pending_deletes p JOIN library_subtree_reviews r ON r.request_id=p.sync_run_id WHERE r.id=$1) OR EXISTS(SELECT 1 FROM sync_runs s JOIN library_subtree_reviews r ON r.request_id=s.id WHERE r.id=$1 AND (s.status IN ('RUNNING','PAUSED_COOLDOWN') OR s.finished_at IS NULL))")
        .bind(id).fetch_one(&mut *tx).await?;
    if protected {
        return Ok(0);
    }
    sqlx::query(
        "UPDATE library_subtree_reviews SET state='archived',issue='history_archived' WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let n=sqlx::query("DELETE FROM library_subtree_members WHERE (review_id,object_id) IN(SELECT review_id,object_id FROM library_subtree_members WHERE review_id=$1 ORDER BY object_id LIMIT 1000)").bind(id).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    Ok(n)
}
