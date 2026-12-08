//! Narrow background media operations and their validated requests.
use crate::{MediaServer, metadata::Page};
use async_trait::async_trait;
use std::sync::{Arc, Weak};
use time::OffsetDateTime;
use vane_core::ids::MediaServerId;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ControlError {
    #[error("media control request failed")]
    Transport,
    #[error("media control returned HTTP {0}")]
    Http(u16),
    #[error("invalid media control response")]
    Protocol,
    #[error("invalid media control request")]
    InvalidRequest,
}
pub fn valid_library_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
#[derive(Debug, Clone)]
pub struct VideoQuery {
    library: Option<String>,
    offset: u32,
    limit: u16,
}
impl VideoQuery {
    pub fn new(library: Option<&str>, offset: u32, limit: u16) -> Result<Self, ControlError> {
        if !(1..=200).contains(&limit) || library.is_some_and(|id| !valid_library_id(id)) {
            return Err(ControlError::InvalidRequest);
        }
        Ok(Self {
            library: library.map(str::to_owned),
            offset,
            limit,
        })
    }
    pub(crate) fn library(&self) -> Option<&str> {
        self.library.as_deref()
    }
    pub(crate) fn offset(&self) -> u32 {
        self.offset
    }
    pub(crate) fn limit(&self) -> u16 {
        self.limit
    }
}
/// Opaque ownership of background admission; no transport or DB handle escapes.
pub struct MediaPermit {
    server: MediaServerId,
    owner: Weak<()>,
    _held: Box<dyn Send + Sync>,
}
impl MediaPermit {
    pub fn new(server: MediaServerId, owner: &Arc<()>, held: impl Send + Sync + 'static) -> Self {
        Self {
            server,
            owner: Arc::downgrade(owner),
            _held: Box::new(held),
        }
    }
    pub fn server_id(&self) -> MediaServerId {
        self.server
    }
    pub(crate) fn matches(&self, server: MediaServerId, owner: &Arc<()>) -> bool {
        self.server == server && self.owner.ptr_eq(&Arc::downgrade(owner))
    }
}
#[async_trait]
pub trait MediaControl: Send + Sync {
    async fn admit(&self, server: MediaServerId) -> Result<MediaPermit, ControlError>;
    async fn videos(
        &self,
        permit: &MediaPermit,
        server: &MediaServer,
        query: &VideoQuery,
    ) -> Result<Page, ControlError>;
    async fn item(
        &self,
        permit: &MediaPermit,
        server: &MediaServer,
        item: &str,
    ) -> Result<Page, ControlError>;
    async fn probe(
        &self,
        permit: &MediaPermit,
        server: &MediaServer,
        item: &str,
        source: &str,
    ) -> Result<(), ControlError>;
    async fn refresh(
        &self,
        permit: &MediaPermit,
        server: &MediaServer,
        library: Option<&str>,
    ) -> Result<OffsetDateTime, ControlError>;
}
