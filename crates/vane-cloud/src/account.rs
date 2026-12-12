//! Account resource facts and storage port, independent of HTTP and PostgreSQL.
use crate::enums::{AccountStatus, IpScope};
pub use crate::model::{Account, AccountInvariantError, AccountParams, QuotaParams, RateLimits};
use crate::quota::PolicyRevision;
use async_trait::async_trait;
use time::OffsetDateTime;
use vane_core::{enums::DriverKind, ids::AccountId};
#[derive(Debug, thiserror::Error)]
pub enum AccountError {
    #[error("account is missing")]
    Missing,
    #[error("account resource facts are invalid")]
    Invalid,
    #[error("account resource storage unavailable")]
    Backend,
}
pub type AccountResult<T> = Result<T, AccountError>;
/// What the engine needs to know about an account (database.md §2.1).
#[derive(Debug, Clone, PartialEq)]
pub struct AccountInfo {
    /// Primary key.
    id: AccountId,
    /// Driver family.
    driver_kind: DriverKind,
    /// `ACTIVE` / `REAUTH_REQUIRED` / `DISABLED`.
    status: AccountStatus,
    /// `quota_config` limits.
    limits: RateLimits,
    quota_revision: PolicyRevision,
    /// CDN cache isolation scope.
    ip_scope: IpScope,
    /// Persisted sync-channel cooldown (`account_quota_states`), if any.
    sync_cooldown_until: Option<OffsetDateTime>,
    /// Persisted playback-channel cooldown, if any.
    playback_cooldown_until: Option<OffsetDateTime>,
}

/// Read/write access to `accounts` + `account_quota_states` for the token
/// state machine and the resolver. Infrastructure implements this port.
#[async_trait]
pub trait AccountDirectory: Send + Sync {
    /// Account facts; `Err` when the row is missing or unreadable.
    async fn info(&self, id: AccountId) -> AccountResult<AccountInfo>;
    /// Overwrite `accounts.status`.
    async fn set_status(&self, id: AccountId, status: AccountStatus) -> AccountResult<()>;
    /// Current refresh-channel cooldown, if any.
    async fn refresh_cooldown_until(&self, id: AccountId) -> AccountResult<Option<OffsetDateTime>>;
    /// Atomically extend both deadlines of one confirmed refresh refusal.
    /// Neither column may be committed alone or shorten a newer incident.
    async fn extend_refresh_refusal(
        &self,
        id: AccountId,
        refresh_until: OffsetDateTime,
        sync_until: OffsetDateTime,
    ) -> AccountResult<()>;
    /// Extend the sync deadline; a delayed incident must never shorten it.
    async fn extend_sync_cooldown(&self, id: AccountId, until: OffsetDateTime)
    -> AccountResult<()>;
    /// Extend the playback deadline without touching another domain.
    async fn extend_playback_cooldown(
        &self,
        id: AccountId,
        until: OffsetDateTime,
    ) -> AccountResult<()>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccountFacts {
    pub id: AccountId,
    pub driver_kind: DriverKind,
    pub status: AccountStatus,
    pub limits: RateLimits,
    pub quota_revision: PolicyRevision,
    pub ip_scope: IpScope,
    pub sync_cooldown_until: Option<OffsetDateTime>,
    pub playback_cooldown_until: Option<OffsetDateTime>,
}
impl AccountInfo {
    pub fn from_facts(facts: AccountFacts) -> Self {
        Self {
            id: facts.id,
            driver_kind: facts.driver_kind,
            status: facts.status,
            limits: facts.limits,
            quota_revision: facts.quota_revision,
            ip_scope: facts.ip_scope,
            sync_cooldown_until: facts.sync_cooldown_until,
            playback_cooldown_until: facts.playback_cooldown_until,
        }
    }
    pub fn with_status(mut self, status: AccountStatus) -> Self {
        self.status = status;
        self
    }
    pub fn with_policy(mut self, revision: PolicyRevision, limits: RateLimits) -> Self {
        self.limits = limits;
        self.quota_revision = revision;
        self
    }
    pub fn id(&self) -> AccountId {
        self.id
    }
    pub fn driver_kind(&self) -> DriverKind {
        self.driver_kind
    }
    pub fn status(&self) -> AccountStatus {
        self.status
    }
    pub fn limits(&self) -> RateLimits {
        self.limits
    }
    pub fn quota_revision(&self) -> PolicyRevision {
        self.quota_revision
    }
    pub fn ip_scope(&self) -> IpScope {
        self.ip_scope
    }
    pub fn sync_cooldown_until(&self) -> Option<OffsetDateTime> {
        self.sync_cooldown_until
    }
    pub fn playback_cooldown_until(&self) -> Option<OffsetDateTime> {
        self.playback_cooldown_until
    }
}

/// Exact provider user identity. It remains a string even above integer precision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserIdentity(String);
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum IdentityError {
    #[error("provider user identity is invalid")]
    Invalid,
    #[error("provider user identity changed")]
    Changed,
}
impl UserIdentity {
    pub fn parse(value: &str) -> Result<Self, IdentityError> {
        if value.is_empty() || value.len() > 32 || !value.bytes().all(|b| b.is_ascii_digit()) {
            return Err(IdentityError::Invalid);
        }
        Ok(Self(value.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn verify(&self, observed: &str) -> Result<(), IdentityError> {
        if *self != Self::parse(observed)? {
            return Err(IdentityError::Changed);
        }
        Ok(())
    }
}
/// Reauthorization must retain a previously pinned identity.
pub fn verify_identity(expected: &str, observed: &str) -> Result<(), IdentityError> {
    UserIdentity::parse(expected)?.verify(observed)
}
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn user_identity_is_exact_bounded_and_restored_through_validation() {
        let value = "92233720368547758071234567890";
        assert_eq!(UserIdentity::parse(value).unwrap().as_str(), value);
        assert_eq!(verify_identity(value, value), Ok(()));
        assert_eq!(verify_identity("42", "43"), Err(IdentityError::Changed));
        assert_eq!(verify_identity("42", "042"), Err(IdentityError::Changed));
        for invalid in [
            "",
            "-1",
            "42.0",
            "42\n",
            "12345678901234567890123456789012345",
        ] {
            assert_eq!(UserIdentity::parse(invalid), Err(IdentityError::Invalid));
        }
    }
}
