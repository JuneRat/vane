//! Session-level advisory lock guard (docs/database.md §5.2).
//!
//! PostgreSQL session-level advisory locks are bound to the *database session*.
//! A `sqlx::PoolConnection` that is merely dropped goes back to the pool with
//! the lock still held, so every lock in Vane is taken through this guard,
//! which owns one fixed connection and only returns it to the pool after a
//! confirmed `pg_advisory_unlock`. Anything else (cancellation, panic, failed
//! unlock) detaches the connection so the server tears the session — and the
//! lock — down.

use std::{
    fmt,
    ops::DerefMut,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Instant,
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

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
    /// Global task-root registry; acquired transactionally while roots are checked and written.
    SyncRoots = 0x05,
    /// One preview or configuration mutation per inbox organizer rule.
    Organizer = 0x06,
    /// One durable organizer-to-sync delivery request at a time.
    OrganizerSync = 0x07,
    /// Durable library request dispatch.
    LibraryRequest = 0x08,
    /// Short transaction for bounded library admission.
    LibraryAdmission = 0x09,
    /// Short bounded admission of durable proxy identities.
    ProxyAdmission = 0x0a,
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
            Self::SyncRoots => "sync_roots",
            Self::Organizer => "organizer",
            Self::OrganizerSync => "organizer_sync",
            Self::LibraryRequest => "library_request",
            Self::LibraryAdmission => "library_admission",
            Self::ProxyAdmission => "proxy_admission",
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

/// Process-wide bounded lock sessions, independent of the ordinary query pool.
/// Clone this manager when wiring workers; constructing another manager creates
/// another budget. Refresh has its own lane because background work can refresh
/// credentials while holding a task/event/prewarm lock.
#[derive(Clone)]
pub struct PgLockManager {
    background: Arc<LockLane>,
    refresh: Arc<LockLane>,
}

struct LockLane {
    pool: PgPool,
    permits: Arc<Semaphore>,
    limit: usize,
    waiting: AtomicUsize,
    wait_count: AtomicU64,
    wait_nanos: AtomicU64,
    busy: AtomicU64,
}

/// Non-sensitive admission and pool diagnostics for a fixed lock lane.
#[derive(Debug, Clone, Copy)]
pub struct LockSnapshot {
    /// Fixed lane name (`background` or `refresh`).
    pub lane: &'static str,
    /// Maximum admitted lock holders/acquirers.
    pub limit: usize,
    /// Admitted holders, including SQL acquisition in progress.
    pub admitted: usize,
    /// Requests waiting for admission (without a database connection).
    pub waiting: usize,
    /// Completed or cancelled blocking admission attempts.
    pub wait_count: u64,
    /// Cumulative blocking admission time, including cancelled attempts.
    pub wait_seconds: f64,
    /// Try-lock requests rejected before opening a database connection.
    pub busy: u64,
    /// Current lock pool connections.
    pub connections: u32,
    /// Idle lock pool connections.
    pub idle: usize,
}

struct AdmissionWait<'a> {
    lane: &'a LockLane,
    started: Instant,
}

impl Drop for AdmissionWait<'_> {
    fn drop(&mut self) {
        self.lane.waiting.fetch_sub(1, Ordering::Relaxed);
        self.lane.wait_count.fetch_add(1, Ordering::Relaxed);
        self.lane.wait_nanos.fetch_add(
            self.started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    }
}

impl PgLockManager {
    /// Create lazily connected pools: four background sessions and two refresh
    /// sessions. The query pool is used only as a source of connection options.
    #[must_use]
    pub fn new(query_pool: &PgPool) -> Self {
        let lane = |limit: u32| {
            Arc::new(LockLane {
                pool: crate::pool::lock_pool(query_pool, limit),
                permits: Arc::new(Semaphore::new(limit as usize)),
                limit: limit as usize,
                waiting: AtomicUsize::new(0),
                wait_count: AtomicU64::new(0),
                wait_nanos: AtomicU64::new(0),
                busy: AtomicU64::new(0),
            })
        };
        Self {
            background: lane(4),
            refresh: lane(2),
        }
    }

    fn lane(&self, domain: LockDomain) -> &LockLane {
        match domain {
            LockDomain::AccountTokenRefresh => &self.refresh,
            _ => &self.background,
        }
    }

    /// Reject immediately if the process budget is full or PostgreSQL reports
    /// the entity busy. Establishing a connection still uses the pool timeout.
    pub async fn try_acquire(
        &self,
        domain: LockDomain,
        entity: Uuid,
    ) -> Result<Option<PgAdvisoryLockGuard>> {
        let lane = self.lane(domain);
        let permit = match Arc::clone(&lane.permits).try_acquire_owned() {
            Ok(permit) => permit,
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                lane.busy.fetch_add(1, Ordering::Relaxed);
                return Ok(None);
            }
            Err(tokio::sync::TryAcquireError::Closed) => return Err(sqlx::Error::PoolClosed.into()),
        };
        let Some(mut guard) = PgAdvisoryLockGuard::try_acquire(&lane.pool, domain, entity).await?
        else {
            return Ok(None);
        };
        guard.admission = Some(permit);
        Ok(Some(guard))
    }

    /// Wait for admission without occupying a database session, then acquire
    /// the entity lock. Cancellation releases both admission and the session.
    pub async fn acquire(&self, domain: LockDomain, entity: Uuid) -> Result<PgAdvisoryLockGuard> {
        let lane = self.lane(domain);
        lane.waiting.fetch_add(1, Ordering::Relaxed);
        let wait = AdmissionWait {
            lane,
            started: Instant::now(),
        };
        let permit = Arc::clone(&lane.permits)
            .acquire_owned()
            .await
            .map_err(|_| sqlx::Error::PoolClosed)?;
        drop(wait);
        let mut guard = PgAdvisoryLockGuard::acquire(&lane.pool, domain, entity).await?;
        guard.admission = Some(permit);
        Ok(guard)
    }

    /// Snapshot for the authenticated metrics endpoint; no entity IDs or URLs.
    #[must_use]
    pub fn snapshots(&self) -> [LockSnapshot; 2] {
        [("background", &self.background), ("refresh", &self.refresh)].map(|(name, lane)| {
            LockSnapshot {
                lane: name,
                limit: lane.limit,
                admitted: lane.limit.saturating_sub(lane.permits.available_permits()),
                waiting: lane.waiting.load(Ordering::Relaxed),
                wait_count: lane.wait_count.load(Ordering::Relaxed),
                wait_seconds: lane.wait_nanos.load(Ordering::Relaxed) as f64 / 1_000_000_000.0,
                busy: lane.busy.load(Ordering::Relaxed),
                connections: lane.pool.size(),
                idle: lane.pool.num_idle(),
            }
        })
    }

    /// Stop admission and close lock pools after workers have been drained.
    pub async fn close(&self) {
        self.background.permits.close();
        self.refresh.permits.close();
        tokio::join!(self.background.pool.close(), self.refresh.pool.close());
    }
}

/// RAII guard over one pooled connection holding a session advisory lock.
pub struct PgAdvisoryLockGuard {
    conn: Option<PoolConnection<Postgres>>,
    key: i64,
    /// `true` while the server may still hold the lock (unlock not confirmed).
    armed: bool,
    admission: Option<OwnedSemaphorePermit>,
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
        // Arm before sending SQL: cancellation can happen after PostgreSQL
        // acquires the lock but before the response reaches this future.
        let mut guard = Self {
            conn: Some(pool.acquire().await?),
            key: lock_key(domain, entity),
            armed: true,
            admission: None,
        };
        let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(guard.key)
            .fetch_one(guard.connection())
            .await?;
        if !locked {
            guard.armed = false; // explicit negative response: safe to recycle
            return Ok(None);
        }
        Ok(Some(guard))
    }

    /// Blocking `pg_advisory_lock`; respects the pool's `acquire_timeout` for
    /// obtaining a connection, then waits on the server for the lock itself.
    pub async fn acquire(pool: &PgPool, domain: LockDomain, entity: Uuid) -> Result<Self> {
        let mut guard = Self {
            conn: Some(pool.acquire().await?),
            key: lock_key(domain, entity),
            armed: true,
            admission: None,
        };
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(guard.key)
            .execute(guard.connection())
            .await?;
        Ok(guard)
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
