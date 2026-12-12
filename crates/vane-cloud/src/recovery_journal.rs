//! Checked observations of encrypted rotation logs. This review never replays them.
use crate::enums::AccountStatus;
use crate::{
    account::AccountInfo,
    recovery_authorization::{Authorization, AuthorizationSnapshot, valid_digest},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vane_core::{enums::DriverKind, ids::AccountId};

pub mod catalogue;
pub mod disposition;
pub mod service;
pub use catalogue::Catalogue;

pub const MAX_RECORD_BYTES: u64 = 1024 * 1024;
pub const MAX_ACCOUNT_RECORDS: usize = 64;
pub const MAX_DIRECTORY_ENTRIES: usize = 4096;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("credential recovery observation is invalid or incomplete")]
    Invalid,
    #[error("credential recovery facts changed")]
    Changed,
    #[error("current same-identity reauthorization is required")]
    AuthorizationRequired,
    #[error("recovery is not awaiting admission")]
    NotHeld,
    #[error("credential recovery storage is unavailable")]
    Storage,
    #[error("credential recovery review is already in progress")]
    Busy,
    #[error("credential recovery record is missing")]
    Missing,
}
pub type Result<T> = std::result::Result<T, Error>;

fn number(value: &str) -> Result<u64> {
    let n = value.parse::<u64>().map_err(|_| Error::Invalid)?;
    if n.to_string() != value {
        return Err(Error::Invalid);
    }
    Ok(n)
}
pub fn source_name(account: Uuid, name: &str) -> bool {
    if account.is_nil() || name.len() > 160 || !name.is_ascii() {
        return false;
    }
    let prefix = account.to_string();
    let Some(suffix) = name.strip_prefix(&prefix) else {
        return false;
    };
    if suffix == ".pending" {
        return true;
    }
    if let Some(value) = suffix
        .strip_prefix('.')
        .and_then(|s| s.strip_suffix(".pending"))
    {
        return value
            .parse::<Uuid>()
            .is_ok_and(|id| !id.is_nil() && id.to_string() == value);
    }
    suffix.starts_with('.')
        && suffix.ends_with(".tmp")
        && suffix.len() > 5
        && suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryIdentity {
    pub parent_device: String,
    pub parent_inode: String,
    pub device: String,
    pub inode: String,
    pub owner: String,
    pub mode: u32,
}
impl DirectoryIdentity {
    pub fn validate(&self) -> Result<()> {
        number(&self.parent_device)?;
        number(&self.device)?;
        number(&self.owner)?;
        if number(&self.parent_inode)? == 0
            || number(&self.inode)? == 0
            || self.mode > 0o777
            || self.mode & 0o077 != 0
            || self.mode & 0o500 != 0o500
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileIdentity {
    pub device: String,
    pub inode: String,
    pub owner: String,
    pub size: String,
    pub mode: u32,
    pub links: u32,
    pub modified_seconds: String,
    pub modified_nanos: u32,
    pub changed_seconds: String,
    pub changed_nanos: u32,
}
impl FileIdentity {
    pub fn validate(&self) -> Result<()> {
        self.validate_size(false)
    }
    /// Empty files are admissible only as registered archive observations.
    pub fn validate_archive(&self) -> Result<()> {
        self.validate_size(true)
    }
    pub(super) fn validate_size(&self, allow_empty: bool) -> Result<()> {
        number(&self.device)?;
        number(&self.owner)?;
        for time in [&self.modified_seconds, &self.changed_seconds] {
            let n = time.parse::<i64>().map_err(|_| Error::Invalid)?;
            if n.to_string() != *time {
                return Err(Error::Invalid);
            }
        }
        let size = number(&self.size)?;
        if number(&self.inode)? == 0
            || (size == 0 && !allow_empty)
            || size > MAX_RECORD_BYTES
            || self.mode > 0o777
            || self.mode & 0o077 != 0
            || self.mode & 0o400 == 0
            || self.links != 1
            || self.modified_nanos >= 1_000_000_000
            || self.changed_nanos >= 1_000_000_000
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSnapshot {
    pub name: String,
    pub expected_version: String,
    pub ciphertext_digest: String,
    pub object: FileIdentity,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub directory: DirectoryIdentity,
    pub sources: Vec<SourceSnapshot>,
}
impl Observation {
    pub fn validate(&self, account: AccountId) -> Result<()> {
        self.directory.validate()?;
        if self.sources.is_empty() {
            return Err(Error::Missing);
        }
        if self.sources.len() > MAX_ACCOUNT_RECORDS {
            return Err(Error::Invalid);
        }
        let mut previous: Option<&str> = None;
        let mut version = None;
        for s in &self.sources {
            let n = number(&s.expected_version)?;
            s.object.validate()?;
            if n == 0
                || n >= i64::MAX as u64
                || version.is_some_and(|old| old != n)
                || !source_name(account.as_uuid(), &s.name)
                || !valid_digest(&s.ciphertext_digest)
                || previous.is_some_and(|old| old >= s.name.as_str())
            {
                return Err(Error::Invalid);
            }
            previous = Some(&s.name);
            version = Some(n);
        }
        Ok(())
    }
}

/// Infrastructure has decoded the account through its ordinary domain constructor.
/// Secret credentials stay in the adapter; the input contains only their digest.
#[derive(Clone)]
pub struct Input {
    authorization: Authorization,
    account: AccountInfo,
    binding_digest: String,
}
impl Input {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        epoch: Uuid,
        account: AccountInfo,
        token_version: u64,
        session: Option<Uuid>,
        user: &str,
        credential_digest: &str,
        binding_digest: String,
        authorization: Authorization,
    ) -> Result<Self> {
        if account.status() != AccountStatus::Active
            || account.driver_kind() != DriverKind::Open115
            || !valid_digest(&binding_digest)
        {
            return Err(Error::AuthorizationRequired);
        }
        authorization
            .matches_current(
                epoch,
                account.id(),
                token_version,
                session,
                user,
                credential_digest,
            )
            .map_err(|_| Error::AuthorizationRequired)?;
        Ok(Self {
            authorization,
            account,
            binding_digest,
        })
    }
    pub fn account(&self) -> &AccountInfo {
        &self.account
    }
    pub fn authorization(&self) -> &Authorization {
        &self.authorization
    }
    pub fn binding_digest(&self) -> &str {
        &self.binding_digest
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewSnapshot {
    pub version: u32,
    pub epoch: Uuid,
    pub account_id: Uuid,
    #[serde(rename = "authorization_evidence")]
    pub authorization: AuthorizationSnapshot,
    pub binding_digest: String,
    pub observation: Observation,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    snapshot: ReviewSnapshot,
}
impl Review {
    pub fn restore(s: ReviewSnapshot) -> Result<Self> {
        let proof = Authorization::restore(s.authorization.clone()).map_err(|_| Error::Invalid)?;
        if s.version != 1
            || s.epoch != proof.snapshot().epoch
            || s.account_id != proof.snapshot().account_id
            || !valid_digest(&s.binding_digest)
        {
            return Err(Error::Invalid);
        }
        s.observation.validate(proof.account_id())?;
        Ok(Self { snapshot: s })
    }
    pub fn new(input: &Input, observation: Observation) -> Result<Self> {
        let proof = input.authorization.snapshot();
        Self::restore(ReviewSnapshot {
            version: 1,
            epoch: proof.epoch,
            account_id: proof.account_id,
            authorization: proof.clone(),
            binding_digest: input.binding_digest.clone(),
            observation,
        })
    }
    pub fn snapshot(&self) -> &ReviewSnapshot {
        &self.snapshot
    }
    pub fn hash(&self) -> Result<String> {
        Ok(
            blake3::hash(&serde_json::to_vec(&self.snapshot).map_err(|_| Error::Invalid)?)
                .to_hex()
                .to_string(),
        )
    }
}
#[async_trait::async_trait]
pub trait ReviewPort: Send + Sync {
    async fn input(&self, account: AccountId) -> Result<Input>;
    async fn observe(&self, account: AccountId) -> Result<Observation>;
    /// Uses only current persistent credentials, shared quota and no refresh.
    async fn probe(&self, input: &Input) -> Result<()>;
}
pub struct ReviewService<'a, P>(&'a P);
impl<'a, P: ReviewPort> ReviewService<'a, P> {
    pub fn new(port: &'a P) -> Self {
        Self(port)
    }
    pub async fn review(&self, account: AccountId) -> Result<Review> {
        if account.as_uuid().is_nil() {
            return Err(Error::Invalid);
        }
        let before = self.0.input(account).await?;
        if before.account.id() != account {
            return Err(Error::Changed);
        }
        let observation = self.0.observe(account).await?;
        let review = Review::new(&before, observation)?;
        self.0.probe(&before).await?;
        let after = self.0.input(account).await?;
        if after.account.id() != account
            || after.authorization != before.authorization
            || after.binding_digest != before.binding_digest
            || self.0.observe(account).await? != review.snapshot.observation
        {
            return Err(Error::Changed);
        }
        Ok(review)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
