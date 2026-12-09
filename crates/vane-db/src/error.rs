//! Database error type.

use thiserror::Error;

/// PostgreSQL-specific failure modes plus transparent wrapping of domain errors.
#[derive(Debug, Error)]
pub enum DbError {
    #[error(transparent)]
    CredentialJournal(#[from] vane_cloud::recovery_journal::Error),
    #[error(transparent)]
    CredentialRecovery(#[from] vane_cloud::recovery_authorization::AuthorizationError),
    #[error(transparent)]
    Credential(#[from] vane_cloud::credentials::CredentialError),
    #[error(transparent)]
    CredentialSnapshot(#[from] vane_cloud::credentials::CredentialStoreError),
    #[error(transparent)]
    AccountInvariant(#[from] vane_cloud::account::AccountInvariantError),
    #[error("organizer unfinished execution capacity is full")]
    OrganizerCapacity,
    #[error("restored database requires explicit background admission")]
    RecoveryHeld,
    /// Organizer-owned invariant and snapshot failures.
    #[error(transparent)]
    Organizer(#[from] vane_organizer::OrganizerError),
    /// Library bindings, managed-file states and inclusion rules.
    #[error(transparent)]
    LibraryInvariant(#[from] vane_library::entity::LibraryInvariantError),
    /// A domain invariant failed while mapping a row back into `vane-core`.
    #[error(transparent)]
    Core(#[from] vane_core::CoreError),
    /// Unique constraint violated (SQLSTATE `23505`).
    #[error("unique constraint violated: {0}")]
    UniqueViolation(String),
    /// Foreign key constraint violated (`23503`) or restricted deletion (`23001`).
    #[error("foreign key constraint violated: {0}")]
    ForeignKeyViolation(String),
    /// Any other driver/protocol error.
    #[error("database error: {0}")]
    Sqlx(#[source] sqlx::Error),
    /// JSON column could not be (de)serialised.
    #[error("json column: {0}")]
    Json(#[from] serde_json::Error),
    /// Embedded migration failed.
    #[error("migration failed: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),
}

/// Let `?` convert every `vane-core` sub-error straight into [`DbError::Core`].
macro_rules! core_error_from {
    ($($t:ty),* $(,)?) => {
        $(
            impl From<$t> for DbError {
                fn from(e: $t) -> Self {
                    Self::Core(vane_core::CoreError::from(e))
                }
            }
        )*
    };
}
core_error_from!(
    vane_core::ids::IdError,
    vane_core::error::EnumParseError,
    vane_core::strm::StrmError,
    vane_core::path::PathError,
    vane_core::crypto::CryptoError,
    vane_core::entity::InvariantError,
);

impl From<sqlx::Error> for DbError {
    fn from(e: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db) = &e {
            match db.code().as_deref() {
                Some("23505") => {
                    let constraint = db.constraint().unwrap_or("?").to_owned();
                    return Self::UniqueViolation(constraint);
                }
                Some("23503" | "23001") => {
                    let constraint = db.constraint().unwrap_or("?").to_owned();
                    return Self::ForeignKeyViolation(constraint);
                }
                _ => {}
            }
        }
        Self::Sqlx(e)
    }
}

impl DbError {
    /// Build a domain-invariant error with a message.
    pub fn invariant(msg: impl Into<String>) -> Self {
        Self::Core(vane_core::CoreError::Invariant(
            vane_core::entity::InvariantError(msg.into()),
        ))
    }
}

/// Convenience alias used across the repositories.
pub type Result<T> = std::result::Result<T, DbError>;
