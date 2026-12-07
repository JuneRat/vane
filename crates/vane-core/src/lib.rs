//! `vane-core` — domain core for Vane.
//!
//! Holds the private-field domain entities, state enums (`as_str()` /
//! `FromStr`), core port traits such as `CredentialStore`, the static
//! configuration model, AEAD helpers, `.strm` URL construction/parsing, path
//! sanitisation and the basic rate-limit model. Zero HTTP / DB coupling
//! (AGENTS.md §2, docs/architecture.md §1.3).

pub mod admin_session;
pub mod alert;
pub mod config;
pub mod credentials;
pub mod crypto;
pub mod entity;
pub mod enums;
pub mod error;
pub mod ids;
pub mod isolation;
pub mod metrics;
pub mod node;
pub mod operator;
pub mod organizer;
pub mod path;
pub mod playback_policy;
pub mod prewarm;
pub mod secret;
pub mod strm;
pub mod sync_options;

pub use error::CoreError;
