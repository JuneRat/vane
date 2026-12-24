//! Shared application service for account-scoped upstream calls.
//!
//! It installs account quota policy, gates every attempt (including token
//! refresh replays and transient retries), owns token error handling, and
//! persists breaker deadlines from the same governor snapshot.

use std::{future::Future, sync::Arc, time::Duration};

use crate::credentials::Credentials;
use crate::driver::{DriverError, ErrorKind};
use crate::quota::{Channel, Domain, QuotaGovernor, domain_of};
use vane_core::ids::AccountId;

use crate::{
    account::{AccountDirectory, AccountInfo},
    token::{OrchestrationError, TokenOrchestrator},
};

#[derive(Clone)]
pub struct UpstreamCalls {
    directory: Arc<dyn AccountDirectory>,
    tokens: Arc<TokenOrchestrator>,
    governor: Arc<QuotaGovernor>,
}

impl UpstreamCalls {
    pub fn new(directory: Arc<dyn AccountDirectory>, tokens: Arc<TokenOrchestrator>) -> Self {
        let governor = tokens.governor();
        Self {
            directory,
            tokens,
            governor,
        }
    }

    /// Install the current account policy before an upstream attempt.
    pub fn configure(&self, info: &AccountInfo) {
        self.governor
            .configure_versioned(info.id(), info.quota_revision(), info.limits());
        self.governor.seed_cooldowns(
            info.id(),
            info.sync_cooldown_until(),
            info.playback_cooldown_until(),
        );
    }

    /// Execute through shared quota and credential state machines. Every
    /// replay spends a fresh governor slot; local refusal is not an upstream
    /// retry or a persisted quota incident.
    pub async fn call<T, F, Fut>(
        &self,
        info: &AccountInfo,
        channel: Channel,
        class: vane_core::enums::QuotaClass,
        admission_timeout: Duration,
        operation_timeout: Duration,
        op: F,
    ) -> Result<T, OrchestrationError>
    where
        F: Fn(Credentials) -> Fut,
        Fut: Future<Output = Result<T, DriverError>>,
    {
        self.execute(
            info,
            channel,
            class,
            (admission_timeout, operation_timeout),
            op,
            true,
        )
        .await
    }

    /// A write can be replayed after a definitive auth rejection, but not
    /// after an uncertain network/server outcome.
    pub async fn mutate<T, F, Fut>(
        &self,
        info: &AccountInfo,
        channel: Channel,
        class: vane_core::enums::QuotaClass,
        admission_timeout: Duration,
        operation_timeout: Duration,
        op: F,
    ) -> Result<T, OrchestrationError>
    where
        F: Fn(Credentials) -> Fut,
        Fut: Future<Output = Result<T, DriverError>>,
    {
        self.execute(
            info,
            channel,
            class,
            (admission_timeout, operation_timeout),
            op,
            false,
        )
        .await
    }

    async fn execute<T, F, Fut>(
        &self,
        info: &AccountInfo,
        channel: Channel,
        class: vane_core::enums::QuotaClass,
        timeouts: (Duration, Duration),
        op: F,
        retry_transient: bool,
    ) -> Result<T, OrchestrationError>
    where
        F: Fn(Credentials) -> Fut,
        Fut: Future<Output = Result<T, DriverError>>,
    {
        let (admission_timeout, operation_timeout) = timeouts;
        self.configure(info);
        let domain = domain_of(class);
        let governor = Arc::clone(&self.governor);
        let account = info.id();
        let attempt = || async {
            let (mut permit, (credentials, version)) = governor
                .acquire_checked(
                    account,
                    channel,
                    class,
                    Some(admission_timeout),
                    || self.tokens.load_stored(account),
                    |_| OrchestrationError::AdmissionDenied,
                )
                .await?;
            let result = tokio::time::timeout(operation_timeout, permit.send(op(credentials)))
                .await
                .unwrap_or_else(|_| {
                    Err(DriverError::Transport("upstream request timed out".into()))
                });
            match &result {
                Ok(_) => permit.success(),
                Err(DriverError::Upstream {
                    kind: ErrorKind::RateLimited,
                    ..
                }) => {
                    governor.on_rate_limited(account, domain);
                }
                _ => {}
            }
            Ok((version, result))
        };
        let result = crate::traffic::scope(
            class,
            self.tokens
                .retry_attempts(account, retry_transient, attempt),
        )
        .await;
        match result {
            Ok(value) => Ok(value),
            Err(
                OrchestrationError::AdmissionDenied
                | OrchestrationError::Driver(DriverError::AdmissionDenied),
            ) => Err(OrchestrationError::AdmissionDenied),
            Err(
                error @ OrchestrationError::Driver(DriverError::Upstream {
                    kind: ErrorKind::RateLimited,
                    ..
                }),
            ) => {
                self.persist_open_cooldowns(account).await?;
                Err(error)
            }
            Err(error @ OrchestrationError::InCooldown { .. }) => {
                self.persist_open_cooldowns(account).await?;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// Record a real response immediately using the already installed account
    /// policy. This synchronous step survives caller cancellation before I/O.
    pub fn record_rate_limit(&self, account: AccountId, domain: Domain) {
        self.governor.on_rate_limited(account, domain);
    }

    /// Persist the already recorded incidents. Repeated finalization is not
    /// another quota event and never refreshes the saved deadline.
    pub async fn persist_cooldowns(&self, account: AccountId) -> Result<(), OrchestrationError> {
        self.persist_open_cooldowns(account).await
    }

    async fn persist_open_cooldowns(&self, account: AccountId) -> Result<(), OrchestrationError> {
        self.tokens.persist_refresh_refusal(account).await?;
        for write in self.governor.pending_cooldowns(account) {
            match write.domain() {
                Domain::Sync => {
                    self.directory
                        .extend_sync_cooldown(account, write.until())
                        .await
                }
                Domain::Playback => {
                    self.directory
                        .extend_playback_cooldown(account, write.until())
                        .await
                }
            }
            .map_err(OrchestrationError::from)?;
            self.governor.acknowledge_cooldown(&write);
        }
        Ok(())
    }
}
