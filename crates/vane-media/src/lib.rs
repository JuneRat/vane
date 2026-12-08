//! Media instances, library integration and protocol decisions.
//! Domain interfaces never expose HTTP requests or database connections.
mod kind;
mod model;
pub mod prewarm;
pub use kind::ServerKind;
pub use model::{MediaServer, MediaServerParams, PathPrefixMapping};
pub mod control;
pub mod http;
pub mod metadata;
pub mod permission;
pub mod refresh;
