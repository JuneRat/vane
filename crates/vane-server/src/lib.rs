//! `vane-server` library — everything the `vane` binary composes
//! (architecture.md §1.1, §7): the composition root ([`App`]), the `:19799`
//! Admin API, the periodic scheduler, the `DirectLinkResolver` behind
//! `:8097`/`:19798`, the cancel-safe link singleflight and the token
//! orchestration shared with `vane-sync` (architecture.md §4, §5.1–§5.2).
//!
//! Thin ports (`AccountDirectory`, `ManagedLookup`) isolate PostgreSQL so the
//! state machines are unit-testable without a database; the `Pg*`
//! implementations bind them to `vane-db`. This is the only crate allowed to
//! depend on every other Vane crate (AGENTS.md §2).

pub mod admin;
pub mod app;
pub mod auth_sessions;
pub mod resolver;
pub mod scheduler;
pub mod token;

use std::sync::Arc;

use async_trait::async_trait;
use sqlx::PgPool;
use time::OffsetDateTime;
use vane_core::{
    credentials::CredentialStoreError,
    entity::RateLimits,
    enums::{AccountStatus, DriverKind, IpScope},
    ids::{AccountId, PlayKey, TaskId},
};
use vane_db::{DbError, json::QuotaConfigJson, repos::accounts, rows::ResolveHit};
use vane_drivers::DriverError;

pub use app::{App, BootError, BootstrapDeps, ReloadSource, RunRegistry};
pub use auth_sessions::{AuthSessions, SessionState, SessionView};
#[cfg(feature = "test-hooks")]
pub use resolver::Hook;
pub use resolver::{DirectLinkResolver, ResolverConfig};
pub use scheduler::{Scheduler, SchedulerConfig};
pub use token::{OrchestrationError, OrchestratorConfig, TokenOrchestrator};

/// Library failures.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// Persistence failure.
    #[error("database: {0}")]
    Db(#[from] DbError),
    /// Netdisk driver failure that was not absorbed by a state machine.
    #[error("driver: {0}")]
    Driver(#[from] DriverError),
    /// Credential store failure (decrypt, CAS, missing row).
    #[error("credential store: {0}")]
    Credentials(#[from] CredentialStoreError),
    /// A stored row contradicts the model.
    #[error("inconsistent state: {0}")]
    Inconsistent(String),
}

/// Result alias.
pub type Result<T> = std::result::Result<T, ServerError>;

/// What the engine needs to know about an account (database.md §2.1).
#[derive(Debug, Clone, PartialEq)]
pub struct AccountInfo {
    /// Primary key.
    pub id: AccountId,
    /// Driver family.
    pub driver_kind: DriverKind,
    /// `ACTIVE` / `REAUTH_REQUIRED` / `DISABLED`.
    pub status: AccountStatus,
    /// `quota_config` limits.
    pub limits: RateLimits,
    /// CDN cache isolation scope.
    pub ip_scope: IpScope,
}

/// Read/write access to `accounts` + `account_quota_states` for the token
/// state machine and the resolver. Bound to PostgreSQL by
/// [`PgAccountDirectory`]; tests record calls instead.
#[async_trait]
pub trait AccountDirectory: Send + Sync {
    /// Account facts; `Err` when the row is missing or unreadable.
    async fn info(&self, id: AccountId) -> Result<AccountInfo>;
    /// Overwrite `accounts.status`.
    async fn set_status(&self, id: AccountId, status: AccountStatus) -> Result<()>;
    /// Current refresh-channel cooldown, if any.
    async fn refresh_cooldown_until(&self, id: AccountId) -> Result<Option<OffsetDateTime>>;
    /// Set or clear the refresh-channel cooldown.
    async fn set_refresh_cooldown(
        &self,
        id: AccountId,
        until: Option<OffsetDateTime>,
    ) -> Result<()>;
    /// Set or clear the sync-channel cooldown (a playback 429 pauses sync too).
    async fn set_sync_cooldown(&self, id: AccountId, until: Option<OffsetDateTime>) -> Result<()>;
}

/// `vane-db` implementation of [`AccountDirectory`].
pub struct PgAccountDirectory {
    /// Pool.
    pub pool: PgPool,
}

impl PgAccountDirectory {
    /// Wrap a pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AccountDirectory for PgAccountDirectory {
    async fn info(&self, id: AccountId) -> Result<AccountInfo> {
        let row = accounts::get(&self.pool, id)
            .await?
            .ok_or_else(|| ServerError::Inconsistent(format!("account {id} missing")))?;
        account_info_from_row(id, &row)
    }

    async fn set_status(&self, id: AccountId, status: AccountStatus) -> Result<()> {
        Ok(accounts::set_status(&self.pool, id, status)
            .await
            .map(|_| ())?)
    }

    async fn refresh_cooldown_until(&self, id: AccountId) -> Result<Option<OffsetDateTime>> {
        Ok(accounts::quota_state(&self.pool, id)
            .await?
            .and_then(|q| q.refresh_cooldown_until))
    }

    async fn set_refresh_cooldown(
        &self,
        id: AccountId,
        until: Option<OffsetDateTime>,
    ) -> Result<()> {
        Ok(accounts::set_refresh_cooldown(&self.pool, id, until).await?)
    }

    async fn set_sync_cooldown(&self, id: AccountId, until: Option<OffsetDateTime>) -> Result<()> {
        Ok(accounts::set_sync_cooldown(&self.pool, id, until).await?)
    }
}

fn account_info_from_row(id: AccountId, row: &vane_db::rows::AccountRow) -> Result<AccountInfo> {
    let driver_kind: DriverKind = row
        .driver_kind
        .parse()
        .map_err(|e| ServerError::Inconsistent(format!("accounts.driver_kind: {e}")))?;
    let status: AccountStatus = row
        .status
        .parse()
        .map_err(|e| ServerError::Inconsistent(format!("accounts.status: {e}")))?;
    let ip_scope: IpScope = row
        .ip_scope
        .parse()
        .map_err(|e| ServerError::Inconsistent(format!("accounts.ip_scope: {e}")))?;
    let limits: RateLimits = serde_json::from_value::<QuotaConfigJson>(row.quota_config.clone())
        .map_err(|e| ServerError::Inconsistent(format!("accounts.quota_config: {e}")))?
        .to_limits()
        .map_err(|e| ServerError::Inconsistent(format!("accounts.quota_config: {e}")))?;
    Ok(AccountInfo {
        id,
        driver_kind,
        status,
        limits,
        ip_scope,
    })
}

/// Active-row lookup for `(driver_kind, play_key)` (database.md §3.2). The
/// caller applies the fail-closed rule to the hits.
#[async_trait]
pub trait ManagedLookup: Send + Sync {
    /// Every `ACTIVE` hit inside `allowed_tasks` (`None` = shared mode).
    async fn resolve(
        &self,
        driver: DriverKind,
        play_key: &PlayKey,
        allowed_tasks: Option<&[TaskId]>,
    ) -> Result<Vec<ResolveHit>>;
}

/// `vane-db` implementation of [`ManagedLookup`].
pub struct PgManagedLookup {
    /// Pool.
    pub pool: PgPool,
}

impl PgManagedLookup {
    /// Wrap a pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ManagedLookup for PgManagedLookup {
    async fn resolve(
        &self,
        driver: DriverKind,
        play_key: &PlayKey,
        allowed_tasks: Option<&[TaskId]>,
    ) -> Result<Vec<ResolveHit>> {
        Ok(vane_db::repos::media_files::resolve_candidates(
            &self.pool,
            driver,
            play_key,
            allowed_tasks,
        )
        .await?)
    }
}

/// Shared handle alias.
pub type Shared<T> = Arc<T>;
