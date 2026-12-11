//! Library refresh policy; storage and transport are supplied through narrow ports.
pub mod status;
pub mod work;
use crate::{
    MediaServer, ServerKind,
    control::{ControlError, MediaControl, VideoQuery, valid_library_id},
};
use async_trait::async_trait;
use std::sync::Arc;
use time::OffsetDateTime;
use vane_core::ids::{MediaServerId, TaskId};
#[derive(Debug, Clone)]
pub struct BoundLibrary {
    server: MediaServer,
    library: Option<String>,
}
impl BoundLibrary {
    pub fn new(server: MediaServer, library: Option<String>) -> Result<Self, ControlError> {
        if library.as_deref().is_some_and(|id| !valid_library_id(id)) {
            return Err(ControlError::InvalidRequest);
        }
        Ok(Self { server, library })
    }
    pub fn server(&self) -> &MediaServer {
        &self.server
    }
    pub fn library(&self) -> Option<&str> {
        self.library.as_deref()
    }
}
pub struct BindingPage {
    items: Vec<BoundLibrary>,
    next: Option<MediaServerId>,
}
impl BindingPage {
    pub fn items(&self) -> &[BoundLibrary] {
        &self.items
    }
    pub fn next(&self) -> Option<MediaServerId> {
        self.next
    }
    pub fn new(
        items: Vec<BoundLibrary>,
        next: Option<MediaServerId>,
    ) -> Result<Self, RegistryError> {
        if items.len() > 100
            || items
                .windows(2)
                .any(|pair| pair[0].server.id().as_uuid() >= pair[1].server.id().as_uuid())
            || next.is_some_and(|next| {
                items
                    .last()
                    .is_some_and(|last| last.server.id().as_uuid() > next.as_uuid())
            })
        {
            return Err(RegistryError);
        }
        Ok(Self { items, next })
    }
}
#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("media registry unavailable")]
pub struct RegistryError;
#[async_trait]
pub trait MediaRegistry: Send + Sync {
    async fn bindings(
        &self,
        task: TaskId,
        after: Option<MediaServerId>,
    ) -> Result<BindingPage, RegistryError>;
    async fn current(&self, task: TaskId, binding: &BoundLibrary) -> Result<bool, RegistryError>;
    async fn refreshed(
        &self,
        task: TaskId,
        server: MediaServerId,
        before: OffsetDateTime,
    ) -> Result<(), RegistryError>;
}
#[derive(Debug, Default)]
pub struct RefreshReport {
    pub requested: u64,
    pub failed: u64,
    pub skipped: u64,
    pub receipt_failed: u64,
}
pub struct LibraryRefresh {
    registry: Arc<dyn MediaRegistry>,
    control: Arc<dyn MediaControl>,
}
impl LibraryRefresh {
    pub fn new(registry: Arc<dyn MediaRegistry>, control: Arc<dyn MediaControl>) -> Self {
        Self { registry, control }
    }
    pub async fn refresh(&self, task: TaskId) -> Result<RefreshReport, RegistryError> {
        let mut after = None;
        let mut report = RefreshReport::default();
        loop {
            let page = self.registry.bindings(task, after).await?;
            if page.next.is_some_and(|next| {
                after.is_some_and(|after: MediaServerId| next.as_uuid() <= after.as_uuid())
            }) || page.items.iter().any(|binding| {
                after.is_some_and(|after| binding.server.id().as_uuid() <= after.as_uuid())
            }) {
                return Err(RegistryError);
            }
            for binding in page.items {
                let server = binding.server();
                let permit = match self.control.admit(server.id()).await {
                    Ok(permit) => permit,
                    Err(_) => {
                        report.failed += 1;
                        continue;
                    }
                };
                // Waiting for media admission may outlive a reconfiguration.
                match self.registry.current(task, &binding).await {
                    Ok(true) => {}
                    Ok(false) => {
                        report.skipped += 1;
                        continue;
                    }
                    Err(_) => {
                        report.failed += 1;
                        continue;
                    }
                }
                let mut library = binding.library();
                if server.server_kind() == ServerKind::Jellyfin && library.is_some() {
                    let query = VideoQuery::new(library, 0, 1).map_err(|_| RegistryError)?;
                    if self
                        .control
                        .videos(&permit, server, &query)
                        .await
                        .is_ok_and(|page| page.is_known_empty())
                    {
                        library = None;
                    }
                    // Discovery can outlive a disable, unbind or credential change.
                    match self.registry.current(task, &binding).await {
                        Ok(true) => {}
                        Ok(false) => {
                            report.skipped += 1;
                            continue;
                        }
                        Err(_) => {
                            report.failed += 1;
                            continue;
                        }
                    }
                }
                let result = self.control.refresh(&permit, server, library).await;
                drop(permit);
                vane_core::metrics::refresh(
                    server.server_kind().as_str(),
                    if result.is_ok() { "ok" } else { "error" },
                );
                match result {
                    Ok(before) => {
                        report.requested += 1;
                        if self
                            .registry
                            .refreshed(task, server.id(), before)
                            .await
                            .is_err()
                        {
                            report.receipt_failed += 1;
                            tracing::warn!(server=%server.id(),"media refresh receipt could not be saved");
                        }
                    }
                    Err(error) => {
                        report.failed += 1;
                        tracing::warn!(server=%server.id(),%error,"media refresh failed");
                    }
                }
            }
            match page.next {
                Some(next) => after = Some(next),
                None => return Ok(report),
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::{MediaServerParams, control::MediaPermit, metadata::Page};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use vane_core::{entity::UpstreamUrl, secret::SecretString};
    struct Registry {
        bindings: Vec<BoundLibrary>,
        pages: AtomicUsize,
        receipts: AtomicUsize,
    }
    #[async_trait]
    impl MediaRegistry for Registry {
        async fn bindings(
            &self,
            _: TaskId,
            after: Option<MediaServerId>,
        ) -> Result<BindingPage, RegistryError> {
            self.pages.fetch_add(1, Ordering::SeqCst);
            let remaining: Vec<_> = self
                .bindings
                .iter()
                .filter(|b| after.is_none_or(|id| b.server().id().as_uuid() > id.as_uuid()))
                .collect();
            let items: Vec<_> = remaining.iter().take(100).map(|b| (*b).clone()).collect();
            let next = if remaining.len() > 100 {
                items.last().map(|b| b.server().id())
            } else {
                None
            };
            BindingPage::new(items, next)
        }
        async fn current(&self, _: TaskId, _: &BoundLibrary) -> Result<bool, RegistryError> {
            Ok(true)
        }
        async fn refreshed(
            &self,
            _: TaskId,
            _: MediaServerId,
            _: OffsetDateTime,
        ) -> Result<(), RegistryError> {
            self.receipts.fetch_add(1, Ordering::SeqCst);
            Err(RegistryError)
        }
    }
    struct Control {
        owner: Arc<()>,
        requested: AtomicUsize,
    }
    #[async_trait]
    impl MediaControl for Control {
        async fn admit(&self, server: MediaServerId) -> Result<MediaPermit, ControlError> {
            Ok(MediaPermit::new(server, &self.owner, ()))
        }
        async fn videos(
            &self,
            _: &MediaPermit,
            _: &MediaServer,
            _: &VideoQuery,
        ) -> Result<Page, ControlError> {
            Err(ControlError::Protocol)
        }
        async fn item(
            &self,
            _: &MediaPermit,
            _: &MediaServer,
            _: &str,
        ) -> Result<Page, ControlError> {
            Err(ControlError::Protocol)
        }
        async fn probe(
            &self,
            _: &MediaPermit,
            _: &MediaServer,
            _: &str,
            _: &str,
        ) -> Result<(), ControlError> {
            Err(ControlError::InvalidRequest)
        }
        async fn refresh(
            &self,
            _: &MediaPermit,
            _: &MediaServer,
            _: Option<&str>,
        ) -> Result<OffsetDateTime, ControlError> {
            self.requested.fetch_add(1, Ordering::SeqCst);
            Ok(OffsetDateTime::now_utc())
        }
    }
    fn binding() -> BoundLibrary {
        BoundLibrary::new(
            MediaServer::rehydrate(MediaServerParams {
                id: MediaServerId::generate(),
                name: "media".into(),
                server_kind: ServerKind::Emby,
                upstream_url: UpstreamUrl::new("http://offline.invalid").unwrap(),
                api_key: SecretString::new("key"),
                route_host: Some("media.test".into()),
                resolver_host: None,
                resolver_allow_cidrs: vec![],
                listen_port: None,
                path_prefix_map: vec![],
                enabled: true,
            })
            .unwrap(),
            Some("42".into()),
        )
        .unwrap()
    }
    #[test]
    fn binding_pages_reject_duplicates_bad_order_and_excessive_size() {
        let mut bindings: Vec<_> = (0..101).map(|_| binding()).collect();
        bindings.sort_by_key(|b| b.server().id().as_uuid());
        assert!(BindingPage::new(bindings.clone(), None).is_err());
        assert!(BindingPage::new(vec![bindings[0].clone(), bindings[0].clone()], None).is_err());
        assert!(BindingPage::new(vec![bindings[1].clone(), bindings[0].clone()], None).is_err());
        assert!(
            BindingPage::new(vec![bindings[1].clone()], Some(bindings[0].server().id())).is_err()
        );
        assert!(BoundLibrary::new(bindings[0].server().clone(), Some("../bad".into())).is_err());
    }
    #[tokio::test]
    async fn refresh_pages_every_binding_without_replaying_failed_receipts() {
        let mut bindings: Vec<_> = (0..205).map(|_| binding()).collect();
        bindings.sort_by_key(|b| b.server().id().as_uuid());
        let registry = Arc::new(Registry {
            bindings,
            pages: AtomicUsize::new(0),
            receipts: AtomicUsize::new(0),
        });
        let control = Arc::new(Control {
            owner: Arc::new(()),
            requested: AtomicUsize::new(0),
        });
        let service = LibraryRefresh::new(registry.clone(), control.clone());
        let report = service.refresh(TaskId::generate()).await.unwrap();
        assert_eq!(
            (report.requested, report.failed, report.receipt_failed),
            (205, 0, 205)
        );
        assert_eq!(registry.pages.load(Ordering::SeqCst), 3);
        assert_eq!(registry.receipts.load(Ordering::SeqCst), 205);
        assert_eq!(control.requested.load(Ordering::SeqCst), 205);
    }
}
