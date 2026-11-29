//! `vane-core` — domain core for Vane.
//!
//! Holds the private-field domain entities, state enums (`as_str()` /
//! `FromStr`), core port traits such as `CredentialStore`, config models,
//! AEAD helpers, path sanitisation and the basic rate-limit model.
//! Zero HTTP / DB coupling (AGENTS.md §2, docs/architecture.md §1.3).
