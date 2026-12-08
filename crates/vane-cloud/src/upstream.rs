//! Shared application service for account-scoped upstream calls.
//!
//! It installs account quota policy, gates every attempt (including token
//! refresh replays and transient retries), owns token error handling, and
//! persists breaker deadlines from the same governor snapshot.

use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::driver::{DriverError, ErrorKind};
use crate::quota::{Channel, Domain, QuotaGovernor, domain_of};
use time::OffsetDateTime;
use vane_core::{credentials::Credentials, ids::AccountId};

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
    pub fn new(
        directory: Arc<dyn AccountDirectory>,
        tokens: Arc<TokenOrchestrator>,
        governor: Arc<QuotaGovernor>,
    ) -> Self {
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
        let permit = Arc::new(Mutex::new(None));
        let operation = |credentials| {
            let future = op(credentials);
            let permit = Arc::clone(&permit);
            async move {
                let result = tokio::time::timeout(operation_timeout, future)
                    .await
                    .unwrap_or_else(|_| {
                        Err(DriverError::Transport("upstream request timed out".into()))
                    });
                if matches!(
                    &result,
                    Err(DriverError::Upstream {
                        kind: ErrorKind::RateLimited,
                        ..
                    })
                ) {
                    self.governor.on_rate_limited(account, domain);
                }
                if result.is_err() {
                    permit.lock().unwrap_or_else(|e| e.into_inner()).take();
                }
                result
            }
        };
        let attempt_permit = Arc::clone(&permit);
        let admission = move || {
            let governor = Arc::clone(&governor);
            let permit = Arc::clone(&attempt_permit);
            async move {
                // Release an inconclusive/auth-rejected attempt before waiting
                // for the next slot, including the sole half-open probe.
                permit.lock().unwrap_or_else(|e| e.into_inner()).take();
                match tokio::time::timeout(
                    admission_timeout,
                    governor.acquire_owned(account, channel, class),
                )
                .await
                {
                    Ok(Ok(owned)) => {
                        *permit.lock().unwrap_or_else(|e| e.into_inner()) = Some(owned);
                        true
                    }
                    _ => false,
                }
            }
        };
        let result = crate::traffic::scope(class, async {
            if retry_transient {
                self.tokens
                    .call_with_admission(account, admission, operation)
                    .await
            } else {
                self.tokens
                    .call_mutation_with_admission(account, admission, operation)
                    .await
            }
        })
        .await;
        match result {
            Ok(value) => {
                if let Some(owned) = permit.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    owned.success();
                }
                Ok(value)
            }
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
                self.pause_sync_with_info(info).await?;
                Err(error)
            }
            Err(error) => Err(error),
        }
    }

    /// Apply and persist a real upstream 429 for non-token channels such as
    /// cookie-based event polling. The governor determines the exact deadline.
    pub async fn record_rate_limit(
        &self,
        account: AccountId,
        domain: Domain,
    ) -> Result<(), OrchestrationError> {
        let info = self
            .directory
            .info(account)
            .await
            .map_err(OrchestrationError::from)?;
        self.configure(&info);
        self.rate_limited_with_info(&info, domain).await
    }

    async fn rate_limited_with_info(
        &self,
        info: &AccountInfo,
        domain: Domain,
    ) -> Result<(), OrchestrationError> {
        self.governor.on_rate_limited(info.id(), domain);
        self.persist_open_cooldowns(info.id()).await
    }

    async fn pause_sync_with_info(&self, info: &AccountInfo) -> Result<(), OrchestrationError> {
        self.governor.pause_sync(info.id());
        self.persist_open_cooldowns(info.id()).await
    }

    async fn persist_open_cooldowns(&self, account: AccountId) -> Result<(), OrchestrationError> {
        let now = OffsetDateTime::now_utc();
        for domain in [Domain::Sync, Domain::Playback] {
            let Some(remaining) = self.governor.retry_after(account, domain) else {
                continue;
            };
            let delay = time::Duration::try_from(remaining).unwrap_or(time::Duration::seconds(1));
            let until = now + delay;
            match domain {
                Domain::Sync => self.directory.set_sync_cooldown(account, Some(until)).await,
                Domain::Playback => {
                    self.directory
                        .set_playback_cooldown(account, Some(until))
                        .await
                }
            }
            .map_err(OrchestrationError::from)?;
        }
        Ok(())
    }
}
