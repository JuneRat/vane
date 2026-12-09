//! PostgreSQL, encrypted files and shared no-refresh identity probe adapters.
use crate::App;
use async_trait::async_trait;
use std::{sync::Arc, time::Duration};
use vane_cloud::{
    recovery_journal::{Error, Input, Observation, Result, Review, ReviewPort, ReviewService},
    token::RecoveryLease,
};
use vane_core::{enums::QuotaClass, ids::AccountId};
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
