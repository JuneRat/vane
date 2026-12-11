//! `media_servers` + `task_media_servers` repository.

use sqlx::{Executor, PgConnection, PgPool, Postgres};
use uuid::Uuid;
use vane_core::{
    crypto::MasterKey,
    ids::{MediaServerId, TaskId},
};
use vane_media::MediaServer;

use crate::{
    error::{DbError, Result},
    json::path_prefix_map_to_value,
    rows::{MediaServerRow, TaskMediaServerRow},
};

/// Insert a media server; `api_key` is sealed with AAD = `media_servers.id`.
pub async fn insert(
    pool: &PgPool,
    server: &MediaServer,
    key: &MasterKey,
) -> Result<MediaServerRow> {
    let enc = MediaServerRow::seal_api_key(key, server.id(), server.api_key())?;
    sqlx::query_as::<_, MediaServerRow>(
        "INSERT INTO media_servers (id, name, server_kind, upstream_url, api_key_enc, route_host,
                                    listen_port, path_prefix_map, enabled, resolver_host, resolver_allow_cidrs)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
         RETURNING id, name, server_kind, upstream_url, api_key_enc, route_host, listen_port,
                   path_prefix_map, enabled, resolver_host, resolver_allow_cidrs",
    )
    .bind(server.id().as_uuid())
    .bind(server.name())
    .bind(server.server_kind().as_str())
    .bind(server.upstream_url().as_str())
    .bind(&enc)
    .bind(server.route_host())
    .bind(server.listen_port().map(i32::from))
    .bind(path_prefix_map_to_value(server.path_prefix_map()))
    .bind(server.enabled())
    .bind(server.resolver_host())
    .bind(serde_json::to_value(server.resolver_allow_cidrs())
        .map_err(|_| DbError::invariant("invalid resolver CIDRs"))?)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

/// Persist every mutable column of an existing server (full overwrite).
pub async fn update<'e>(
    executor: impl Executor<'e, Database = Postgres>,
    server: &MediaServer,
    key: &MasterKey,
) -> Result<bool> {
    let enc = MediaServerRow::seal_api_key(key, server.id(), server.api_key())?;
    let n = sqlx::query(
        "UPDATE media_servers SET name = $2, server_kind = $3, upstream_url = $4, api_key_enc = $5,
                                 route_host = $6, listen_port = $7, path_prefix_map = $8, enabled = $9,
                                 resolver_host = $10, resolver_allow_cidrs = $11,
                                 updated_at = NOW()
         WHERE id = $1",
    )
    .bind(server.id().as_uuid())
    .bind(server.name())
    .bind(server.server_kind().as_str())
    .bind(server.upstream_url().as_str())
    .bind(&enc)
    .bind(server.route_host())
    .bind(server.listen_port().map(i32::from))
    .bind(path_prefix_map_to_value(server.path_prefix_map()))
    .bind(server.enabled())
    .bind(server.resolver_host())
    .bind(serde_json::to_value(server.resolver_allow_cidrs())
        .map_err(|_| DbError::invariant("invalid resolver CIDRs"))?)
    .execute(executor)
    .await?
    .rows_affected();
    Ok(n > 0)
}

/// Read the latest committed row while serializing PATCH merge and deletion.
/// The caller must retain this transaction through the corresponding update.
pub async fn get_for_update(
    conn: &mut PgConnection,
    id: MediaServerId,
) -> Result<Option<MediaServerRow>> {
    sqlx::query_as::<_, MediaServerRow>(
        "SELECT id, name, server_kind, upstream_url, api_key_enc, route_host, listen_port, path_prefix_map, enabled, resolver_host, resolver_allow_cidrs FROM media_servers WHERE id = $1 FOR UPDATE",
    )
    .bind(id.as_uuid())
    .fetch_optional(conn)
    .await
    .map_err(Into::into)
}

/// Fetch one row.
pub async fn get(pool: &PgPool, id: MediaServerId) -> Result<Option<MediaServerRow>> {
    sqlx::query_as::<_, MediaServerRow>(
        "SELECT id, name, server_kind, upstream_url, api_key_enc, route_host, listen_port, path_prefix_map, enabled, resolver_host, resolver_allow_cidrs FROM media_servers WHERE id = $1",
    )
    .bind(id.as_uuid())
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

/// All rows, ordered by name.
pub async fn list(pool: &PgPool) -> Result<Vec<MediaServerRow>> {
    sqlx::query_as::<_, MediaServerRow>(
        "SELECT id, name, server_kind, upstream_url, api_key_enc, route_host, listen_port, path_prefix_map, enabled, resolver_host, resolver_allow_cidrs FROM media_servers ORDER BY name",
    )
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Read all server rows from the caller's repeatable-read routing snapshot.
pub async fn list_in_tx(conn: &mut PgConnection) -> Result<Vec<MediaServerRow>> {
    sqlx::query_as::<_, MediaServerRow>(
        "SELECT id, name, server_kind, upstream_url, api_key_enc, route_host, listen_port, path_prefix_map, enabled, resolver_host, resolver_allow_cidrs FROM media_servers ORDER BY name",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(Into::into)
}

/// Delete a server; its task bindings cascade. Returns whether a row matched.
pub async fn delete(pool: &PgPool, id: MediaServerId) -> Result<bool> {
    let n = sqlx::query("DELETE FROM media_servers WHERE id = $1")
        .bind(id.as_uuid())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(n > 0)
}

/// Replace the binding set of a task atomically with `(media_server_id, library_id)` pairs.
pub async fn set_task_bindings(
    pool: &PgPool,
    task_id: TaskId,
    bindings: &[(MediaServerId, Option<&str>)],
) -> Result<()> {
    let selected: Vec<_> = bindings.iter().map(|(id, _)| id.as_uuid()).collect();
    if selected
        .iter()
        .collect::<std::collections::HashSet<_>>()
        .len()
        != selected.len()
    {
        return Err(DbError::invariant("duplicate media server binding"));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM task_media_servers WHERE task_id = $1 AND NOT(media_server_id=ANY($2::uuid[]))")
        .bind(task_id.as_uuid())
        .bind(selected)
        .execute(&mut *tx)
        .await?;
    for (server_id, library_id) in bindings {
        sqlx::query("INSERT INTO task_media_servers (task_id, media_server_id, library_id) VALUES ($1, $2, $3)
            ON CONFLICT (task_id,media_server_id) DO UPDATE SET library_id=EXCLUDED.library_id")
            .bind(task_id.as_uuid())
            .bind(server_id.as_uuid())
            .bind(*library_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Bindings of one task.
pub async fn bindings_for_task(pool: &PgPool, task_id: TaskId) -> Result<Vec<TaskMediaServerRow>> {
    sqlx::query_as::<_, TaskMediaServerRow>("SELECT task_id, media_server_id, library_id FROM task_media_servers WHERE task_id = $1 ORDER BY media_server_id")
        .bind(task_id.as_uuid())
        .fetch_all(pool)
        .await
        .map_err(Into::into)
}

/// The task ids a media server is authorised to serve — the `ArcSwap`
/// `media_server_id -> HashSet<TaskId>` scope set (architecture.md §3.2).
pub async fn task_ids_for_server(pool: &PgPool, server_id: MediaServerId) -> Result<Vec<Uuid>> {
    sqlx::query_scalar(
        "SELECT task_id FROM task_media_servers WHERE media_server_id = $1 ORDER BY task_id",
    )
    .bind(server_id.as_uuid())
    .fetch_all(pool)
    .await
    .map_err(DbError::from)
}

/// Read all bindings from the caller's repeatable-read routing snapshot.
pub async fn bindings_all_in_tx(conn: &mut PgConnection) -> Result<Vec<TaskMediaServerRow>> {
    sqlx::query_as::<_, TaskMediaServerRow>(
        "SELECT task_id, media_server_id, library_id FROM task_media_servers ORDER BY media_server_id, task_id",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(Into::into)
}
