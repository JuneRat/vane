//! Database error type.

use thiserror::Error;

/// PostgreSQL-specific failure modes plus transparent wrapping of domain errors.
#[derive(Debug, Error)]
pub enum DbError {
    #[error("PostgreSQL 15 or newer is required")]
    UnsupportedServer,
    #[error("external database is not dedicated to Vane")]
    NotDedicated,
    #[error("invalid external runtime login")]
    InvalidRuntimeRole,
    #[error("master key check failed, verify that the database and /data snapshot belong together")]
    MasterKeyMismatch,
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
    /// Only fixed messages may reach startup logs. Driver errors and server
    /// details can contain connection parameters and user-provided SQL.
    pub fn startup_hint(&self) -> &'static str {
        use sqlx::migrate::MigrateError;
        match self {
            Self::UnsupportedServer => "PG_VERSION: use PostgreSQL 15 or newer",
            Self::NotDedicated => {
                "PG_TARGET: use a dedicated empty database or an exact current Vane installation"
            }
            Self::InvalidRuntimeRole => ROLE_HINT,
            Self::MasterKeyMismatch => {
                "PG_KEY: verify the master key and database belong to the same installation"
            }
            Self::Sqlx(error)
            | Self::Migrate(
                MigrateError::Execute(error) | MigrateError::ExecuteMigration(error, _),
            ) => match error {
                sqlx::Error::Database(db) => match db.code().as_deref() {
                    Some("28P01" | "28000") => {
                        "PG_AUTH: check the login, password and server access rules for this service"
                    }
                    Some("3D000") => {
                        "PG_DATABASE: create the dedicated database and check the database in VANE_DATABASE_URL"
                    }
                    Some("42501") => {
                        "PG_PERMISSION: run migrate with the database owner and verify public schema and runtime grants"
                    }
                    Some("VN001") => ROLE_HINT,
                    Some("VN002") => {
                        "PG_ROLE_MISSING: create the restricted VANE_PG_RUNTIME_USER login before migration"
                    }
                    Some("57P03" | "08001" | "08006" | "53300") => CONNECTION_HINT,
                    _ => GENERIC_HINT,
                },
                sqlx::Error::Tls(_) => "PG_TLS: check VANE_PG_SSLMODE and the server certificate",
                sqlx::Error::Configuration(_) => {
                    "PG_CONFIG: check database host, port, login, database name and SSL mode"
                }
                sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut => CONNECTION_HINT,
                _ => GENERIC_HINT,
            },
            Self::Migrate(_) => {
                "PG_HISTORY: check migration history and image version against the database backup"
            }
            _ => GENERIC_HINT,
        }
    }

    /// Only retry connection establishment, never a migration or rejected credentials.
    pub fn transient_connect(&self) -> bool {
        match self {
            Self::Sqlx(sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut) => true,
            Self::Sqlx(sqlx::Error::Database(db)) => matches!(
                db.code().as_deref(),
                Some("57P03" | "08001" | "08006" | "53300")
            ),
            _ => false,
        }
    }

    /// Build a domain-invariant error with a message.
    pub fn invariant(msg: impl Into<String>) -> Self {
        Self::Core(vane_core::CoreError::Invariant(
            vane_core::entity::InvariantError(msg.into()),
        ))
    }
}

const CONNECTION_HINT: &str = "PG_CONNECTION: check the host and port in VANE_DATABASE_URL, network access and PostgreSQL readiness";
const ROLE_HINT: &str = "PG_ROLE: use a separate restricted login without memberships, object ownership, CREATE or admin privileges";
const GENERIC_HINT: &str =
    "PG_STARTUP: check database availability, migration history and recovery state";

/// Convenience alias used across the repositories.
pub type Result<T> = std::result::Result<T, DbError>;
