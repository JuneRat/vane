//! Durable refresh use case. Only the store commits dispatch and retry facts;
//! an accepted POST is never replayed because its prewarm receipt failed.
use super::{BoundLibrary, MediaRegistry, RegistryError};
use crate::{
    ServerKind,
    control::{ControlError, MediaControl, VideoQuery},
};
use async_trait::async_trait;
use time::OffsetDateTime;
use uuid::Uuid;
use vane_core::ids::TaskId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RefreshId(Uuid);
impl RefreshId {
    pub fn new(id: Uuid) -> Result<Self, RegistryError> {
        if id.is_nil() {
            return Err(RegistryError);
        }
        Ok(Self(id))
    }
    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::{MediaServer, control::MediaPermit, metadata::Page};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    };
    use vane_core::{entity::UpstreamUrl, ids::MediaServerId, secret::SecretString};
    struct Fixture {
        work: RefreshWork,
        phase: AtomicUsize,
        start: AtomicBool,
        fail_settle: bool,
        fail_receipt: bool,
        code: AtomicUsize,
        posts: AtomicUsize,
        owner: Arc<()>,
    }
    impl Fixture {
        fn new(fail_settle: bool, fail_receipt: bool) -> Self {
            let server = MediaServer::register(
                "fixture",
                ServerKind::Emby,
                UpstreamUrl::new("http://127.0.0.1:1").unwrap(),
                SecretString::new("fixture-key"),
                Some("fixture.test"),
                None,
                vec![],
            )
            .unwrap();
            Self {
                work: RefreshWork::new(
                    RefreshId::new(Uuid::from_u128(1)).unwrap(),
                    Uuid::from_u128(2),
                    TaskId::generate(),
                    BoundLibrary::new(server, Some("42".into())).unwrap(),
                )
                .unwrap(),
                phase: AtomicUsize::new(0),
                start: AtomicBool::new(true),
                fail_settle,
                fail_receipt,
                code: AtomicUsize::new(204),
                posts: AtomicUsize::new(0),
                owner: Arc::new(()),
            }
        }
    }
    #[async_trait]
    impl RefreshWorkStore for Fixture {
        async fn candidates(
            &self,
            _: usize,
            _: &[RefreshId],
        ) -> Result<Vec<RefreshId>, RegistryError> {
            Ok(vec![self.work.id()])
        }
        async fn load(&self, _: RefreshId) -> Result<Option<RefreshWork>, RegistryError> {
            Ok((self.phase.load(SeqCst) == 0).then(|| self.work.clone()))
        }
        async fn start(&self, _: &RefreshWork) -> Result<bool, RegistryError> {
            if !self.start.load(SeqCst) {
                return Ok(false);
            }
            Ok(self.phase.compare_exchange(0, 1, SeqCst, SeqCst).is_ok())
        }
        async fn defer(&self, _: &RefreshWork) -> Result<(), RegistryError> {
            Ok(())
        }
        async fn settle(
            &self,
            _: &RefreshWork,
            outcome: RefreshOutcome,
        ) -> Result<bool, RegistryError> {
            if self.fail_settle {
                return Err(RegistryError);
            }
            self.phase.store(
                if matches!(outcome, RefreshOutcome::Retry) {
                    0
                } else {
                    2
                },
                SeqCst,
            );
            Ok(true)
        }
    }
    #[async_trait]
    impl MediaRegistry for Fixture {
        async fn bindings(
            &self,
            _: TaskId,
            _: Option<MediaServerId>,
        ) -> Result<super::super::BindingPage, RegistryError> {
            super::super::BindingPage::new(vec![], None)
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
            if self.fail_receipt {
                Err(RegistryError)
            } else {
                Ok(())
            }
        }
    }
    #[async_trait]
    impl MediaControl for Fixture {
        async fn admit(&self, id: MediaServerId) -> Result<MediaPermit, ControlError> {
            Ok(MediaPermit::new(id, &self.owner, ()))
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
            Err(ControlError::Protocol)
        }
        async fn refresh(
            &self,
            _: &MediaPermit,
            _: &MediaServer,
            _: Option<&str>,
        ) -> Result<OffsetDateTime, ControlError> {
            assert_eq!(
                self.phase.load(SeqCst),
                1,
                "sending fact must commit before HTTP"
            );
            self.posts.fetch_add(1, SeqCst);
            let code = self.code.load(SeqCst) as u16;
            if code == 204 {
                Ok(OffsetDateTime::now_utc())
            } else {
                Err(ControlError::Http(code))
            }
        }
    }
    #[test]
    fn refresh_identity_and_retry_classification_are_checked() {
        assert!(RefreshId::new(Uuid::nil()).is_err());
        for code in [408, 429, 500, 503, 599] {
            assert!(matches!(
                RefreshOutcome::from_error(&ControlError::Http(code)),
                RefreshOutcome::Retry
            ));
        }
        for code in [301, 400, 401, 403, 404] {
            assert!(matches!(
                RefreshOutcome::from_error(&ControlError::Http(code)),
                RefreshOutcome::Rejected
            ));
        }
        assert!(matches!(
            RefreshOutcome::from_error(&ControlError::Transport),
            RefreshOutcome::Retry
        ));
        assert!(matches!(
            RefreshOutcome::from_error(&ControlError::Protocol),
            RefreshOutcome::Rejected
        ));
    }
    #[tokio::test]
    async fn accepted_posts_are_not_replayed_after_either_storage_failure() {
        for (settle, receipt) in [(true, false), (false, true)] {
            let fx = Fixture::new(settle, receipt);
            let service = DurableRefresh::new(&fx, &fx, &fx);
            assert_eq!(service.step(fx.work.id()).await.is_err(), settle);
            service.step(fx.work.id()).await.unwrap();
            assert_eq!(fx.posts.load(SeqCst), 1);
        }
    }
    #[tokio::test]
    async fn retryable_failure_can_progress_but_a_failed_start_sends_nothing() {
        let fx = Fixture::new(false, false);
        let service = DurableRefresh::new(&fx, &fx, &fx);
        fx.start.store(false, SeqCst);
        service.step(fx.work.id()).await.unwrap();
        assert_eq!(fx.posts.load(SeqCst), 0);
        fx.start.store(true, SeqCst);
        fx.code.store(503, SeqCst);
        service.step(fx.work.id()).await.unwrap();
        assert_eq!(fx.phase.load(SeqCst), 0);
        fx.code.store(204, SeqCst);
        service.step(fx.work.id()).await.unwrap();
        service.step(fx.work.id()).await.unwrap();
        assert_eq!(fx.posts.load(SeqCst), 2);
    }
}

#[derive(Clone)]
pub struct RefreshWork {
    id: RefreshId,
    generation: Uuid,
    task: TaskId,
    binding: BoundLibrary,
}
impl RefreshWork {
    pub fn new(
        id: RefreshId,
        generation: Uuid,
        task: TaskId,
        binding: BoundLibrary,
    ) -> Result<Self, RegistryError> {
        if generation.is_nil()
            || task.as_uuid().is_nil()
            || binding.server().id().as_uuid().is_nil()
        {
            return Err(RegistryError);
        }
        Ok(Self {
            id,
            generation,
            task,
            binding,
        })
    }
    pub fn id(&self) -> RefreshId {
        self.id
    }
    pub fn generation(&self) -> Uuid {
        self.generation
    }
    pub fn task(&self) -> TaskId {
        self.task
    }
    pub fn binding(&self) -> &BoundLibrary {
        &self.binding
    }
}

#[derive(Debug, Clone, Copy)]
pub enum RefreshOutcome {
    Accepted(OffsetDateTime),
    Retry,
    Rejected,
}
impl RefreshOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Accepted(_) => super::status::RefreshState::Accepted,
            Self::Retry => super::status::RefreshState::Retry,
            Self::Rejected => super::status::RefreshState::Rejected,
        }
        .as_str()
    }
    pub fn from_error(error: &ControlError) -> Self {
        match error {
            ControlError::Transport | ControlError::Http(408 | 429 | 500..=599) => Self::Retry,
            _ => Self::Rejected,
        }
    }
}

#[async_trait]
pub trait RefreshWorkStore: Send + Sync {
    async fn candidates(
        &self,
        limit: usize,
        excluded: &[RefreshId],
    ) -> Result<Vec<RefreshId>, RegistryError>;
    /// Settle an abandoned dispatch conservatively, then load current due work.
    async fn load(&self, id: RefreshId) -> Result<Option<RefreshWork>, RegistryError>;
    /// Recheck binding and generation, and commit the sending marker before POST.
    async fn start(&self, work: &RefreshWork) -> Result<bool, RegistryError>;
    async fn defer(&self, work: &RefreshWork) -> Result<(), RegistryError>;
    async fn settle(
        &self,
        work: &RefreshWork,
        outcome: RefreshOutcome,
    ) -> Result<bool, RegistryError>;
}

pub struct DurableRefresh<'a> {
    store: &'a dyn RefreshWorkStore,
    registry: &'a dyn MediaRegistry,
    control: &'a dyn MediaControl,
}
impl<'a> DurableRefresh<'a> {
    pub fn new(
        store: &'a dyn RefreshWorkStore,
        registry: &'a dyn MediaRegistry,
        control: &'a dyn MediaControl,
    ) -> Self {
        Self {
            store,
            registry,
            control,
        }
    }
    pub async fn step(&self, id: RefreshId) -> Result<(), RegistryError> {
        let Some(work) = self.store.load(id).await? else {
            return Ok(());
        };
        let binding = work.binding();
        let server = binding.server();
        let permit = match self.control.admit(server.id()).await {
            Ok(permit) => permit,
            Err(_) => return self.store.defer(&work).await,
        };
        if !self.registry.current(work.task(), binding).await? {
            return Ok(());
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
        }
        if !self.registry.current(work.task(), binding).await? || !self.store.start(&work).await? {
            return Ok(());
        }
        let result = self.control.refresh(&permit, server, library).await;
        drop(permit);
        vane_core::metrics::refresh(
            server.server_kind().as_str(),
            if result.is_ok() { "ok" } else { "error" },
        );
        let outcome = match result {
            Ok(before) => RefreshOutcome::Accepted(before),
            Err(ref error) => RefreshOutcome::from_error(error),
        };
        // A storage error leaves the committed sending marker. Recovery settles
        // it as unknown; it cannot turn a possibly accepted POST into a retry.
        if !self.store.settle(&work, outcome).await? {
            return Ok(());
        }
        match outcome {
            RefreshOutcome::Accepted(_) => {
                tracing::info!(task=%work.task(),server=%server.id(),"library refresh requested")
            }
            RefreshOutcome::Retry => {
                tracing::warn!(task=%work.task(),server=%server.id(),"library refresh failed")
            }
            RefreshOutcome::Rejected => {
                tracing::warn!(task=%work.task(),server=%server.id(),"library refresh refused")
            }
        }
        if let RefreshOutcome::Accepted(before) = outcome
            && self
                .registry
                .refreshed(work.task(), server.id(), before)
                .await
                .is_err()
        {
            tracing::warn!(server=%server.id(), "media refresh receipt could not be saved");
        }
        Ok(())
    }
}
