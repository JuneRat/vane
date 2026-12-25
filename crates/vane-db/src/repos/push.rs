//! Restricted download targets and durable single-owner submissions.
use crate::error::Result;
use sqlx::PgPool;
use uuid::Uuid;

pub async fn directory(
    pool: &PgPool,
    account: Uuid,
    kind: &str,
    id: Uuid,
) -> Result<Option<String>> {
    let query = match kind {
        "sync" => {
            "SELECT remote_root_id FROM sync_tasks WHERE id=$1 AND account_id=$2 AND enabled AND source_task_id IS NULL"
        }
        "inbox" => {
            "SELECT source_dir_id FROM organizer_rules WHERE id=$1 AND account_id=$2 AND source_dir_id IS NOT NULL AND enabled AND retired_at IS NULL"
        }
        _ => return Ok(None),
    };
    Ok(sqlx::query_scalar(query)
        .bind(id)
        .bind(account)
        .fetch_optional(pool)
        .await?)
}
pub enum Claim {
    Owner,
    Conflict,
    Previous(Option<serde_json::Value>),
}
pub async fn claim(pool: &PgPool, key: Uuid, request: &[u8], content: &[u8]) -> Result<Claim> {
    if sqlx::query("INSERT INTO push_receipts(key_id,request_hash,content_hash) VALUES($1,$2,$3) ON CONFLICT DO NOTHING")
 .bind(key).bind(request).bind(content).execute(pool).await?.rows_affected()==1{return Ok(Claim::Owner)}
    let (same, result): (bool, Option<serde_json::Value>) = sqlx::query_as(
        "SELECT content_hash=$3,result FROM push_receipts WHERE key_id=$1 AND request_hash=$2",
    )
    .bind(key)
    .bind(request)
    .bind(content)
    .fetch_one(pool)
    .await?;
    Ok(if same {
        Claim::Previous(result)
    } else {
        Claim::Conflict
    })
}
pub async fn finish(
    pool: &PgPool,
    key: Uuid,
    request: &[u8],
    result: &serde_json::Value,
) -> Result<()> {
    sqlx::query(
        "UPDATE push_receipts SET result=$3 WHERE key_id=$1 AND request_hash=$2 AND result IS NULL",
    )
    .bind(key)
    .bind(request)
    .bind(result)
    .execute(pool)
    .await?;
    Ok(())
}
