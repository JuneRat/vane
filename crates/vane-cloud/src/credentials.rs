//! Checked OAuth credentials and their persistence port, owned by cloud.
//! Infrastructure implements encryption and CAS; the cloud orchestrator owns
//! automatic refresh and preserves the initial refresh-token expiry.

use std::fmt;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use vane_core::{ids::AccountId, secret::SecretString};

/// Credential shape violations.
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    /// A token is empty.
    #[error("{which} must not be empty")]
    EmptyToken {
        /// Which field was empty.
        which: &'static str,
    },
    /// JSON (de)serialisation failure.
    #[error("invalid credential envelope json")]
    Json(#[source] serde_json::Error),
    /// Timestamp outside RFC 3339 formatting range.
    #[error("credentials timestamp: {0}")]
    Time(#[source] time::error::Format),
    /// Malformed timestamp while decoding.
    #[error("credentials timestamp: {0}")]
    TimeParse(#[source] time::error::Parse),
}

/// A 115 token pair with its absolute validity windows.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    access_token: SecretString,
    refresh_token: SecretString,
    /// Access token expiry (`expires_in` ≈ 7200 s after issue/refresh).
    expires_at: OffsetDateTime,
    /// Refresh token expiry — fixed one year after the *first* authorization and
    /// never extended by refreshes (architecture.md §5.1).
    refresh_token_expires_at: OffsetDateTime,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("access_token", &self.access_token)
            .field("refresh_token", &self.refresh_token)
            .field("expires_at", &self.expires_at)
            .field("refresh_token_expires_at", &self.refresh_token_expires_at)
            .finish()
    }
}

impl Credentials {
    /// Validate and build a token pair.
    pub fn new(
        access_token: SecretString,
        refresh_token: SecretString,
        expires_at: OffsetDateTime,
        refresh_token_expires_at: OffsetDateTime,
    ) -> Result<Self, CredentialError> {
        if access_token.is_empty() {
            return Err(CredentialError::EmptyToken {
                which: "access_token",
            });
        }
        if refresh_token.is_empty() {
            return Err(CredentialError::EmptyToken {
                which: "refresh_token",
            });
        }
        Ok(Self {
            access_token,
            refresh_token,
            expires_at,
            refresh_token_expires_at,
        })
    }

    /// Bearer token for API calls (never log).
    #[must_use]
    pub fn access_token(&self) -> &SecretString {
        &self.access_token
    }

    /// Current refresh token (never log).
    #[must_use]
    pub fn refresh_token(&self) -> &SecretString {
        &self.refresh_token
    }

    /// Access token expiry.
    #[must_use]
    pub fn expires_at(&self) -> OffsetDateTime {
        self.expires_at
    }

    /// Absolute refresh token expiry.
    #[must_use]
    pub fn refresh_token_expires_at(&self) -> OffsetDateTime {
        self.refresh_token_expires_at
    }

    /// Whether the access token is no longer usable at `now`.
    #[must_use]
    pub fn access_token_expired(&self, now: OffsetDateTime) -> bool {
        now >= self.expires_at
    }

    /// Whether the refresh token must be re-authorized within `window` from `now`.
    #[must_use]
    pub fn refresh_token_expires_within(
        &self,
        now: OffsetDateTime,
        window: time::Duration,
    ) -> bool {
        self.refresh_token_expires_at - now <= window
    }

    /// Encode as the plaintext sealed inside the credential envelope.
    pub fn to_envelope_plaintext(&self) -> Result<Vec<u8>, CredentialError> {
        serde_json::to_vec(&Wire {
            access_token: self.access_token.expose().to_owned(),
            refresh_token: self.refresh_token.expose().to_owned(),
            expires_at: self
                .expires_at
                .format(&Rfc3339)
                .map_err(CredentialError::Time)?,
            refresh_token_expires_at: self
                .refresh_token_expires_at
                .format(&Rfc3339)
                .map_err(CredentialError::Time)?,
        })
        .map_err(CredentialError::Json)
    }

    /// Decode [`Credentials::to_envelope_plaintext`].
    pub fn from_envelope_plaintext(bytes: &[u8]) -> Result<Self, CredentialError> {
        let wire: Wire = serde_json::from_slice(bytes).map_err(CredentialError::Json)?;
        Self::new(
            SecretString::new(wire.access_token),
            SecretString::new(wire.refresh_token),
            OffsetDateTime::parse(&wire.expires_at, &Rfc3339)
                .map_err(CredentialError::TimeParse)?,
            OffsetDateTime::parse(&wire.refresh_token_expires_at, &Rfc3339)
                .map_err(CredentialError::TimeParse)?,
        )
    }
}

/// Serialisable mirror that consciously exposes the secrets once, on purpose.
#[derive(Serialize, Deserialize)]
struct Wire {
    access_token: String,
    refresh_token: String,
    expires_at: String,
    refresh_token_expires_at: String,
}

// No `Serialize`/`Deserialize` for `Credentials` on purpose: the only serialised form
// is the explicit `to_envelope_plaintext()` / `from_envelope_plaintext()` pair,
// which is sealed inside the AEAD envelope. A generic serde path would make it
// too easy to leak tokens through API responses or structured logs.

/// What [`CredentialStore::load`] returns: the decrypted pair plus the
/// optimistic-lock version it was stored under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCredentials {
    /// Decrypted token pair.
    credentials: Credentials,
    /// `accounts.token_version` at load time; CAS token for `store_refreshed`.
    token_version: u64,
}

impl StoredCredentials {
    /// Validate the positive BIGINT range used by credential persistence.
    pub fn new(credentials: Credentials, token_version: u64) -> Result<Self, CredentialStoreError> {
        if token_version == 0 || token_version > i64::MAX as u64 {
            return Err(CredentialStoreError::InvalidVersion(token_version));
        }
        Ok(Self {
            credentials,
            token_version,
        })
    }

    /// Borrow the validated token pair.
    #[must_use]
    pub fn credentials(&self) -> &Credentials {
        &self.credentials
    }
    /// Positive compare-and-set version of this snapshot.
    #[must_use]
    pub fn token_version(&self) -> u64 {
        self.token_version
    }
    /// Consume the snapshot without separating tokens from their version.
    #[must_use]
    pub fn into_parts(self) -> (Credentials, u64) {
        (self.credentials, self.token_version)
    }

    /// The decrypted pair.
    #[must_use]
    pub fn into_credentials(self) -> Credentials {
        self.credentials
    }
}

/// Port failures.
#[derive(Debug, thiserror::Error)]
pub enum CredentialStoreError {
    /// Account row does not exist.
    #[error("credentials for account {0} not found")]
    NotFound(AccountId),
    /// `token_version` is outside the positive BIGINT range.
    #[error("token_version must be within 1..=i64::MAX, got {0}")]
    InvalidVersion(u64),
    /// CAS failure: another writer advanced `token_version` first.
    #[error("token_version conflict for account {account_id}: expected {expected_version}")]
    VersionConflict {
        /// Account being written.
        account_id: AccountId,
        /// The version the caller had loaded.
        expected_version: u64,
    },
    /// Storage/decryption failure.
    #[error("credential store backend unavailable")]
    Backend(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// Persistence port for account tokens. Implemented by `vane-db`; the refresh
/// orchestration in `vane-cloud` is the only automatic writer (architecture.md §5.1).
///
/// `store_refreshed` is a compare-and-set: it must persist `credentials` and
/// bump `token_version` **only if** the stored version still equals
/// `expected_version`, returning [`CredentialStoreError::VersionConflict`]
/// otherwise — never holding a transaction across an HTTP call.
#[async_trait]
pub trait CredentialStore: Send + Sync {
    /// Load and decrypt the current token pair for `account_id`.
    async fn load(&self, account_id: AccountId) -> Result<StoredCredentials, CredentialStoreError>;

    /// Compare-and-set a freshly refreshed token pair.
    async fn store_refreshed(
        &self,
        account_id: AccountId,
        expected_version: u64,
        credentials: &Credentials,
    ) -> Result<(), CredentialStoreError>;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn ts(s: &str) -> OffsetDateTime {
        OffsetDateTime::parse(s, &Rfc3339).unwrap()
    }

    fn sample() -> Credentials {
        Credentials::new(
            SecretString::new("ACCESS"),
            SecretString::new("REFRESH"),
            ts("2026-11-29T14:47:53Z"),
            ts("2027-11-29T12:47:53Z"),
        )
        .unwrap()
    }

    #[test]
    fn debug_redacts_tokens() {
        let c = sample();
        let dbg = format!("{c:?}");
        assert!(dbg.contains("[REDACTED]") && !dbg.contains("ACCESS") && !dbg.contains("REFRESH"));
    }

    #[test]
    fn empty_tokens_are_rejected() {
        assert!(matches!(
            Credentials::new(
                SecretString::new(""),
                SecretString::new("r"),
                ts("2026-01-01T00:00:00Z"),
                ts("2027-01-01T00:00:00Z")
            )
            .unwrap_err(),
            CredentialError::EmptyToken {
                which: "access_token"
            }
        ));
        assert!(matches!(
            Credentials::new(
                SecretString::new("a"),
                SecretString::default(),
                ts("2026-01-01T00:00:00Z"),
                ts("2027-01-01T00:00:00Z")
            )
            .unwrap_err(),
            CredentialError::EmptyToken {
                which: "refresh_token"
            }
        ));
    }

    #[test]
    fn envelope_plaintext_roundtrip_and_serde() {
        let c = sample();
        let bytes = c.to_envelope_plaintext().unwrap();
        assert!(
            std::str::from_utf8(&bytes).unwrap().contains("ACCESS"),
            "plaintext is only ever sealed"
        );
        let back = Credentials::from_envelope_plaintext(&bytes).unwrap();
        assert_eq!(back, c);
        assert!(Credentials::from_envelope_plaintext(b"{}").is_err());
        assert!(Credentials::from_envelope_plaintext(b"not json").is_err());
    }

    #[test]
    fn expiry_helpers() {
        let c = sample();
        assert!(!c.access_token_expired(ts("2026-11-29T14:00:00Z")));
        assert!(c.access_token_expired(ts("2026-11-29T14:48:00Z")));
        let thirty = time::Duration::days(30);
        assert!(!c.refresh_token_expires_within(ts("2027-10-01T00:00:00Z"), thirty));
        assert!(c.refresh_token_expires_within(ts("2027-11-20T00:00:00Z"), thirty));
    }

    #[test]
    fn stored_credentials_requires_positive_version() {
        assert!(StoredCredentials::new(sample(), 0).is_err());
        assert!(StoredCredentials::new(sample(), 1).is_ok());
        assert!(StoredCredentials::new(sample(), i64::MAX as u64).is_ok());
        assert!(StoredCredentials::new(sample(), i64::MAX as u64 + 1).is_err());
    }

    #[test]
    fn credential_errors_do_not_display_backend_or_plaintext_values() {
        let error = Credentials::from_envelope_plaintext(
            br#"{"access_token":"ACCESS-SECRET","refresh_token":"REFRESH-SECRET","expires_at":{"private":"VALUE-SECRET"}}"#,
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "invalid credential envelope json");
        let backend = CredentialStoreError::Backend(Box::new(std::io::Error::other(
            "ACCESS-SECRET REFRESH-SECRET",
        )));
        assert_eq!(backend.to_string(), "credential store backend unavailable");
        assert!(std::error::Error::source(&backend).is_some());
    }

    struct MemoryStore {
        inner: std::sync::Mutex<Option<StoredCredentials>>,
    }

    #[async_trait]
    impl CredentialStore for MemoryStore {
        async fn load(
            &self,
            account_id: AccountId,
        ) -> Result<StoredCredentials, CredentialStoreError> {
            self.inner
                .lock()
                .unwrap()
                .clone()
                .ok_or(CredentialStoreError::NotFound(account_id))
        }
        async fn store_refreshed(
            &self,
            _id: AccountId,
            expected: u64,
            c: &Credentials,
        ) -> Result<(), CredentialStoreError> {
            let mut guard = self.inner.lock().unwrap();
            let Some(current) = guard.as_mut() else {
                return Err(CredentialStoreError::NotFound(_id));
            };
            if current.token_version != expected {
                return Err(CredentialStoreError::VersionConflict {
                    account_id: _id,
                    expected_version: expected,
                });
            }
            current.token_version += 1;
            current.credentials = c.clone();
            Ok(())
        }
    }

    #[tokio::test]
    async fn store_contract_is_compare_and_set() {
        let store = MemoryStore {
            inner: std::sync::Mutex::new(Some(StoredCredentials::new(sample(), 3).unwrap())),
        };
        let id = AccountId::generate();
        let loaded = store.load(id).await.unwrap();
        assert_eq!(loaded.token_version, 3);
        store.store_refreshed(id, 3, &sample()).await.unwrap();
        assert_eq!(store.load(id).await.unwrap().token_version, 4);
        assert!(matches!(
            store.store_refreshed(id, 3, &sample()).await,
            Err(CredentialStoreError::VersionConflict {
                expected_version: 3,
                ..
            })
        ));
    }
}
