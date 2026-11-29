//! `vane-db` — PostgreSQL 18 persistence for Vane.
//!
//! Owns the `sqlx::PgPool`, versioned migrations, Row ↔ domain `TryFrom`
//! mapping, repositories, the `CredentialStore` implementation and the
//! `PgAdvisoryLockGuard` (docs/database.md §5.2). Depends on `vane-core` only.
