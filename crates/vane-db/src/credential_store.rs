//! `CredentialStore` backed by `accounts.credentials_enc` (docs/architecture.md §5.1).

use std::sync::Arc;

use async_trait::async_trait;
use sqlx::PgPool;
use vane_cloud::credentials::{
    CredentialStore, CredentialStoreError, Credentials, StoredCredentials,
};
use vane_core::{
    crypto::{MasterKey, RowAad},
    ids::AccountId,
};

use crate::repos::accounts::{self, RefreshCas};

/// Seals and opens envelopes with the running master key; the AAD is always
/// `RowAad::Account(id)`, so a ciphertext copied to another row fails to decrypt.
pub struct PgCredentialStore {
    pool: PgPool,
    key: Arc<MasterKey>,
}

impl PgCredentialStore {
    /// Build a store over an existing pool and the resolved master key.
    #[must_use]
    pub fn new(pool: PgPool, key: Arc<MasterKey>) -> Self {
        Self { pool, key }
    }

    /// The underlying pool (for callers that compose larger units of work).
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

fn backend<E: Into<crate::error::DbError>>(e: E) -> CredentialStoreError {
    CredentialStoreError::Backend(Box::new(e.into()))
}

#[async_trait]
impl CredentialStore for PgCredentialStore {
    async fn load(&self, account_id: AccountId) -> Result<StoredCredentials, CredentialStoreError> {
        let Some((enc, token_version)) =
            accounts::load_encrypted_credentials(&self.pool, account_id)
                .await
                .map_err(backend)?
        else {
            return Err(CredentialStoreError::NotFound(account_id));
        };
        let plain = self
            .key
            .open(&enc, &RowAad::Account(account_id))
            .map_err(backend)?;
        let credentials = Credentials::from_envelope_plaintext(&plain).map_err(backend)?;
        StoredCredentials::new(credentials, token_version)
    }

    async fn store_refreshed(
        &self,
        account_id: AccountId,
        expected_version: u64,
        credentials: &Credentials,
    ) -> Result<(), CredentialStoreError> {
        let enc =
            crate::rows::seal_credentials(&self.key, account_id, credentials).map_err(backend)?;
        match accounts::apply_refreshed_credentials(&self.pool, account_id, expected_version, &enc)
            .await
            .map_err(backend)?
        {
            RefreshCas::Applied => Ok(()),
            RefreshCas::NotFound => Err(CredentialStoreError::NotFound(account_id)),
            RefreshCas::VersionConflict => Err(CredentialStoreError::VersionConflict {
                account_id,
                expected_version,
            }),
        }
    }
}
