//! Shared base URL and primitive invariant errors; library entities belong to vane-library.
//! Nothing in this module touches SQL or HTTP.

use crate::strm;
use std::fmt;

/// A domain invariant was violated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct InvariantError(pub String);

fn fail(msg: impl Into<String>) -> InvariantError {
    InvariantError(msg.into())
}

// ---------------------------------------------------------------- MediaServer

/// `http(s)://host[:port][/prefix]` root of an upstream Emby/Jellyfin.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UpstreamUrl(Box<str>);

impl UpstreamUrl {
    /// Validate with the shared base-URL grammar.
    pub fn new(raw: &str) -> Result<Self, InvariantError> {
        strm::validate_http_base(raw).map_err(|r| fail(format!("upstream_url {raw:?}: {r}")))?;
        Ok(Self(raw.into()))
    }

    /// URL text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for UpstreamUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
