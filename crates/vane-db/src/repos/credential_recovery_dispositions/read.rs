use super::*;
use std::collections::BTreeSet;
use vane_cloud::recovery_journal::disposition::{
    AttemptSnapshot, CompletionSnapshot, PreparationSnapshot, ProtocolSnapshot,
};

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    format_version: i16,
    epoch: Uuid,
    account_id: Uuid,
    auth_session_id: Uuid,
    review_hash: String,
    snapshot_hash: String,
    snapshot: Value,
}
const COLUMNS: &str =
    "id,format_version,epoch,account_id,auth_session_id,review_hash,snapshot_hash,snapshot";
impl Row {
    fn matches(
        &self,
        id: Uuid,
        proof: &vane_cloud::recovery_authorization::AuthorizationSnapshot,
        review: &str,
        hash: &str,
    ) -> Result<()> {
        if self.format_version != 1
            || self.id != id
            || self.epoch != proof.epoch
            || self.account_id != proof.account_id
            || self.auth_session_id != proof.auth_session_id
            || self.review_hash != review
            || self.snapshot_hash != hash
        {
            return Err(Error::Invalid.into());
        }
        Ok(())
    }
}
#[derive(sqlx::FromRow)]
struct AttemptRow {
    #[sqlx(flatten)]
    row: Row,
    preparation_id: Uuid,
    ordinal: i16,
}
#[derive(sqlx::FromRow)]
struct CompletionRow {
    #[sqlx(flatten)]
    row: Row,
    preparation_id: Uuid,
    final_attempt_id: Uuid,
}

/// Absence is accepted only for a genuinely earlier schema, never a partial or
/// failed modern migration. A table with no migration record is also suspect.
async fn schema_on(conn: &mut PgConnection) -> Result<bool> {
    let migration: Option<bool> =
        sqlx::query_scalar("SELECT success FROM _sqlx_migrations WHERE version=37")
            .fetch_optional(&mut *conn)
            .await?;
    let latest: Option<i64> = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&mut *conn)
        .await?;
    let (p, a, c): (bool, bool, bool) = sqlx::query_as("SELECT to_regclass('public.credential_recovery_preparations') IS NOT NULL,to_regclass('public.credential_recovery_archive_attempts') IS NOT NULL,to_regclass('public.credential_recovery_completions') IS NOT NULL")
        .fetch_one(&mut *conn).await?;
    if migration == Some(false)
        || (migration.is_none() && (p || a || c || latest.is_some_and(|v| v >= 37)))
        || (migration == Some(true) && !(p && a && c))
    {
        return Err(DbError::invariant(
            "credential recovery disposition schema is incomplete",
        ));
    }
    if !p {
        return Ok(false);
    }
    let proof_schema: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version=36 AND success) AND to_regclass('public.credential_recovery_authorizations') IS NOT NULL")
        .fetch_one(&mut *conn).await?;
    if !proof_schema {
        return Err(Error::Invalid.into());
    }
    let (count, bytes): (i64, i64) = sqlx::query_as("SELECT (SELECT count(*) FROM credential_recovery_preparations),COALESCE((SELECT sum(octet_length(snapshot::text)) FROM credential_recovery_preparations),0)::BIGINT+COALESCE((SELECT sum(octet_length(snapshot::text)) FROM credential_recovery_archive_attempts),0)::BIGINT+COALESCE((SELECT sum(octet_length(snapshot::text)) FROM credential_recovery_completions),0)::BIGINT")
        .fetch_one(&mut *conn).await?;
    let oversized: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM credential_recovery_preparations WHERE octet_length(snapshot::text)>2097152) OR EXISTS(SELECT 1 FROM credential_recovery_archive_attempts WHERE octet_length(snapshot::text)>2097152) OR EXISTS(SELECT 1 FROM credential_recovery_completions WHERE octet_length(snapshot::text)>2097152)")
        .fetch_one(&mut *conn).await?;
    if count > MAX_PREPARATIONS || bytes > 64 * 1024 * 1024 || oversized {
        return Err(Error::Invalid.into());
    }
    // Check even rows made unreachable by corrupt or disabled FK constraints.
    let orphan: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM credential_recovery_archive_attempts a LEFT JOIN credential_recovery_preparations p ON p.id=a.preparation_id AND p.account_id=a.account_id WHERE p.id IS NULL) OR EXISTS(SELECT 1 FROM credential_recovery_completions c LEFT JOIN credential_recovery_preparations p ON p.id=c.preparation_id AND p.account_id=c.account_id LEFT JOIN credential_recovery_archive_attempts a ON a.id=c.final_attempt_id AND a.preparation_id=c.preparation_id WHERE p.id IS NULL OR a.id IS NULL) OR EXISTS(SELECT 1 FROM credential_recovery_completions GROUP BY preparation_id HAVING count(*)>1)")
        .fetch_one(&mut *conn).await?;
    if orphan {
        return Err(Error::Invalid.into());
    }
    Ok(true)
}

pub(super) async fn load_account_on(
    conn: &mut PgConnection,
    account: Uuid,
) -> Result<Vec<Protocol>> {
    load_on(conn, Some(account)).await
}

async fn load_on(conn: &mut PgConnection, account: Option<Uuid>) -> Result<Vec<Protocol>> {
    if !schema_on(conn).await? {
        return Ok(vec![]);
    }
    let rows: Vec<Row> = sqlx::query_as(&format!("SELECT {COLUMNS} FROM credential_recovery_preparations WHERE ($1::UUID IS NULL OR account_id=$1) ORDER BY id"))
        .bind(account).fetch_all(&mut *conn).await?;
    let mut result = Vec::new();
    let mut sources = BTreeSet::new();
    let mut open_accounts = BTreeSet::new();
    for row in rows {
        let s: PreparationSnapshot = decode(row.snapshot.clone())?;
        let prep = Preparation::restore(s)?;
        let s = prep.snapshot();
        row.matches(s.id, &s.review.authorization, &s.review_hash, &prep.hash()?)?;
        super::super::credential_recovery_authorizations::checked_reference_on(
            conn,
            &s.review.authorization,
        )
        .await?;
        for source in &s.review.observation.sources {
            if !sources.insert(source.name.clone()) {
                return Err(Error::Invalid.into());
            }
        }
        let raw: Vec<AttemptRow> = sqlx::query_as(&format!("SELECT {COLUMNS},preparation_id,ordinal FROM credential_recovery_archive_attempts WHERE preparation_id=$1 ORDER BY ordinal LIMIT 33"))
            .bind(s.id).fetch_all(&mut *conn).await?;
        let mut attempts = Vec::new();
        for row in raw {
            let a: AttemptSnapshot = decode(row.row.snapshot.clone())?;
            let attempt = Attempt::restore(a, &prep, &attempts)?;
            let a = attempt.snapshot();
            row.row.matches(
                a.id,
                &a.review.authorization,
                &a.review_hash,
                &attempt.hash()?,
            )?;
            if row.preparation_id != a.preparation_id || i32::from(row.ordinal) != a.ordinal as i32
            {
                return Err(Error::Invalid.into());
            }
            super::super::credential_recovery_authorizations::checked_reference_on(
                conn,
                &a.review.authorization,
            )
            .await?;
            attempts.push(attempt);
        }
        let raw: Option<CompletionRow> = sqlx::query_as(&format!("SELECT {COLUMNS},preparation_id,final_attempt_id FROM credential_recovery_completions WHERE preparation_id=$1"))
            .bind(s.id).fetch_optional(&mut *conn).await?;
        let completion = if let Some(row) = raw {
            let c: CompletionSnapshot = decode(row.row.snapshot.clone())?;
            let completed = Completion::restore(c, &prep, &attempts)?;
            let c = completed.snapshot();
            row.row.matches(
                c.id,
                &c.review.authorization,
                &c.review_hash,
                &completed.hash()?,
            )?;
            if row.preparation_id != c.preparation_id || row.final_attempt_id != c.final_attempt_id
            {
                return Err(Error::Invalid.into());
            }
            super::super::credential_recovery_authorizations::checked_reference_on(
                conn,
                &c.review.authorization,
            )
            .await?;
            Some(completed.snapshot().clone())
        } else {
            if !open_accounts.insert(s.review.account_id) {
                return Err(Error::Invalid.into());
            }
            None
        };
        result.push(Protocol::restore(ProtocolSnapshot {
            preparation: prep.snapshot().clone(),
            attempts: attempts.iter().map(|a| a.snapshot().clone()).collect(),
            completion,
        })?);
    }
    if !open_accounts.is_empty() {
        let held: Option<bool> =
            sqlx::query_scalar("SELECT held FROM recovery_admission WHERE singleton")
                .fetch_optional(&mut *conn)
                .await?;
        if held != Some(true) {
            return Err(Error::NotHeld.into());
        }
    }
    Ok(result)
}

pub async fn catalogue(pool: &PgPool) -> Result<Vec<Protocol>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let result = load_on(&mut tx, None).await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn verify_restore(pool: &PgPool) -> Result<()> {
    catalogue(pool).await?;
    Ok(())
}
pub(in crate::repos) async fn verify_on(conn: &mut PgConnection) -> Result<()> {
    load_on(conn, None).await?;
    Ok(())
}

/// Temporary composition fence until the actual catalogue/file adapter lands.
/// Database-only validation must never pass for unpaired persistent file refs.
pub async fn require_no_file_references(pool: &PgPool) -> Result<()> {
    if !catalogue(pool).await?.is_empty() {
        return Err(DbError::invariant(
            "credential recovery references require paired file verification",
        ));
    }
    Ok(())
}
