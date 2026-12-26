//! Pool construction and embedded migrations (docs/database.md).

use sqlx::{Connection, PgPool, postgres::PgPoolOptions};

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
    Ok(pool_options()
        .after_connect(session_bootstrap)
        .connect(database_url)
        .await?)
}

fn pool_options() -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(std::time::Duration::from_secs(10))
}

/// A database restart invalidates the original process lease. Fence every
/// replacement session before returning it to the application, including
/// health probes. Maintenance tools use the ordinary pool instead.
pub async fn connect_runtime(database_url: &str) -> Result<PgPool> {
    let pool = pool_options()
        .min_connections(1)
        .after_connect(|conn, meta| {
            Box::pin(async move {
                session_bootstrap(conn, meta).await?;
                if !crate::repos::recovery::try_runtime_lease(conn).await? {
                    return Err(sqlx::Error::Protocol(
                        "recovery maintenance is in progress".into(),
                    ));
                }
                Ok(())
            })
        })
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

const MIGRATE_LOCK_KEY: i64 = 0x5641_4e45_4d49_4752; // "VANEMIGR"

/// Apply all pending migrations. Each migration runs in its own transaction
/// (PostgreSQL supports transactional DDL), so a failed migration leaves no
/// partial schema behind. Minimum PostgreSQL version is asserted by
/// [`assert_server_capabilities`].
pub async fn migrate(pool: &PgPool) -> Result<()> {
    // A provisioned runtime role only needs SELECT on the migration history.
    // Only an exact current installation can bypass empty-target inspection.
    if migrations_current(pool).await? {
        return Ok(());
    }
    // Serialize target inspection with SQLx's `_sqlx_migrations` creation and
    // DDL on a single detached session so concurrent callers never observe
    // `_sqlx_migrations` before `recovery_admission` commits. Closing the
    // detached session releases all advisory locks on any error.
    let mut connection = pool.acquire().await?.detach();
    let result: Result<()> = async {
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(MIGRATE_LOCK_KEY)
            .execute(&mut connection)
            .await?;
        if migrations_current_conn(&mut connection).await? {
            return Ok(());
        }
        assert_dedicated_target_conn(&mut connection).await?;
        MIGRATOR.run_direct(&mut connection).await?;
        Ok(())
    }
    .await;
    let close_res = connection.close().await;
    result?;
    close_res?;
    Ok(())
}

async fn assert_dedicated_target(pool: &PgPool) -> Result<()> {
    let mut conn = pool.acquire().await?;
    if migrations_current_conn(&mut conn).await? {
        return Ok(());
    }
    assert_dedicated_target_conn(&mut conn).await
}

async fn assert_dedicated_target_conn(conn: &mut sqlx::PgConnection) -> Result<()> {
    // Require an intact supported prefix before applying pending migrations.
    // A missing final ledger row on an already upgraded DB must still fail closed.
    if migration_history_matches(conn, true).await? {
        return Ok(());
    }
    // Only empty databases may acquire a new migration history.
    let dedicated: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT FROM pg_class WHERE relnamespace = 'public'::regnamespace)
            AND NOT EXISTS (SELECT FROM pg_proc WHERE pronamespace = 'public'::regnamespace)
            AND NOT EXISTS (SELECT FROM pg_type WHERE typnamespace = 'public'::regnamespace)
            AND NOT EXISTS (SELECT FROM pg_namespace WHERE nspname NOT IN ('public','information_schema') AND nspname !~ '^pg_')",
    ).fetch_one(conn).await?;
    if !dedicated {
        return Err(DbError::NotDedicated);
    }
    Ok(())
}

async fn migrations_current(pool: &PgPool) -> Result<bool> {
    let mut conn = pool.acquire().await?;
    migrations_current_conn(&mut conn).await
}

async fn migrations_current_conn(conn: &mut sqlx::PgConnection) -> Result<bool> {
    migration_history_matches(conn, false).await
}

async fn migration_history_matches(conn: &mut sqlx::PgConnection, previous: bool) -> Result<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT to_regclass('public._sqlx_migrations') IS NOT NULL
            AND to_regclass('public.recovery_admission') IS NOT NULL
            AND to_regclass('public.account_115_identities_user_id_key') IS NOT NULL
            AND to_regclass('public.master_key_check') IS NOT NULL",
    )
    .fetch_one(&mut *conn)
    .await?;
    if !exists {
        return Ok(false);
    }
    let applied: Vec<(i64, bool, Vec<u8>)> =
        sqlx::query_as("SELECT version, success, checksum FROM public._sqlx_migrations")
            .fetch_all(&mut *conn)
            .await?;
    let expected: Vec<_> = MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
        .collect();
    let expected = if previous {
        if expected.iter().map(|m| m.version).ne([
            2026122302, 2026122303, 2026122304, 2026122401, 2026122402, 2026122501, 2026122502,
            2026122503, 2026122504, 2026122505, 2026122506, 2026122601,
        ]) {
            return Ok(false);
        }
        let marker = match applied.len() {
            1 => "SELECT count(*)=2 FROM pg_attribute WHERE attrelid=to_regclass('public.organizer_rules')
             AND attname IN ('source_dir_id','source_dir_path') AND attnotnull AND NOT attisdropped",
            2 => "SELECT EXISTS(SELECT FROM pg_constraint WHERE conrelid=to_regclass('public.organizer_rules')
             AND conname='organizer_manual_policy' AND convalidated)",
            3 => "SELECT EXISTS(SELECT FROM pg_constraint WHERE conrelid=to_regclass('public.organizer_rules')
             AND conname='organizer_manual_cleanup' AND convalidated)
             AND NOT EXISTS(SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.organizer_checks')
             AND attname IN ('event_due','checked_at') AND NOT attisdropped)",
            4 => "SELECT count(*)=2 AND to_regclass('public.library_requests_event_pending_idx') IS NOT NULL
                AND to_regclass('public.library_requests_event_active_idx') IS NULL
                FROM pg_attribute WHERE attrelid=to_regclass('public.organizer_checks')
                AND attname IN ('event_due','checked_at') AND NOT attisdropped",
            5 => "SELECT to_regclass('public.library_requests_event_active_idx') IS NOT NULL
                AND to_regclass('public.library_event_hints_idx') IS NULL
                AND NOT EXISTS(SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.sync_tasks')
                AND attname='catchup_dirs' AND NOT attisdropped)",
            11 => "SELECT to_regclass('public.push_receipts') IS NOT NULL AND NOT EXISTS(
                SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.organizer_runs')
                AND attname='scoped_authorization' AND NOT attisdropped)",
            10 => "SELECT to_regclass('public.push_receipts') IS NULL AND EXISTS(
                SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.prewarm_targets')
                AND attname='source_version' AND NOT attisdropped)",
            9 => "SELECT EXISTS(SELECT FROM pg_constraint WHERE conrelid=to_regclass('public.organizer_rules')
                AND conname='organizer_optional_archive' AND convalidated)
                AND NOT EXISTS(SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.prewarm_targets')
                AND attname='source_version' AND NOT attisdropped)",
            8 => "SELECT EXISTS(SELECT FROM pg_constraint WHERE conrelid=to_regclass('public.library_requests')
                AND conname='library_request_scope_policy' AND convalidated)
                AND EXISTS(SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.organizer_rules')
                AND attname='target_dir_id' AND attnotnull AND NOT attisdropped)",
            7 => "SELECT EXISTS(SELECT FROM pg_constraint WHERE conrelid=to_regclass('public.library_requests')
                AND conname='library_request_policy' AND convalidated)
                AND EXISTS(SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.organizer_rules')
                AND attname='policy_id' AND NOT attisdropped)",
            6 => "SELECT to_regclass('public.library_event_hints_idx') IS NOT NULL
                AND NOT EXISTS(SELECT FROM pg_attribute WHERE attrelid=to_regclass('public.organizer_rules')
                AND attname='policy_id' AND NOT attisdropped)",
            _ => return Ok(false),
        };
        if !sqlx::query_scalar::<_, bool>(marker)
            .fetch_one(&mut *conn)
            .await?
        {
            return Ok(false);
        }
        &expected[..applied.len()]
    } else {
        &expected[..]
    };
    Ok(applied.len() == expected.len()
        && expected.iter().all(|m| {
            applied.iter().any(|(v, success, checksum)| {
                *v == m.version && *success && checksum.as_slice() == m.checksum.as_ref()
            })
        }))
}

/// Provision the dedicated application identity after migrations, using a
/// transaction-local parameter so passwords never become SQL/log text.
/// Only this explicit maintenance operation needs the initializer identity.
pub async fn provision_runtime(
    pool: &PgPool,
    password: &vane_core::secret::SecretString,
) -> Result<()> {
    if password.is_empty() {
        return Err(DbError::invariant("runtime password must not be empty"));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('vane.runtime_password', $1, true)")
        .bind(password.expose())
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("runtime_role.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// An external cluster supplies both logins. Check the target before DDL,
/// then recheck the runtime identity in the grants transaction.
pub async fn migrate_external(pool: &PgPool, role: &str) -> Result<()> {
    if role.is_empty() || role.len() > 63 {
        return Err(DbError::InvalidRuntimeRole);
    }
    assert_dedicated_target(pool).await?;
    external_grants(pool, role, false).await?;
    migrate(pool).await?;
    external_grants(pool, role, true).await
}

async fn external_grants(pool: &PgPool, role: &str, apply: bool) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('vane.existing_role', $1, true), set_config('vane.apply_grants', $2, true)")
        .bind(role)
        .bind(if apply { "yes" } else { "no" })
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("runtime_role.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Verify the server is PostgreSQL 15 or newer — used by startup and the
/// integration test-suite as a precondition.
pub async fn assert_server_capabilities(pool: &PgPool) -> Result<(i32, i32)> {
    let row: (String,) = sqlx::query_as("SHOW server_version_num")
        .fetch_one(pool)
        .await?;
    server_version(&row.0)
}

fn server_version(value: &str) -> Result<(i32, i32)> {
    let num: i32 = value
        .trim()
        .parse()
        .map_err(|_| DbError::UnsupportedServer)?;
    if num < 150_000 {
        return Err(DbError::UnsupportedServer);
    }
    Ok((num / 10_000, num % 10_000))
}

/// Verify the exact embedded schema without applying any migrations.
pub async fn verify_schema(pool: &PgPool) -> Result<()> {
    if !migrations_current(pool).await? {
        return Err(crate::DbError::invariant(
            "unsupported database schema; initialize the current development baseline",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_hints_never_echo_connection_or_server_details() {
        assert_eq!(server_version("180004").unwrap(), (18, 4));
        assert_eq!(server_version("150000").unwrap(), (15, 0));
        for value in ["140012", "fixture-private"] {
            assert!(
                server_version(value)
                    .unwrap_err()
                    .startup_hint()
                    .starts_with("PG_VERSION:")
            );
        }
        let error = sqlx::Error::Io(std::io::Error::other("fixture-private"));
        let hint = DbError::from(error).startup_hint();
        assert!(hint.starts_with("PG_CONNECTION:"));
        assert!(!hint.contains("fixture-private"));
    }
}
