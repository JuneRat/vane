//! Session-level advisory lock guard (docs/database.md §5.2).
//!
//! PostgreSQL session-level advisory locks are bound to the *database session*.
//! A `sqlx::PoolConnection` that is merely dropped goes back to the pool with
//! the lock still held, so every lock in Vane is taken through this guard,
//! which owns one fixed connection and only returns it to the pool after a
//! confirmed `pg_advisory_unlock`. Anything else (cancellation, panic, failed
//! unlock) detaches the connection so the server tears the session — and the
//! lock — down.

use std::{fmt, ops::DerefMut};

use sqlx::{PgConnection, Postgres, pool::PoolConnection, postgres::PgPool};
use uuid::Uuid;

use crate::error::Result;

/// Top-level lock namespaces (high 8 bits of the 64-bit key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum LockDomain {
    /// `0x01` — one sync run (or delete approval / task PATCH) per task.
    SyncTask = 0x01,
    /// `0x02` — token refresh serialisation per account.
    AccountTokenRefresh = 0x02,
    /// `0x03` — one MediaInfo probe worker per task across processes.
    Prewarm = 0x03,
    /// Event collector and credential rotation per account.
    AccountEvents = 0x04,
}

impl LockDomain {
    /// Wire tag.
    #[must_use]
    pub const fn tag(self) -> u8 {
        self as u8
    }
}

impl fmt::Display for LockDomain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SyncTask => "sync_task",
            Self::AccountTokenRefresh => "account_token_refresh",
            Self::Prewarm => "prewarm",
            Self::AccountEvents => "account_events",
        })
    }
}

/// Deterministic 64-bit lock key: high 8 bits = domain tag, low 56 bits =
/// BLAKE3(entity UUID) truncated. Tags are `< 0x80`, so the key is a positive
/// `i64` (`bigint` on the server side).
#[must_use]
pub fn lock_key(domain: LockDomain, entity: Uuid) -> i64 {
    let digest = blake3::hash(entity.as_bytes());
    let mut head = [0u8; 8];
    head.copy_from_slice(&digest.as_bytes()[..8]);
    let low56 = u64::from_be_bytes(head) & ((1u64 << 56) - 1);
    ((domain.tag() as u64) << 56 | low56) as i64
}

/// RAII guard over one pooled connection holding a session advisory lock.
pub struct PgAdvisoryLockGuard {
    conn: Option<PoolConnection<Postgres>>,
    key: i64,
    /// `true` while the server may still hold the lock (unlock not confirmed).
    armed: bool,
}

impl fmt::Debug for PgAdvisoryLockGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgAdvisoryLockGuard")
            .field("key", &self.key)
            .field("armed", &self.armed)
            .finish()
    }
}

impl PgAdvisoryLockGuard {
    /// Non-blocking: `pg_try_advisory_lock`. `Ok(None)` means another holder
    /// exists; no connection is kept in that case.
    pub async fn try_acquire(
        pool: &PgPool,
        domain: LockDomain,
        entity: Uuid,
    ) -> Result<Option<Self>> {
        let mut conn = pool.acquire().await?;
        let key = lock_key(domain, entity);
        let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(key)
            .fetch_one(&mut *conn)
            .await?;
        if !locked {
            return Ok(None); // conn dropped here holds no lock → safe to recycle
        }
        Ok(Some(Self {
            conn: Some(conn),
            key,
            armed: true,
        }))
    }

    /// Blocking `pg_advisory_lock`; respects the pool's `acquire_timeout` for
    /// obtaining a connection, then waits on the server for the lock itself.
    pub async fn acquire(pool: &PgPool, domain: LockDomain, entity: Uuid) -> Result<Self> {
        let mut conn = pool.acquire().await?;
        let key = lock_key(domain, entity);
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&mut *conn)
            .await?;
        Ok(Self {
            conn: Some(conn),
            key,
            armed: true,
        })
    }

    /// The 64-bit key held (for diagnostics).
    #[must_use]
    pub fn key(&self) -> i64 {
        self.key
    }

    /// The locked session, for callers that want to run statements on the very
    /// connection that owns the lock.
    pub fn connection(&mut self) -> &mut PgConnection {
        self.conn.as_mut().map_or_else(
            || unreachable!("guard always owns its connection until consumed"),
            PoolConnection::deref_mut,
        )
    }

    /// Explicitly unlock on the same connection. The connection is returned to
    /// the pool **only** if the server confirmed `true`; otherwise it is
    /// detached and closed by [`Drop`].
    pub async fn unlock(mut self) -> Result<bool> {
        let conn = self.conn.as_mut();
        let Some(conn) = conn else { return Ok(false) };
        let released: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
            .bind(self.key)
            .fetch_one(&mut **conn)
            .await?;
        if released {
            // `false` means the session no longer owns the lock, which this
            // guard cannot have caused: treat the session as suspect and let
            // `Drop` close it instead of recycling it.
            self.armed = false;
        }
        Ok(released)
    }
}

impl Drop for PgAdvisoryLockGuard {
    fn drop(&mut self) {
        if self.armed
            && let Some(conn) = self.conn.take()
        {
            // Never hand a still-locked session back to the pool: dropping
            // the detached connection closes the socket and the server
            // releases the lock when it tears the session down.
            drop(conn.detach());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_key_layout_matches_database_doc() {
        let id = Uuid::parse_str("0192a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b").unwrap();
        let k = lock_key(LockDomain::SyncTask, id);
        let r = lock_key(LockDomain::AccountTokenRefresh, id);
        assert_eq!((k >> 56) as u8, 0x01);
        assert_eq!((r >> 56) as u8, 0x02);
        assert!(k > 0 && r > 0, "keys are positive bigints");
        assert_eq!(
            k & ((1i64 << 56) - 1),
            r & ((1i64 << 56) - 1),
            "same entity, same low bits"
        );
        assert_eq!(lock_key(LockDomain::SyncTask, id), k, "deterministic");
        assert_ne!(lock_key(LockDomain::SyncTask, Uuid::now_v7()), k);
    }
}
