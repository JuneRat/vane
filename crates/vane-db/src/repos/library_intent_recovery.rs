//! Read-only context snapshots and atomic settlement of reviewed local intents.
use crate::rows::{MediaFileRow, SyncTaskRow};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vane_core::{enums::DriverKind, ids::MediaFileId};
use vane_library::{
    entity::{MediaFile, SyncTask},
    intent_recovery::{self as domain, Action, Disposition, DispositionSnapshot, Error, Result},
};

fn storage<E>(_: E) -> Error {
    Error::Unavailable
}
pub struct Context {
    pub epoch: Uuid,
    pub file: MediaFile,
    pub task: SyncTask,
    pub driver: DriverKind,
    basis: Value,
}
#[derive(sqlx::FromRow)]
struct AuditRow {
    id: Uuid,
    epoch: Uuid,
    media_file_id: Uuid,
    task_id: Uuid,
    expected_row_version: i64,
    closed_row_version: i64,
    review_hash: String,
    policy_hash: String,
    basis: Value,
    disposition: Value,
}
impl Context {
    pub fn hash(&self, policy_hash: &str) -> Result<String> {
        hash(&self.basis, policy_hash)
    }
}
fn hash(basis: &Value, policy_hash: &str) -> Result<String> {
    if !domain::valid_hash(policy_hash) {
        return Err(Error::Changed);
    }
    Ok(blake3::hash(
        serde_json::to_vec(&json!({"basis":basis,"policy":policy_hash}))
            .map_err(storage)?
            .as_slice(),
    )
    .to_hex()
    .to_string())
}
async fn checked_basis(conn: &mut PgConnection, basis: Value) -> Result<Context> {
    let epoch =
        serde_json::from_value::<Uuid>(basis["epoch"].clone()).map_err(|_| Error::Changed)?;
    if epoch.is_nil() || basis["unsettled"] != false {
        return Err(Error::Unsettled);
    }
    let file: MediaFileRow =
        sqlx::query_as("SELECT * FROM jsonb_populate_record(NULL::media_files,$1)")
            .bind(&basis["file"])
            .fetch_one(&mut *conn)
            .await
            .map_err(storage)?;
    let file = MediaFile::try_from(file).map_err(|_| Error::Changed)?;
    let task: SyncTaskRow =
        sqlx::query_as("SELECT * FROM jsonb_populate_record(NULL::sync_tasks,$1)")
            .bind(&basis["task"])
            .fetch_one(&mut *conn)
            .await
            .map_err(storage)?;
    let task = SyncTask::try_from(task).map_err(|_| Error::Changed)?;
    let driver = basis["account"]["driver"]
        .as_str()
        .ok_or(Error::Changed)?
        .parse::<DriverKind>()
        .map_err(|_| Error::Changed)?;
    let account = serde_json::from_value::<Uuid>(basis["account"]["id"].clone())
        .map_err(|_| Error::Changed)?;
    basis["account"]["status"]
        .as_str()
        .ok_or(Error::Changed)?
        .parse::<vane_core::enums::AccountStatus>()
        .map_err(|_| Error::Changed)?;
    for field in ["version", "quota_version"] {
        if basis["account"][field].as_i64().is_none_or(|n| n < 1) {
            return Err(Error::Changed);
        }
    }
    serde_json::from_value::<crate::json::QuotaConfigJson>(basis["account"]["quota"].clone())
        .map_err(|_| Error::Changed)?
        .to_limits()
        .map_err(|_| Error::Changed)?;
    if !basis["identity"].is_null() {
        vane_cloud::account::UserIdentity::parse(
            basis["identity"]["user_id"]
                .as_str()
                .ok_or(Error::Changed)?,
        )
        .map_err(|_| Error::Changed)?;
    }
    if account != file.account_id().as_uuid()
        || account != task.account_id().as_uuid()
        || file.task_id() != task.id()
        || file.driver_kind() != driver
    {
        return Err(Error::Changed);
    }
    Ok(Context {
        epoch,
        file,
        task,
        driver,
        basis,
    })
}
async fn context_on(conn: &mut PgConnection, id: MediaFileId, held_only: bool) -> Result<Context> {
    let basis: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('epoch',r.epoch,'file',to_jsonb(f),'task',to_jsonb(t),
         'account',jsonb_build_object('id',a.id,'driver',a.driver_kind,'status',a.status,'version',a.token_version,
             'quota_version',a.quota_revision,'quota',a.quota_config),
         'identity',(SELECT jsonb_build_object('user_id',i.user_id,'session',i.last_auth_session_id) FROM account_115_identities i WHERE i.account_id=a.id),
         'unsettled',EXISTS(SELECT 1 FROM sync_runs s WHERE s.task_id=t.id AND s.status IN ('RUNNING','PAUSED_COOLDOWN'))
             OR EXISTS(SELECT 1 FROM library_requests q WHERE q.task_id=t.id AND q.status NOT IN ('succeeded','failed','cancelled')))
         FROM media_files f JOIN sync_tasks t ON t.id=f.task_id JOIN accounts a ON a.id=t.account_id
         JOIN recovery_admission r ON r.singleton AND (r.held OR NOT $2) WHERE f.id=$1")
        .bind(id.as_uuid()).bind(held_only).fetch_optional(&mut *conn).await.map_err(storage)?;
    let Some(basis) = basis else {
        let held: bool = sqlx::query_scalar(
            "SELECT COALESCE((SELECT held FROM recovery_admission WHERE singleton),false)",
        )
        .fetch_one(&mut *conn)
        .await
        .map_err(storage)?;
        return Err(if held { Error::Missing } else { Error::NotHeld });
    };
    let context = checked_basis(conn, basis).await?;
    if context.file.id() != id {
        return Err(Error::Changed);
    }
    Ok(context)
}
pub async fn load(pool: &PgPool, id: MediaFileId) -> Result<Context> {
    let mut tx = pool.begin().await.map_err(storage)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    let context = context_on(&mut tx, id, true).await?;
    tx.commit().await.map_err(storage)?;
    Ok(context)
}
async fn restored(
    conn: &mut PgConnection,
    value: Value,
    basis: Value,
    policy_hash: &str,
) -> Result<Disposition> {
    let snapshot: DispositionSnapshot =
        serde_json::from_value(value).map_err(|_| Error::Changed)?;
    let disposition = Disposition::restore(snapshot)?;
    let context = checked_basis(conn, basis).await?;
    let snapshot = disposition.snapshot();
    let review = &snapshot.review;
    if review.epoch != context.epoch
        || review.file_id != context.file.id().as_uuid()
        || review.task_id != context.task.id().as_uuid()
        || review.row_version != context.file.row_version().to_string()
        || review.status != context.file.status()
        || Some(review.source_path.as_str()) != context.file.local_rel_path()
        || review.target_path.as_deref() != context.file.pending_target_path()
        || review.binding_hash != context.hash(policy_hash)?
    {
        return Err(Error::Changed);
    }
    Ok(disposition)
}
pub async fn replay(
    pool: &PgPool,
    id: MediaFileId,
    epoch: Uuid,
    hash: &str,
    action: Action,
) -> Result<Option<Disposition>> {
    let state: Option<(Uuid, bool)> =
        sqlx::query_as("SELECT epoch,held FROM recovery_admission WHERE singleton")
            .fetch_optional(pool)
            .await
            .map_err(storage)?;
    let Some((current, held)) = state else {
        return Err(Error::NotHeld);
    };
    if current != epoch {
        return Err(Error::Changed);
    }
    let row: Option<(Value,Value,String)> = sqlx::query_as(
        "SELECT disposition,basis,policy_hash FROM library_intent_dispositions WHERE media_file_id=$1 AND epoch=$2 ORDER BY expected_row_version DESC LIMIT 1")
        .bind(id.as_uuid()).bind(epoch).fetch_optional(pool).await.map_err(storage)?;
    if let Some((value, basis, policy)) = row {
        let mut connection = pool.acquire().await.map_err(storage)?;
        let saved = restored(&mut connection, value, basis, &policy).await?;
        if saved.snapshot().review_hash != hash
            || saved.snapshot().action != action
            || saved.snapshot().review.file_id != id.as_uuid()
            || saved.snapshot().review.epoch != epoch
        {
            return Err(Error::Changed);
        }
        return Ok(Some(saved));
    }
    if !held {
        return Err(Error::NotHeld);
    }
    Ok(None)
}
/// Reconstruct the original read input only while its settlement and bindings
/// are still current. Replays also observe the original source/target paths.
pub async fn replay_context(
    pool: &PgPool,
    disposition: &Disposition,
    policy_hash: &str,
) -> Result<Context> {
    let s = disposition.snapshot();
    let mut tx = pool.begin().await.map_err(storage)?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    let basis: Value = sqlx::query_scalar(
        "SELECT basis FROM library_intent_dispositions WHERE media_file_id=$1 AND epoch=$2 AND expected_row_version=$3")
        .bind(s.review.file_id).bind(s.review.epoch)
        .bind(version_number(&s.review.row_version)?).fetch_one(&mut *tx).await.map_err(storage)?;
    let saved = restored(
        &mut tx,
        serde_json::to_value(s).map_err(storage)?,
        basis.clone(),
        policy_hash,
    )
    .await?;
    let context = checked_basis(&mut tx, basis).await?;
    let current = context_on(&mut tx, context.file.id(), false).await?;
    let mut expected_basis = context.basis.clone();
    expected_basis["file"]["status"] = json!(s.settlement.status.as_str());
    expected_basis["file"]["local_rel_path"] = json!(s.settlement.local_rel_path);
    expected_basis["file"]["pending_target_path"] = Value::Null;
    expected_basis["file"]["row_version"] =
        json!(version_number(&saved.snapshot().closed_version)?);
    let mut current_basis = current.basis;
    for basis in [&mut expected_basis, &mut current_basis] {
        basis["file"]
            .as_object_mut()
            .ok_or(Error::Changed)?
            .remove("updated_at");
    }
    if expected_basis != current_basis {
        return Err(Error::Changed);
    }
    tx.commit().await.map_err(storage)?;
    Ok(context)
}
fn version_number(value: &str) -> Result<i64> {
    value.parse().map_err(|_| Error::Changed)
}
pub async fn settle(
    pool: &PgPool,
    expected: &Context,
    policy_hash: &str,
    disposition: &Disposition,
) -> Result<()> {
    let s = disposition.snapshot();
    if s.review.binding_hash != expected.hash(policy_hash)?
        || s.review.epoch != expected.epoch
        || s.review.file_id != expected.file.id().as_uuid()
        || s.review.task_id != expected.task.id().as_uuid()
        || s.review.row_version != expected.file.row_version().to_string()
        || s.review.status != expected.file.status()
        || Some(s.review.source_path.as_str()) != expected.file.local_rel_path()
        || s.review.target_path.as_deref() != expected.file.pending_target_path()
    {
        return Err(Error::Changed);
    }
    let mut tx = pool.begin().await.map_err(storage)?;
    sqlx::query("SET LOCAL lock_timeout='3s'")
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    let epoch: Option<Uuid> = sqlx::query_scalar(
        "SELECT epoch FROM recovery_admission WHERE singleton AND held FOR UPDATE",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(storage)?;
    if epoch != Some(expected.epoch) {
        return Err(Error::Changed);
    }
    sqlx::query("SELECT id FROM sync_tasks WHERE id=$1 FOR SHARE")
        .bind(expected.task.id().as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    sqlx::query("SELECT id FROM accounts WHERE id=$1 FOR SHARE")
        .bind(expected.file.account_id().as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    sqlx::query("SELECT id FROM media_files WHERE id=$1 FOR UPDATE")
        .bind(expected.file.id().as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    sqlx::query("LOCK TABLE sync_runs,library_requests,account_115_identities IN SHARE MODE")
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    let current = context_on(&mut tx, expected.file.id(), true).await?;
    if current.basis != expected.basis {
        return Err(Error::Changed);
    }
    let version: Option<i64> = sqlx::query_scalar(
        "UPDATE media_files SET status=$2,local_rel_path=$3,pending_target_path=NULL,row_version=row_version+1,updated_at=now()
         WHERE id=$1 AND row_version=$4 AND status=$5 RETURNING row_version")
        .bind(expected.file.id().as_uuid()).bind(s.settlement.status.as_str()).bind(&s.settlement.local_rel_path)
        .bind(expected.file.row_version() as i64).bind(expected.file.status().as_str())
        .fetch_optional(&mut *tx).await.map_err(storage)?;
    if version.map(|v| v.to_string()).as_deref() != Some(&s.closed_version) {
        return Err(Error::Changed);
    }
    sqlx::query("INSERT INTO library_intent_dispositions(epoch,media_file_id,task_id,expected_row_version,closed_row_version,review_hash,policy_hash,basis,disposition) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)")
        .bind(s.review.epoch).bind(s.review.file_id).bind(s.review.task_id).bind(expected.file.row_version() as i64)
        .bind(version.ok_or(Error::Changed)?).bind(&s.review_hash).bind(policy_hash).bind(&expected.basis)
        .bind(serde_json::to_value(s).map_err(storage)?).execute(&mut *tx).await.map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    Ok(())
}
pub async fn verify_restore(pool: &PgPool) -> Result<()> {
    let migration: Option<bool> =
        sqlx::query_scalar("SELECT success FROM _sqlx_migrations WHERE version=35")
            .fetch_optional(pool)
            .await
            .map_err(storage)?;
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.library_intent_dispositions') IS NOT NULL")
            .fetch_one(pool)
            .await
            .map_err(storage)?;
    if migration == Some(false) || (!exists && migration.is_some()) {
        return Err(Error::Changed);
    }
    if !exists {
        return Ok(());
    }
    let mut after = None;
    loop {
        let rows: Vec<AuditRow> = sqlx::query_as(
            "SELECT id,epoch,media_file_id,task_id,expected_row_version,closed_row_version,review_hash,policy_hash,basis,disposition
             FROM library_intent_dispositions WHERE ($1::UUID IS NULL OR id>$1) ORDER BY id LIMIT 200")
            .bind(after).fetch_all(pool).await.map_err(storage)?;
        if rows.is_empty() {
            break;
        }
        let mut conn = pool.acquire().await.map_err(storage)?;
        for AuditRow {
            id,
            epoch,
            media_file_id: file,
            task_id: task,
            expected_row_version: expected,
            closed_row_version: closed,
            review_hash: hash,
            policy_hash: policy,
            basis,
            disposition: value,
        } in rows
        {
            if id.is_nil() {
                return Err(Error::Changed);
            }
            after = Some(id);
            let d = restored(&mut conn, value, basis, &policy).await?;
            let s = d.snapshot();
            if s.review.epoch != epoch
                || s.review.file_id != file
                || s.review.task_id != task
                || s.review.row_version != expected.to_string()
                || s.closed_version != closed.to_string()
                || s.review_hash != hash
            {
                return Err(Error::Changed);
            }
            let current: Option<(Uuid, i64)> =
                sqlx::query_as("SELECT task_id,row_version FROM media_files WHERE id=$1")
                    .bind(file)
                    .fetch_optional(&mut *conn)
                    .await
                    .map_err(storage)?;
            if current.is_some_and(|(owner, version)| owner != task || version < closed) {
                return Err(Error::Changed);
            }
            if current.is_some_and(|(_, version)| version == closed) {
                let mut actual: Value =
                    sqlx::query_scalar("SELECT to_jsonb(f) FROM media_files f WHERE id=$1")
                        .bind(file)
                        .fetch_one(&mut *conn)
                        .await
                        .map_err(storage)?;
                let mut original: Value = sqlx::query_scalar(
                    "SELECT basis->'file' FROM library_intent_dispositions WHERE id=$1",
                )
                .bind(id)
                .fetch_one(&mut *conn)
                .await
                .map_err(storage)?;
                original["status"] = json!(s.settlement.status.as_str());
                original["local_rel_path"] = json!(s.settlement.local_rel_path);
                original["pending_target_path"] = Value::Null;
                original["row_version"] = json!(closed);
                for value in [&mut original, &mut actual] {
                    value
                        .as_object_mut()
                        .ok_or(Error::Changed)?
                        .remove("updated_at");
                }
                if original != actual {
                    return Err(Error::Changed);
                }
            }
        }
    }
    Ok(())
}
