//! PostgreSQL locking/recovery and encrypted filesystem adapters for cloud refresh.
use crate::AccountDirectory;
use async_trait::async_trait;
use std::sync::Arc;
use vane_cloud::credentials::{CredentialStore, Credentials};
use vane_cloud::{
    account::{AccountError, AccountResult},
    token::{RefreshControl, RefreshLease},
};
use vane_core::{enums::AccountStatus, ids::AccountId};
use vane_db::{LockDomain, PgAdvisoryLockGuard, PgLockManager};
use vane_drivers::DriverRegistry;
mod recovery;
use recovery::Journal;
pub use vane_cloud::token::{OrchestrationError, OrchestratorConfig, RecoveryError};

struct PgRefreshControl {
    locks: Option<PgLockManager>,
    pool: Option<sqlx::PgPool>,
}
struct PgRefreshLease(PgAdvisoryLockGuard);
#[async_trait]
impl RefreshLease for PgRefreshLease {
    async fn release(self: Box<Self>) -> AccountResult<()> {
        self.0
            .unlock()
            .await
            .map(|_| ())
            .map_err(|_| AccountError::Backend)
    }
}
#[async_trait]
impl RefreshControl for PgRefreshControl {
    async fn allowed(&self) -> AccountResult<bool> {
        match &self.pool {
            Some(pool) => vane_db::repos::recovery::allowed(pool)
                .await
                .map_err(|_| AccountError::Backend),
            None => Ok(true),
        }
    }
    async fn lock(&self, account: AccountId) -> AccountResult<Option<Box<dyn RefreshLease>>> {
        match &self.locks {
            Some(locks) => Ok(Some(Box::new(PgRefreshLease(
                locks
                    .acquire(LockDomain::AccountTokenRefresh, account.as_uuid())
                    .await
                    .map_err(|_| AccountError::Backend)?,
            )))),
            None => Ok(None),
        }
    }
}
/// Infrastructure assembly around the domain service; all state belongs to cloud.
#[derive(Clone)]
pub struct TokenOrchestrator {
    inner: vane_cloud::token::TokenOrchestrator,
    locks: Option<PgLockManager>,
    directory: Arc<dyn AccountDirectory>,
    journal: Option<Arc<Journal>>,
}
impl std::fmt::Debug for TokenOrchestrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.inner.fmt(f)
    }
}
impl From<crate::ServerError> for OrchestrationError {
    fn from(error: crate::ServerError) -> Self {
        match error {
            crate::ServerError::Credentials(error) => Self::Store(error),
            _ => Self::Directory(AccountError::Backend),
        }
    }
}
impl std::ops::Deref for TokenOrchestrator {
    type Target = vane_cloud::token::TokenOrchestrator;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
impl TokenOrchestrator {
    pub fn new(
        store: Arc<dyn CredentialStore>,
        drivers: DriverRegistry,
        directory: Arc<dyn AccountDirectory>,
        locks: Option<PgLockManager>,
        governor: Arc<vane_cloud::quota::QuotaGovernor>,
        cfg: OrchestratorConfig,
    ) -> Self {
        let inner = vane_cloud::token::TokenOrchestrator::new(
            store,
            drivers,
            directory.clone(),
            Some(Arc::new(PgRefreshControl {
                locks: locks.clone(),
                pool: None,
            })),
            governor,
            cfg,
        );
        Self {
            inner,
            locks,
            directory,
            journal: None,
        }
    }
    pub(crate) fn with_admission(mut self, pool: sqlx::PgPool) -> Self {
        self.inner = self.inner.with_control(Arc::new(PgRefreshControl {
            locks: self.locks.clone(),
            pool: Some(pool),
        }));
        self
    }
    pub fn with_recovery(
        self,
        data_dir: &std::path::Path,
        key: Arc<vane_core::crypto::MasterKey>,
    ) -> Result<Self, RecoveryError> {
        self.with_recovery_catalogue(
            data_dir,
            key,
            vane_cloud::recovery_journal::Catalogue::default(),
        )
    }
    pub fn with_recovery_catalogue(
        mut self,
        data_dir: &std::path::Path,
        key: Arc<vane_core::crypto::MasterKey>,
        catalogue: vane_cloud::recovery_journal::Catalogue,
    ) -> Result<Self, RecoveryError> {
        let journal = Arc::new(Journal::open_with_catalogue(data_dir, key, catalogue)?);
        self.inner = self.inner.with_journal(journal.clone())?;
        self.journal = Some(journal);
        Ok(self)
    }
    pub(crate) fn service(&self) -> Arc<vane_cloud::token::TokenOrchestrator> {
        Arc::new(self.inner.clone())
    }
    pub(crate) async fn observe_journal(
        &self,
        account: AccountId,
        lease: Arc<vane_cloud::token::RecoveryLease>,
        worker: &vane_sync::fsops::BlockingFs,
    ) -> vane_cloud::recovery_journal::Result<vane_cloud::recovery_journal::Observation> {
        use vane_cloud::recovery_journal::Error;
        let expected = self.pending_record(account).ok_or(Error::Missing)?;
        let journal = self.journal.clone().ok_or(Error::Storage)?;
        worker
            .run(move || {
                let _lease = lease;
                Ok(journal.observe(account, &expected))
            })
            .await
            .map_err(|_| Error::Storage)?
    }
    pub(crate) async fn verify_current_journal(
        &self,
        worker: &vane_sync::fsops::BlockingFs,
        catalogue: vane_cloud::recovery_journal::Catalogue,
    ) -> Result<vane_cloud::recovery_journal::DirectoryIdentity, RecoveryError> {
        let service = self.inner.clone();
        let journal = self.journal.clone().ok_or(RecoveryError::Storage)?;
        worker
            .run(move || {
                Ok((|| {
                    let before = journal.directory_identity()?;
                    let previous = journal.catalogue_snapshot()?;
                    journal.publish_catalogue(&previous, catalogue)?;
                    service.verify_journal()?;
                    if journal.directory_identity()? != before {
                        return Err(RecoveryError::Invalid);
                    }
                    Ok(before)
                })())
            })
            .await
            .map_err(|_| RecoveryError::Storage)?
    }
}

/// Recovery-only filesystem inspection. Does not create or modify `/data`.
pub fn verify_journal_readonly(
    data_dir: &std::path::Path,
    key: Arc<vane_core::crypto::MasterKey>,
) -> Result<usize, RecoveryError> {
    Journal::verify_readonly(data_dir, key)
}

/// Verify paired durable references as well as active rotation records.
pub fn verify_journal_readonly_with_catalogue(
    data_dir: &std::path::Path,
    key: Arc<vane_core::crypto::MasterKey>,
    catalogue: vane_cloud::recovery_journal::Catalogue,
) -> Result<usize, RecoveryError> {
    Journal::verify_readonly_with_catalogue(data_dir, key, catalogue)
}

#[async_trait]
impl vane_sync::CredentialSource for TokenOrchestrator {
    async fn load(&self, account_id: AccountId) -> vane_sync::Result<Credentials> {
        self.inner
            .load(account_id)
            .await
            .map_err(|e| vane_sync::SyncError::Credentials(e.to_string()))
    }

    async fn refresh_rejected(
        &self,
        account_id: AccountId,
        rejected: &Credentials,
    ) -> vane_sync::Result<Credentials> {
        self.inner
            .refresh_rejected(account_id, rejected)
            .await
            .map_err(|e| vane_sync::SyncError::Credentials(e.to_string()))
    }

    async fn mark_reauth_required(&self, account_id: AccountId) -> vane_sync::Result<()> {
        self.directory
            .set_status(account_id, AccountStatus::ReauthRequired)
            .await
            .map_err(|e| vane_sync::SyncError::Credentials(e.to_string()))
    }
}
