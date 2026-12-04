//! Pool construction and embedded migrations (docs/database.md §1, §6).

use sqlx::{PgPool, postgres::PgPoolOptions};

use crate::error::{DbError, Result};

/// Embedded migrations (`crates/vane-db/migrations`).
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

/// Every pooled connection runs with an explicit UTC session so `NOW()` and
/// `TIMESTAMPTZ` literals are unambiguous on any host time zone.
fn session_bootstrap(
    conn: &mut sqlx::PgConnection,
    _: sqlx::pool::PoolConnectionMetadata,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = std::result::Result<(), sqlx::Error>> + Send + '_>,
> {
    Box::pin(async move {
        sqlx::query("SET TIME ZONE 'UTC'").execute(conn).await?;
        Ok(())
    })
}

/// Open a pool with conservative NAS-friendly limits. Call [`migrate`] before use.
pub async fn connect(database_url: &str) -> Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .after_connect(session_bootstrap)
        .connect(database_url)
        .await?;
    Ok(pool)
}

/// Dedicated session-lock pool with the same credentials and UTC bootstrap.
/// Lazy connections avoid extra startup traffic when workers are disabled.
pub(crate) fn lock_pool(query_pool: &PgPool, max_connections: u32) -> PgPool {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(std::time::Duration::from_secs(10))
        .after_connect(session_bootstrap)
        .connect_lazy_with(query_pool.connect_options().as_ref().clone())
}

/// Apply all pending migrations. Each migration runs in its own transaction
/// (PostgreSQL supports transactional DDL), so a failed migration leaves no
/// partial schema behind. `uuidv7()` availability is asserted by
/// [`assert_server_capabilities`].
pub async fn migrate(pool: &PgPool) -> Result<()> {
    MIGRATOR.run(pool).await?;
    Ok(())
}

/// Verify the server is PostgreSQL 18 and supports `uuidv7()` — used by the
/// integration test-suite as a precondition.
pub async fn assert_server_capabilities(pool: &PgPool) -> Result<(i32, i32)> {
    let row: (String,) = sqlx::query_as("SHOW server_version_num")
        .fetch_one(pool)
        .await?;
    let num: i32 = row.0.trim().parse().map_err(|_| {
        DbError::Sqlx(sqlx::Error::Protocol(format!(
            "unexpected server_version_num {row:?}"
        )))
    })?;
    let (major, minor) = (num / 10_000, (num / 100) % 100);
    if major < 18 {
        return Err(DbError::Sqlx(sqlx::Error::Protocol(format!(
            "PostgreSQL 18 required, server reports {major}.{minor}"
        ))));
    }
    sqlx::query_scalar::<_, uuid::Uuid>("SELECT uuidv7()")
        .fetch_one(pool)
        .await?;
    Ok((major, minor))
}
