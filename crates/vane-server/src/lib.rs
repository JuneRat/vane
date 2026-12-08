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
mod alerts;
pub mod app;
pub mod auth_sessions;
mod background;
pub mod combined_auth;
pub mod events;
pub mod library;
pub mod listeners;
pub mod logs;
/// Source revision baked into this binary; `unknown` for archives without provenance.
pub const BUILD_REVISION: &str = env!("VANE_BUILD_REVISION");

pub mod browser_sessions;
pub mod media;
mod metrics;
pub mod nodes;
pub mod operator;
mod organizer;
/// KEEP executor and explicit recovery; cloud admission is disabled by default.
pub mod organizer_execution;
pub mod organizer_sync;
pub mod prewarm;
pub mod recovery;
pub mod resolver;
pub mod scheduler;
pub mod sidecar;
pub mod token;
mod upstream;
pub mod webhook;

use std::sync::Arc;

use async_trait::async_trait;
use sqlx::PgPool;
use time::OffsetDateTime;
use vane_core::{
    credentials::CredentialStoreError,
    entity::RateLimits,
    enums::{AccountStatus, DriverKind, IpScope},
    ids::{AccountId, MediaServerId, PlayKey, TaskId},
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
pub use webhook::WebhookLimiter;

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
    /// Persisted sync-channel cooldown (`account_quota_states`), if any.
    pub sync_cooldown_until: Option<OffsetDateTime>,
    /// Persisted playback-channel cooldown, if any.
    pub playback_cooldown_until: Option<OffsetDateTime>,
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
    /// Set or clear the playback-channel cooldown (`PlaybackBreaker`).
    async fn set_playback_cooldown(
        &self,
        id: AccountId,
        until: Option<OffsetDateTime>,
    ) -> Result<()>;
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
        let quota = accounts::quota_state(&self.pool, id).await?;
        account_info_from_row(id, &row, quota)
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

    async fn set_playback_cooldown(
        &self,
        id: AccountId,
        until: Option<OffsetDateTime>,
    ) -> Result<()> {
        Ok(accounts::set_playback_cooldown(&self.pool, id, until).await?)
    }
}

/// Governor snapshots (`account_quota_states.window_snapshot`) are written
/// by `vane_sync::QuotaGovernor::flush` through this sink — never from
/// inside an open transaction.
#[async_trait]
impl vane_sync::SnapshotSink for PgAccountDirectory {
    async fn persist(
        &self,
        account: AccountId,
        snapshot: serde_json::Value,
    ) -> std::result::Result<(), String> {
        accounts::update_window_snapshot(&self.pool, account, &snapshot)
            .await
            .map_err(|e| e.to_string())
    }
}

fn account_info_from_row(
    id: AccountId,
    row: &vane_db::rows::AccountRow,
    quota: Option<vane_db::rows::AccountQuotaStateRow>,
) -> Result<AccountInfo> {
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
        sync_cooldown_until: quota.as_ref().and_then(|q| q.sync_cooldown_until),
        playback_cooldown_until: quota.as_ref().and_then(|q| q.playback_cooldown_until),
    })
}

/// Active-row lookup for `(driver_kind, play_key)` (database.md §3.2). The
/// caller applies the fail-closed rule to the hits.
#[async_trait]
pub trait ManagedLookup: Send + Sync {
    /// Every `ACTIVE` hit inside both the claimed task set and the instance's
    /// committed enabled bindings. Only `(None, None)` denotes shared mode.
    async fn resolve(
        &self,
        driver: DriverKind,
        play_key: &PlayKey,
        allowed_tasks: Option<&[TaskId]>,
        media_server_id: Option<MediaServerId>,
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
        media_server_id: Option<MediaServerId>,
    ) -> Result<Vec<ResolveHit>> {
        match (media_server_id, allowed_tasks) {
            (Some(server), Some(tasks)) => {
                return Ok(vane_db::repos::media_files::resolve_authorized(
                    &self.pool, driver, play_key, tasks, server,
                )
                .await?);
            }
            (None, None) => {}
            _ => return Ok(Vec::new()),
        }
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
