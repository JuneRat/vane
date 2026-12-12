//! `vane-db` — PostgreSQL 18 persistence for Vane.
//!
//! Owns the `sqlx::PgPool`, versioned migrations, Row ↔ domain `TryFrom`
//! mapping, repositories, business storage ports, the `CredentialStore`
//! implementation and the `PgAdvisoryLockGuard` (docs/database.md §5.2).

pub mod credential_store;
pub mod error;
pub mod json;
pub mod lock;
pub mod pool;
pub mod repos;
pub mod rows;

pub use credential_store::PgCredentialStore;
pub use error::DbError;
pub use lock::{LockDomain, PgAdvisoryLockGuard, PgLockManager, lock_key};
pub use pool::{MIGRATOR, connect, migrate, verify_schema};
pub mod media_registry;
pub use media_registry::PgMediaRegistry;
pub mod media_refresh_store;
pub mod prewarm_store;
pub use media_refresh_store::PgRefreshStore;
pub use prewarm_store::PgPrewarmStore;
