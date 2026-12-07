//! Error types for `vane-core`.
//!
//! Every module owns a fine-grained error enum; [`CoreError`] is the umbrella
//! that downstream crates match on.

use thiserror::Error;

/// Parse failure shared by all `FromStr` implementations produced by
/// [`crate::enums::str_enum!`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {type_name} `{input}`, expected one of: {}", expected.join(", "))]
pub struct EnumParseError {
    /// Rust type name of the enum being parsed.
    pub type_name: &'static str,
    /// The rejected input.
    pub input: String,
    /// Accepted wire values.
    pub expected: &'static [&'static str],
}

/// Umbrella error for the domain core.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error(transparent)]
    Organizer(#[from] crate::organizer::OrganizerError),
    /// A status/type string did not match any enum variant.
    #[error(transparent)]
    Enum(#[from] EnumParseError),
    /// Malformed identifier (`FileId`, `PlayKey`, extension, UUID …).
    #[error(transparent)]
    Id(#[from] crate::ids::IdError),
    /// Invalid `.strm` / `/p/` path input.
    #[error(transparent)]
    Strm(#[from] crate::strm::StrmError),
    /// Path sanitisation / overlap violation.
    #[error(transparent)]
    Path(#[from] crate::path::PathError),
    /// Master-key derivation or envelope failure.
    #[error(transparent)]
    Crypto(#[from] crate::crypto::CryptoError),
    /// Static configuration failure.
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),
    /// Credential shape violation (empty token, malformed envelope plaintext).
    #[error(transparent)]
    Credential(#[from] crate::credentials::CredentialError),
    /// Credential store port failure.
    #[error(transparent)]
    CredentialStore(#[from] crate::credentials::CredentialStoreError),
    /// A domain invariant was violated while constructing or rehydrating.
    #[error(transparent)]
    Invariant(#[from] crate::entity::InvariantError),
}
