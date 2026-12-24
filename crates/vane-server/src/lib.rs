//! `vane-server` library — everything the `vane` binary composes
//! (architecture.md §1.1, §7): the composition root ([`App`]), the `:19799`
//! Admin API, the periodic scheduler, the `DirectLinkResolver` behind
//! `:8097`/`:19798`, the cancel-safe link singleflight and the token
//! orchestration shared with `vane-library-adapter` (architecture.md §4, §5.1–§5.2).
//!
//! Thin ports (`AccountDirectory`, `ManagedLookup`) isolate PostgreSQL so the
//! state machines are unit-testable without a database; the `Pg*`
//! implementations bind them to `vane-db`. This is the only crate allowed to
//! depend on every other Vane crate (AGENTS.md §2).

use vane_cloud::enums::{AccountStatus, IpScope};
pub mod admin;
pub mod app;
pub use providers::drive115::{auth_sessions, combined_auth, events};
mod background;
#[cfg(feature = "capacity-tests")]
pub mod capacity_timing;
pub mod library;
pub mod listeners;
pub mod logs;
/// Source revision baked into this binary; `unknown` for archives without provenance.
pub const BUILD_REVISION: &str = env!("VANE_BUILD_REVISION");

/// Read-only backup verification; never creates a client or contacts the provider.
pub async fn verify_organizer_ai_settings(
    pool: &sqlx::PgPool,
    key: &vane_core::crypto::MasterKey,
) -> std::result::Result<usize, &'static str> {
    let rows = vane_db::repos::settings::ai_providers(pool)
        .await
        .map_err(|_| "cannot read organizer AI settings")?;
    for (_, id, value) in &rows {
        vane_ai::ProviderConfig::open(*id, value, key)?;
    }
    Ok(rows.len())
}
pub mod browser_sessions;
mod directory_path;
pub mod media;
mod metrics;

mod bearer;
pub mod operator;
mod organizer;
/// KEEP executor and explicit recovery; cloud admission is disabled by default.
pub mod organizer_execution;
pub mod organizer_sync;
mod organizer_workflow;
pub mod prewarm;
mod providers;
mod quota_flush;
pub mod recovery;
pub mod resolver;
pub mod scheduler;
pub mod token;
mod upstream;
pub mod webhook;

use std::sync::Arc;

use async_trait::async_trait;
use sqlx::PgPool;
use time::OffsetDateTime;
use vane_cloud::credentials::CredentialStoreError;
use vane_core::{
    enums::DriverKind,
    ids::{AccountId, MediaServerId, PlayKey},
};
use vane_db::{DbError, repos::account_auth, repos::accounts};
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
    #[error(transparent)]
    Account(#[from] vane_cloud::account::AccountError),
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

pub use vane_cloud::account::{AccountDirectory, AccountFacts, AccountInfo};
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
    async fn info(&self, id: AccountId) -> vane_cloud::account::AccountResult<AccountInfo> {
        let row = accounts::get(&self.pool, id)
            .await
            .map_err(|_| vane_cloud::account::AccountError::Backend)?
            .ok_or(vane_cloud::account::AccountError::Missing)?;
        let quota = accounts::quota_state(&self.pool, id)
            .await
            .map_err(|_| vane_cloud::account::AccountError::Backend)?;
        account_info_from_row(id, &row, quota)
            .map_err(|_| vane_cloud::account::AccountError::Invalid)
    }

    async fn set_status(
        &self,
        id: AccountId,
        status: AccountStatus,
    ) -> vane_cloud::account::AccountResult<()> {
        Ok(accounts::set_status(&self.pool, id, status)
            .await
            .map(|_| ())
            .map_err(|_| vane_cloud::account::AccountError::Backend)?)
    }

    async fn refresh_cooldown_until(
        &self,
        id: AccountId,
    ) -> vane_cloud::account::AccountResult<Option<OffsetDateTime>> {
        Ok(accounts::quota_state(&self.pool, id)
            .await
            .map_err(|_| vane_cloud::account::AccountError::Backend)?
            .and_then(|q| q.refresh_cooldown_until))
    }

    async fn extend_refresh_refusal(
        &self,
        id: AccountId,
        refresh_until: OffsetDateTime,
        sync_until: OffsetDateTime,
    ) -> vane_cloud::account::AccountResult<()> {
        Ok(
            accounts::extend_refresh_refusal(&self.pool, id, refresh_until, sync_until)
                .await
                .map_err(|_| vane_cloud::account::AccountError::Backend)?,
        )
    }

    async fn extend_sync_cooldown(
        &self,
        id: AccountId,
        until: OffsetDateTime,
    ) -> vane_cloud::account::AccountResult<()> {
        Ok(
            accounts::extend_cooldown(&self.pool, id, vane_cloud::quota::Domain::Sync, until)
                .await
                .map_err(|_| vane_cloud::account::AccountError::Backend)?,
        )
    }

    async fn extend_playback_cooldown(
        &self,
        id: AccountId,
        until: OffsetDateTime,
    ) -> vane_cloud::account::AccountResult<()> {
        Ok(
            accounts::extend_cooldown(&self.pool, id, vane_cloud::quota::Domain::Playback, until)
                .await
                .map_err(|_| vane_cloud::account::AccountError::Backend)?,
        )
    }
}

/// Governor snapshots (`account_quota_states.window_snapshot`) are written
/// by `vane_library_adapter::QuotaGovernor::flush` through this sink — never from
/// inside an open transaction.
#[async_trait]
impl vane_cloud::quota::SnapshotSink for PgAccountDirectory {
    async fn persist(
        &self,
        account: AccountId,
        snapshot: serde_json::Value,
    ) -> std::result::Result<(), vane_cloud::quota::SnapshotError> {
        accounts::update_window_snapshot(&self.pool, account, &snapshot)
            .await
            .map_err(|_| vane_cloud::quota::SnapshotError)
    }
}

#[async_trait]
impl vane_cloud::quota::CooldownSink for PgAccountDirectory {
    async fn persist_cooldown(
        &self,
        write: &vane_cloud::quota::CooldownWrite,
    ) -> std::result::Result<(), vane_cloud::quota::CooldownError> {
        accounts::extend_cooldown(&self.pool, write.account(), write.domain(), write.until())
            .await
            .map_err(|_| vane_cloud::quota::CooldownError)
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
    Ok(AccountInfo::from_facts(AccountFacts {
        id,
        driver_kind,
        status,
        limits: row.limits()?,
        quota_revision: row.quota_revision()?,
        ip_scope,
        sync_cooldown_until: quota.as_ref().and_then(|q| q.sync_cooldown_until),
        playback_cooldown_until: quota.as_ref().and_then(|q| q.playback_cooldown_until),
    }))
}

/// Resolve a verified identity independently of local sync records.
#[async_trait]
pub trait ManagedLookup: Send + Sync {
    /// Return active accounts for the exact driver and UID.
    async fn resolve(
        &self,
        driver: DriverKind,
        user_id: &vane_core::ids::UserIdentity,
        _play_key: &PlayKey,
        media_server_id: Option<MediaServerId>,
    ) -> Result<Vec<uuid::Uuid>>;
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
        user_id: &vane_core::ids::UserIdentity,
        _play_key: &PlayKey,
        media_server_id: Option<MediaServerId>,
    ) -> Result<Vec<uuid::Uuid>> {
        #[cfg(feature = "capacity-tests")]
        let started = std::time::Instant::now();
        let mut conn = self.pool.acquire().await.map_err(vane_db::DbError::from)?;
        #[cfg(feature = "capacity-tests")]
        let acquired = std::time::Instant::now();
        let hits =
            account_auth::playback_accounts(&mut conn, driver, user_id, media_server_id).await?;
        #[cfg(feature = "capacity-tests")]
        capacity_timing::lookup(started, acquired);
        Ok(hits)
    }
}

/// Shared handle alias.
pub type Shared<T> = Arc<T>;
