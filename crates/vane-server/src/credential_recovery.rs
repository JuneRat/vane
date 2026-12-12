//! PostgreSQL, encrypted files and shared no-refresh identity probe adapters.
use crate::App;
use async_trait::async_trait;
use std::{sync::Arc, time::Duration};
use vane_cloud::recovery_journal::{
    Catalogue,
    disposition::{Action, Attempt, Completion, CopyReview, Layout, Preparation, Protocol},
    service::{DispositionPort, DispositionService, SettlementReview, same_input},
};
use vane_cloud::{
    recovery_journal::{Error, Input, Observation, Result, Review, ReviewPort, ReviewService},
    token::RecoveryLease,
};
use vane_core::{enums::QuotaClass, ids::AccountId};
use vane_db::repos::credential_recovery_dispositions as receipts;
use vane_db::repos::credential_recovery_journal as store;

struct Adapter {
    app: Arc<App>,
    lease: Arc<RecoveryLease>,
}
#[async_trait]
impl ReviewPort for Adapter {
    async fn input(&self, account: AccountId) -> Result<Input> {
        Ok(store::load(&self.app.pool, &self.app.key, account)
            .await?
            .input)
    }
    async fn observe(&self, account: AccountId) -> Result<Observation> {
        self.app
            .tokens
            .observe_journal(account, self.lease.clone(), &self.app.engine.blocking_fs)
            .await
    }
    async fn probe(&self, input: &Input) -> Result<()> {
        let id = input.account().id();
        self.app.upstream.configure(input.account());
        let permit = tokio::time::timeout(
            Duration::from_secs(15),
            self.app.governor.acquire_owned(
                id,
                vane_cloud::quota::Channel::List,
                QuotaClass::Incremental,
            ),
        )
        .await
        .map_err(|_| Error::Changed)?
        .map_err(|_| Error::Changed)?;
        // Waiting for account/global quota never authorizes using a stale pair.
        let current = store::load(&self.app.pool, &self.app.key, id).await?;
        if current.input.binding_digest() != input.binding_digest()
            || current.input.authorization() != input.authorization()
        {
            return Err(Error::Changed);
        }
        if current
            .credentials
            .access_token_expired(time::OffsetDateTime::now_utc())
        {
            return Err(Error::AuthorizationRequired);
        }
        let driver = self
            .app
            .drivers
            .get(current.input.account().driver_kind())
            .ok_or(Error::Invalid)?;
        let check = Arc::new(BindingCheck {
            app: self.app.clone(),
            input: input.clone(),
        });
        let result = vane_cloud::traffic::with_send_check(
            check,
            vane_cloud::traffic::scope(
                QuotaClass::Incremental,
                tokio::time::timeout(Duration::from_secs(15), driver.probe(&current.credentials)),
            ),
        )
        .await
        .map_err(|_| Error::Changed)?;
        match result {
            Ok(identity) if identity.user_id == input.authorization().snapshot().user_id => {
                permit.success();
                Ok(())
            }
            Ok(_) => Err(Error::Changed),
            Err(error) => {
                if matches!(error, vane_cloud::driver::DriverError::AdmissionDenied) {
                    return Err(Error::Changed);
                }
                if error.kind() == vane_cloud::driver::ErrorKind::RateLimited {
                    self.app
                        .upstream
                        .record_rate_limit(id, vane_cloud::quota::Domain::Sync);
                    self.app
                        .upstream
                        .persist_cooldowns(id)
                        .await
                        .map_err(|_| Error::Storage)?;
                }
                Err(Error::AuthorizationRequired)
            }
        }
    }
}
struct BindingCheck {
    app: Arc<App>,
    input: Input,
}

impl Adapter {
    async fn file_authority(
        &self,
        input: &Input,
    ) -> Result<(vane_library_adapter::fsops::BlockingFsPermit, Catalogue)> {
        let reservation = self
            .app
            .engine
            .blocking_fs
            .reserve()
            .await
            .map_err(|_| Error::Storage)?;
        if !same_input(input, &self.input(input.account().id()).await?) {
            return Err(Error::Changed);
        }
        self.probe(input).await?;
        let catalogue = self.catalogue().await?;
        if !same_input(input, &self.input(input.account().id()).await?) {
            return Err(Error::Changed);
        }
        Ok((reservation, catalogue))
    }
}
#[async_trait]
impl DispositionPort for Adapter {
    async fn catalogue(&self) -> Result<Catalogue> {
        Catalogue::new(
            receipts::catalogue(&self.app.pool)
                .await
                .map_err(|_| Error::Invalid)?,
        )
    }
    async fn layout(&self, preparation: &Preparation) -> Result<Layout> {
        self.app
            .tokens
            .protocol_layout(
                self.catalogue().await?,
                preparation.clone(),
                self.lease.clone(),
                &self.app.engine.blocking_fs,
            )
            .await
    }
    async fn prepare(&self, preparation: &Preparation) -> Result<Preparation> {
        receipts::prepare(&self.app.pool, &self.app.key, preparation)
            .await
            .map_err(receipt_error)
    }
    async fn attempt(&self, attempt: &Attempt) -> Result<Attempt> {
        receipts::attempt(&self.app.pool, &self.app.key, attempt)
            .await
            .map_err(receipt_error)
    }
    async fn copy(&self, input: &Input, attempt: &Attempt) -> Result<()> {
        let (reservation, catalogue) = self.file_authority(input).await?;
        self.app
            .tokens
            .copy_archive(catalogue, attempt.clone(), self.lease.clone(), reservation)
            .await
    }
    async fn synchronize(&self, input: &Input, preparation: &Preparation) -> Result<()> {
        let (reservation, catalogue) = self.file_authority(input).await?;
        self.app
            .tokens
            .synchronize_archive(
                catalogue,
                preparation.clone(),
                self.lease.clone(),
                reservation,
            )
            .await
    }
    async fn complete(&self, completion: &Completion) -> Result<Completion> {
        receipts::complete(&self.app.pool, &self.app.key, completion)
            .await
            .map_err(receipt_error)
    }
    async fn settle(&self, protocol: &Protocol) -> Result<()> {
        self.app
            .tokens
            .settle_archive(
                self.catalogue().await?,
                protocol.clone(),
                self.lease.clone(),
                &self.app.engine.blocking_fs,
            )
            .await
    }
    async fn settlement_fence(&self, review: &SettlementReview) -> Result<()> {
        receipts::settlement_fence(&self.app.pool, &self.app.key, review)
            .await
            .map_err(receipt_error)
    }
}
fn receipt_error(error: vane_db::DbError) -> Error {
    match error {
        vane_db::DbError::CredentialJournal(error) => error,
        _ => Error::Storage,
    }
}

/// Management adapters supply only account/epoch/hash and fixed domain actions.
pub enum Command {
    Prepare {
        epoch: uuid::Uuid,
        hash: String,
        action: Action,
    },
    ReviewCopy,
    Copy {
        epoch: uuid::Uuid,
        hash: String,
    },
    Complete {
        epoch: uuid::Uuid,
        hash: String,
    },
    ReviewSettlement {
        preparation: uuid::Uuid,
    },
    Settle {
        preparation: uuid::Uuid,
        epoch: uuid::Uuid,
        hash: String,
    },
}
#[derive(Debug)]
pub enum Receipt {
    Preparation(Preparation),
    CopyReview(CopyReview),
    Attempt(Attempt),
    Completion(Completion),
    SettlementReview(SettlementReview),
}

#[derive(serde::Serialize)]
pub struct Inventory {
    pub epoch: uuid::Uuid,
    pub accounts: Vec<uuid::Uuid>,
    pub records: Vec<InventoryRecord>,
}
#[derive(serde::Serialize)]
pub struct InventoryRecord {
    pub account_id: uuid::Uuid,
    pub pending: bool,
    pub preparation_id: Option<uuid::Uuid>,
    pub completion_id: Option<uuid::Uuid>,
    pub source_count: usize,
    pub attempt_count: usize,
}
/// Navigation includes immutable receipts even after restart or settlement.
/// It grants no copy, completion or admission authority.
pub async fn inventory(app: &App) -> Result<Inventory> {
    let held = vane_db::repos::recovery::status(&app.pool)
        .await
        .map_err(|_| Error::Storage)?
        .filter(|s| s.held)
        .ok_or(Error::NotHeld)?;
    let catalogue = Catalogue::new(
        receipts::catalogue(&app.pool)
            .await
            .map_err(|_| Error::Invalid)?,
    )?;
    let pending: std::collections::BTreeSet<_> = app
        .tokens
        .pending_accounts()
        .into_iter()
        .map(|a| a.as_uuid())
        .collect();
    let mut open = std::collections::BTreeSet::new();
    let mut records = Vec::new();
    for protocol in catalogue.protocols() {
        let prep = protocol.preparation().snapshot();
        if protocol.completion().is_none() {
            open.insert(prep.review.account_id);
        }
        records.push(InventoryRecord {
            account_id: prep.review.account_id,
            pending: protocol.completion().is_none() && pending.contains(&prep.review.account_id),
            preparation_id: Some(prep.id),
            completion_id: protocol.completion().map(|c| c.snapshot().id),
            source_count: prep.review.observation.sources.len(),
            attempt_count: protocol.attempts().len(),
        });
    }
    for account in pending.difference(&open) {
        records.push(InventoryRecord {
            account_id: *account,
            pending: true,
            preparation_id: None,
            completion_id: None,
            source_count: 0,
            attempt_count: 0,
        });
    }
    if records.len() > 2 * vane_cloud::recovery_journal::MAX_DIRECTORY_ENTRIES {
        return Err(Error::Invalid);
    }
    records.sort_by_key(|r| (r.account_id, r.preparation_id));
    let accounts = pending.into_iter().collect();
    let current = vane_db::repos::recovery::status(&app.pool)
        .await
        .map_err(|_| Error::Storage)?;
    if current.filter(|s| s.held).map(|s| s.epoch) != Some(held.epoch) {
        return Err(Error::Changed);
    }
    Ok(Inventory {
        epoch: held.epoch,
        accounts,
        records,
    })
}

/// Reuse checked domain constructors to offer the allowed next phase. A stale
/// catalogue cannot produce actions for a review of a different attempt set.
pub async fn copy_actions(app: &App, review: &CopyReview) -> Result<Vec<&'static str>> {
    let catalogue = Catalogue::new(
        receipts::catalogue(&app.pool)
            .await
            .map_err(|_| Error::Invalid)?,
    )?;
    let protocol = catalogue
        .preparation(review.snapshot().preparation_id)
        .ok_or(Error::Missing)?;
    if protocol.completion().is_some() {
        return Err(Error::Changed);
    }
    CopyReview::restore(
        review.snapshot().clone(),
        protocol.preparation(),
        protocol.attempts(),
    )?;
    if Completion::new(
        uuid::Uuid::now_v7(),
        review,
        protocol.preparation(),
        protocol.attempts(),
    )
    .is_ok()
    {
        return Ok(vec!["complete"]);
    }
    if Attempt::new(
        uuid::Uuid::now_v7(),
        review,
        protocol.preparation(),
        protocol.attempts(),
    )
    .is_ok()
    {
        return Ok(vec!["copy"]);
    }
    Ok(vec![])
}
pub async fn perform(app: &Arc<App>, account: AccountId, command: Command) -> Result<Receipt> {
    let _slot = app.recovery_review.try_acquire().map_err(|_| Error::Busy)?;
    tokio::time::timeout(Duration::from_secs(90), async {
        let lease = Arc::new(
            app.tokens
                .recovery_lock(account)
                .await
                .map_err(|_| Error::Storage)?,
        );
        let adapter = Adapter {
            app: app.clone(),
            lease: lease.clone(),
        };
        let service = DispositionService::new(&adapter);
        let result = match command {
            Command::Prepare {
                epoch,
                hash,
                action,
            } => service
                .prepare(account, epoch, &hash, action)
                .await
                .map(Receipt::Preparation),
            Command::ReviewCopy => service.copy_review(account).await.map(Receipt::CopyReview),
            Command::Copy { epoch, hash } => service
                .copy(account, epoch, &hash)
                .await
                .map(Receipt::Attempt),
            Command::Complete { epoch, hash } => service
                .complete(account, epoch, &hash)
                .await
                .map(Receipt::Completion),
            Command::ReviewSettlement { preparation } => service
                .settlement_review(account, preparation)
                .await
                .map(Receipt::SettlementReview),
            Command::Settle {
                preparation,
                epoch,
                hash,
            } => service
                .settle(account, preparation, epoch, &hash)
                .await
                .map(Receipt::Completion),
        };
        drop(adapter);
        if let Ok(lease) = Arc::try_unwrap(lease) {
            lease.release().await.map_err(|_| Error::Storage)?;
        }
        result
    })
    .await
    .map_err(|_| Error::Changed)?
}

#[cfg(feature = "test-hooks")]
pub fn pending_count_for_test(app: &App) -> usize {
    app.tokens.pending_count()
}
#[cfg(feature = "test-hooks")]
pub fn pending_version_for_test(app: &App, account: AccountId) -> Option<u64> {
    app.tokens
        .pending_record(account)
        .map(|p| p.expected_version())
}
#[cfg(feature = "test-hooks")]
pub fn set_checkpoint_for_test(
    app: &App,
    checkpoint: Option<crate::token::ArchiveCheckpoint>,
) -> Result<()> {
    app.tokens
        .set_archive_checkpoint(checkpoint)
        .map_err(|_| Error::Storage)
}
#[cfg(feature = "test-hooks")]
pub async fn wait_worker_for_test(app: &App, account: AccountId) -> Result<()> {
    app.tokens
        .recovery_lock(account)
        .await
        .map_err(|_| Error::Storage)?
        .release()
        .await
        .map_err(|_| Error::Storage)
}
#[async_trait]
impl vane_cloud::traffic::SendCheck for BindingCheck {
    async fn check(&self) -> std::result::Result<(), vane_cloud::traffic::AdmissionError> {
        let current = store::load(&self.app.pool, &self.app.key, self.input.account().id())
            .await
            .map_err(|_| vane_cloud::traffic::AdmissionError)?;
        if current.input.binding_digest() != self.input.binding_digest()
            || current.input.authorization() != self.input.authorization()
            || current
                .credentials
                .access_token_expired(time::OffsetDateTime::now_utc())
        {
            return Err(vane_cloud::traffic::AdmissionError);
        }
        Ok(())
    }
}
pub async fn review(app: &Arc<App>, account: AccountId) -> Result<Review> {
    let _slot = app.recovery_review.try_acquire().map_err(|_| Error::Busy)?;
    tokio::time::timeout(Duration::from_secs(90), async {
        let lease = Arc::new(
            app.tokens
                .recovery_lock(account)
                .await
                .map_err(|_| Error::Storage)?,
        );
        let adapter = Adapter {
            app: app.clone(),
            lease: lease.clone(),
        };
        let result = ReviewService::new(&adapter).review(account).await;
        drop(adapter);
        if let Ok(lease) = Arc::try_unwrap(lease) {
            lease.release().await.map_err(|_| Error::Storage)?;
        }
        result
    })
    .await
    .map_err(|_| Error::Changed)?
}
