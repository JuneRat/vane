//! PostgreSQL locking/recovery and encrypted filesystem adapters for cloud refresh.
use crate::AccountDirectory;
use async_trait::async_trait;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use vane_cloud::credentials::{CredentialStore, Credentials};
use vane_cloud::enums::AccountStatus;
use vane_cloud::{
    account::{AccountError, AccountResult},
    token::{RefreshControl, RefreshLease},
};
use vane_core::ids::AccountId;
use vane_db::{LockDomain, PgAdvisoryLockGuard, PgLockManager};
use vane_drivers::DriverRegistry;
mod recovery;
use recovery::Journal;
pub use vane_cloud::token::{OrchestrationError, OrchestratorConfig, RecoveryError};

#[cfg(any(test, feature = "test-hooks"))]
#[derive(Clone, Copy)]
pub enum ArchiveEvent {
    Copy { index: usize, written: usize },
    BeforeSettlement,
}
#[cfg(any(test, feature = "test-hooks"))]
pub type ArchiveCheckpoint = Arc<dyn Fn(ArchiveEvent) -> Result<(), RecoveryError> + Send + Sync>;

struct ArchiveCancellation(Arc<AtomicBool>);
impl Drop for ArchiveCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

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
        worker: &vane_library_adapter::fsops::BlockingFs,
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
        worker: &vane_library_adapter::fsops::BlockingFs,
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

    pub(crate) async fn protocol_layout(
        &self,
        catalogue: vane_cloud::recovery_journal::Catalogue,
        preparation: vane_cloud::recovery_journal::disposition::Preparation,
        lease: Arc<vane_cloud::token::RecoveryLease>,
        worker: &vane_library_adapter::fsops::BlockingFs,
    ) -> vane_cloud::recovery_journal::Result<vane_cloud::recovery_journal::disposition::Layout>
    {
        let journal = self
            .journal
            .clone()
            .ok_or(vane_cloud::recovery_journal::Error::Storage)?;
        worker
            .run(move || {
                let _lease = lease;
                Ok((|| {
                    let previous = journal.catalogue_snapshot()?;
                    journal.publish_catalogue(&previous, catalogue)?;
                    journal.protocol_layout(&preparation)
                })())
            })
            .await
            .map_err(|_| vane_cloud::recovery_journal::Error::Storage)?
            .map_err(|_| vane_cloud::recovery_journal::Error::Changed)
    }

    pub(crate) async fn copy_archive(
        &self,
        catalogue: vane_cloud::recovery_journal::Catalogue,
        attempt: vane_cloud::recovery_journal::disposition::Attempt,
        lease: Arc<vane_cloud::token::RecoveryLease>,
        reservation: vane_library_adapter::fsops::BlockingFsPermit,
    ) -> vane_cloud::recovery_journal::Result<()> {
        let journal = self
            .journal
            .clone()
            .ok_or(vane_cloud::recovery_journal::Error::Storage)?;
        let cancellation = ArchiveCancellation(Arc::new(AtomicBool::new(false)));
        let cancelled = cancellation.0.clone();
        reservation
            .run(move || {
                let _lease = lease;
                Ok((|| {
                    let previous = journal.catalogue_snapshot()?;
                    journal.publish_catalogue(&previous, catalogue)?;
                    journal
                        .copy_attempt(&attempt, || cancelled.load(Ordering::Acquire))
                        .map(|_| ())
                })())
            })
            .await
            .map_err(|_| vane_cloud::recovery_journal::Error::Storage)?
            .map_err(|_| vane_cloud::recovery_journal::Error::Changed)
    }

    pub(crate) async fn synchronize_archive(
        &self,
        catalogue: vane_cloud::recovery_journal::Catalogue,
        preparation: vane_cloud::recovery_journal::disposition::Preparation,
        lease: Arc<vane_cloud::token::RecoveryLease>,
        reservation: vane_library_adapter::fsops::BlockingFsPermit,
    ) -> vane_cloud::recovery_journal::Result<()> {
        let journal = self
            .journal
            .clone()
            .ok_or(vane_cloud::recovery_journal::Error::Storage)?;
        reservation
            .run(move || {
                let _lease = lease;
                Ok((|| {
                    let previous = journal.catalogue_snapshot()?;
                    journal.publish_catalogue(&previous, catalogue)?;
                    journal.sync_complete(&preparation).map(|_| ())
                })())
            })
            .await
            .map_err(|_| vane_cloud::recovery_journal::Error::Storage)?
            .map_err(|_| vane_cloud::recovery_journal::Error::Changed)
    }

    pub(crate) async fn settle_archive(
        &self,
        catalogue: vane_cloud::recovery_journal::Catalogue,
        protocol: vane_cloud::recovery_journal::disposition::Protocol,
        lease: Arc<vane_cloud::token::RecoveryLease>,
        worker: &vane_library_adapter::fsops::BlockingFs,
    ) -> vane_cloud::recovery_journal::Result<()> {
        let journal = self
            .journal
            .clone()
            .ok_or(vane_cloud::recovery_journal::Error::Storage)?;
        let service = self.inner.clone();
        worker
            .run(move || {
                let _lease = lease;
                Ok((|| {
                    #[cfg(any(test, feature = "test-hooks"))]
                    journal.archive_checkpoint(ArchiveEvent::BeforeSettlement)?;
                    let previous = journal.catalogue_snapshot()?;
                    journal.publish_catalogue(&previous, catalogue)?;
                    // Decode the immutable protocol basis, never current pending.
                    let expected = journal.retired_record(&protocol)?;
                    service.settle_retired_pending(
                        AccountId::from_uuid(protocol.preparation().snapshot().review.account_id),
                        &expected,
                    )?;
                    service.verify_journal()
                })())
            })
            .await
            .map_err(|_| vane_cloud::recovery_journal::Error::Storage)?
            .map_err(|_| vane_cloud::recovery_journal::Error::Changed)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub(crate) fn set_archive_checkpoint(
        &self,
        checkpoint: Option<ArchiveCheckpoint>,
    ) -> Result<(), RecoveryError> {
        let journal = self.journal.as_ref().ok_or(RecoveryError::Storage)?;
        *journal
            .checkpoint
            .write()
            .map_err(|_| RecoveryError::Invalid)? = checkpoint;
        Ok(())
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
impl vane_library_adapter::CredentialSource for TokenOrchestrator {
    async fn load(&self, account_id: AccountId) -> vane_library_adapter::Result<Credentials> {
        self.inner
            .load(account_id)
            .await
            .map_err(|e| vane_library_adapter::AdapterError::Credentials(e.to_string()))
    }

    async fn refresh_rejected(
        &self,
        account_id: AccountId,
        rejected: &Credentials,
    ) -> vane_library_adapter::Result<Credentials> {
        self.inner
            .refresh_rejected(account_id, rejected)
            .await
            .map_err(|e| vane_library_adapter::AdapterError::Credentials(e.to_string()))
    }

    async fn mark_reauth_required(
        &self,
        account_id: AccountId,
    ) -> vane_library_adapter::Result<()> {
        self.directory
            .set_status(account_id, AccountStatus::ReauthRequired)
            .await
            .map_err(|e| vane_library_adapter::AdapterError::Credentials(e.to_string()))
    }
}
