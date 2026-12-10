//! `vane-core` — shared primitives and process configuration for Vane.
//!
//! Holds shared identifiers and primitive state enums (`as_str()` /
//! `FromStr`), the static
//! configuration model, AEAD helpers, `.strm` URL construction/parsing, path
//! sanitisation, node/session primitives and checked resource policies.
//! Account and credential entities belong to cloud; task/file entities and
//! materialization rules belong to library. No HTTP / DB coupling
//! (AGENTS.md §2, docs/architecture.md).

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
