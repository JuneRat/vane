//! Durable proxy identity and scope. Credentials are represented only by digests.
use crate::{DbError, LockDomain, error::Result, lock::lock_key};
use sqlx::PgPool;
use uuid::Uuid;
use vane_core::node::NodeId;

pub use vane_core::node::ProxyGrant as Grant;
#[derive(sqlx::FromRow)]
struct Row {
    node_id: String,
    enabled: bool,
    generation: i64,
    server_ids: Vec<Uuid>,
}
impl Row {
    fn checked(self) -> Result<Grant> {
        Grant::new(
            NodeId::new(&self.node_id).map_err(|_| DbError::invariant("invalid proxy identity"))?,
            self.enabled,
            self.generation,
            self.server_ids,
        )
        .map_err(|_| DbError::invariant("invalid proxy grant"))
    }
}
const SELECT: &str = "SELECT g.node_id,g.enabled,g.generation,ARRAY(SELECT server_id FROM proxy_grant_servers s WHERE s.node_id=g.node_id ORDER BY server_id) AS server_ids FROM proxy_grants g";
fn validate_servers(ids: &[Uuid]) -> Result<()> {
    Grant::new(
        NodeId::for_role(vane_core::node::NodeRole::Proxy),
        true,
        1,
        ids.to_vec(),
    )
    .map_err(|_| DbError::invariant("invalid proxy instance scope"))?;
    Ok(())
}
fn validate_hash(hash: &str) -> Result<()> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DbError::invariant("invalid proxy credential digest"));
    }
    Ok(())
}
pub async fn list(pool: &PgPool) -> Result<Vec<Grant>> {
    let rows = sqlx::query_as::<_, Row>(&format!("{SELECT} ORDER BY node_id LIMIT 1025"))
        .fetch_all(pool)
        .await?;
    if rows.len() > 1024 {
        return Err(DbError::invariant("proxy registry exceeds bound"));
    }
    rows.into_iter().map(Row::checked).collect()
}
pub async fn authenticate(pool: &PgPool, node: &NodeId, hash: &str) -> Result<Option<Grant>> {
    sqlx::query_as::<_, Row>(&format!(
        "{SELECT} WHERE g.node_id=$1 AND g.token_hash=$2 AND g.enabled"
    ))
    .bind(node.as_str())
    .bind(hash)
    .fetch_optional(pool)
    .await?
    .map(Row::checked)
    .transpose()
}
pub async fn current(
    pool: &PgPool,
    grant: &Grant,
    hash: &str,
    server: Option<Uuid>,
) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM proxy_grants g WHERE g.node_id=$1 AND g.token_hash=$2 AND g.enabled AND g.generation=$3 AND ($4::uuid IS NULL OR EXISTS(SELECT 1 FROM proxy_grant_servers s JOIN media_servers m ON m.id=s.server_id WHERE s.node_id=g.node_id AND s.server_id=$4 AND m.enabled)))")
        .bind(grant.node_id().as_str()).bind(hash).bind(grant.generation()).bind(server).fetch_one(pool).await?)
}
pub async fn create(pool: &PgPool, node: &NodeId, hash: &str, servers: &[Uuid]) -> Result<()> {
    validate_servers(servers)?;
    validate_hash(hash)?;
    let mut tx = pool.begin().await?;
    // Serialize admission to keep the registry bound under concurrent creation.
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(lock_key(LockDomain::ProxyAdmission, Uuid::nil()))
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM proxy_grants")
        .fetch_one(&mut *tx)
        .await?;
    if count >= 1024 {
        return Err(DbError::invariant("proxy registry exceeds bound"));
    }
    sqlx::query("INSERT INTO proxy_grants(node_id,token_hash) VALUES($1,$2)")
        .bind(node.as_str())
        .bind(hash)
        .execute(&mut *tx)
        .await?;
    for server in servers {
        sqlx::query("INSERT INTO proxy_grant_servers(node_id,server_id) VALUES($1,$2)")
            .bind(node.as_str())
            .bind(server)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}
pub async fn replace(
    pool: &PgPool,
    node: &NodeId,
    generation: i64,
    enabled: bool,
    servers: &[Uuid],
) -> Result<bool> {
    validate_servers(servers)?;
    let mut tx = pool.begin().await?;
    let n = sqlx::query("UPDATE proxy_grants SET generation=generation+1,enabled=$3 WHERE node_id=$1 AND generation=$2")
        .bind(node.as_str()).bind(generation).bind(enabled).execute(&mut *tx).await?.rows_affected();
    if n != 1 {
        return Ok(false);
    }
    sqlx::query("DELETE FROM proxy_grant_servers WHERE node_id=$1")
        .bind(node.as_str())
        .execute(&mut *tx)
        .await?;
    for server in servers {
        sqlx::query("INSERT INTO proxy_grant_servers(node_id,server_id) VALUES($1,$2)")
            .bind(node.as_str())
            .bind(server)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}
pub async fn rotate(pool: &PgPool, node: &NodeId, generation: i64, hash: &str) -> Result<bool> {
    validate_hash(hash)?;
    Ok(sqlx::query("UPDATE proxy_grants SET generation=generation+1,token_hash=$3 WHERE node_id=$1 AND generation=$2")
        .bind(node.as_str()).bind(generation).bind(hash).execute(pool).await?.rows_affected() == 1)
}
