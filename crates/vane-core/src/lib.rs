//! `vane-core` — domain core for Vane.
//!
//! Holds shared identifiers and primitive state enums (`as_str()` /
//! `FromStr`), the static
//! configuration model, AEAD helpers, `.strm` URL construction/parsing, path
//! sanitisation. Account entities, quotas and credential ports belong to cloud. Zero HTTP / DB coupling
//! (AGENTS.md §2, docs/architecture.md §1.3).

pub mod admin_session;
pub mod alert;
pub mod config;
pub mod crypto;
pub mod entity;
pub mod enums;
pub mod error;
pub mod ids;
pub mod isolation;
pub mod metrics;
pub mod node;
pub mod operator;
pub mod path;
pub mod playback_policy;
pub mod resources;
pub mod secret;
pub mod strm;

pub use error::CoreError;
