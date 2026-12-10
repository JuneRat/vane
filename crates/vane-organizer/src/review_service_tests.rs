use super::*;
use crate::{
    ReviewExecution, ReviewObserver, ReviewObserverError, ReviewOptions, ReviewService,
    ReviewServiceError, ReviewStore, ReviewStoreError,
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};

struct Store {
    execution: ReviewExecution,
    closed: Mutex<Option<ExecutionDisposition>>,
    changed: AtomicBool,
    writes: AtomicUsize,
}
#[async_trait::async_trait]
impl ReviewStore for Store {
    async fn load(&self, _: uuid::Uuid) -> Result<Option<ReviewExecution>, ReviewStoreError> {
        Ok(Some(self.execution.clone()))
    }
    async fn closed(
        &self,
        _: uuid::Uuid,
    ) -> Result<Option<ExecutionDisposition>, ReviewStoreError> {
        Ok(self.closed.lock().unwrap().clone())
    }
    async fn close(
        &self,
        _: uuid::Uuid,
        e: &ReviewExecution,
        r: &ExecutionReview,
    ) -> Result<ExecutionDisposition, ReviewStoreError> {
        if self.changed.load(SeqCst) {
            return Err(ReviewStoreError::Changed);
        }
        let closed = ExecutionDisposition::abandon_reviewed(
            e.journal(),
            e.environment(),
            e.revision(),
            &r.snapshot().journal_hash,
            r,
        )
        .unwrap();
        *self.closed.lock().unwrap() = Some(closed.clone());
        self.writes.fetch_add(1, SeqCst);
        Ok(closed)
    }
}
struct Observer {
    world: Mutex<ExecutionWorld>,
    calls: AtomicUsize,
    current: AtomicUsize,
    change_at: AtomicUsize,
    fail: AtomicBool,
}
#[async_trait::async_trait]
impl ReviewObserver for Observer {
    async fn current(&self, _: &ReviewExecution) -> Result<bool, ReviewObserverError> {
        Ok(self.current.fetch_add(1, SeqCst) != self.change_at.load(SeqCst))
    }
    async fn observe(
        &self,
        _: &ReviewExecution,
        _: &crate::ReviewSubject,
    ) -> Result<ObservedWorld, ReviewObserverError> {
        self.calls.fetch_add(1, SeqCst);
        if self.fail.load(SeqCst) {
            return Err(ReviewObserverError);
        }
        let at = OffsetDateTime::UNIX_EPOCH;
        Ok(ObservedWorld::new(self.world.lock().unwrap().clone(), at, at).unwrap())
    }
}
fn fixture_service() -> (Store, Observer) {
    let (plan, mut j, world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    j.dispatch().unwrap();
    (
        Store {
            execution: ReviewExecution::new(plan, j, Environment::Open115, 4).unwrap(),
            closed: Mutex::new(None),
            changed: AtomicBool::new(false),
            writes: AtomicUsize::new(0),
        },
        Observer {
            world: Mutex::new(world),
            calls: AtomicUsize::new(0),
            current: AtomicUsize::new(0),
            change_at: AtomicUsize::new(usize::MAX),
            fail: AtomicBool::new(false),
        },
    )
}

#[tokio::test]
async fn contents_service_rechecks_members_and_binding_before_close_and_replays_without_reads() {
    for receipt in [false, true] {
        let (mut store, observer) = fixture_service();
        let plan = store.execution.plan().clone();
        let mut j = store.execution.journal().clone();
        if receipt {
            j.receipt(Some("900".into())).unwrap();
        }
        let directory = (!receipt).then_some("900");
        let hash = j.hash().unwrap();
        let id = uuid::Uuid::parse_str(&j.snapshot().execution_id).unwrap();
        let mut world = ExecutionReview::scan_subject(&j, directory)
            .unwrap()
            .expected(true)
            .unwrap();
        world.get_mut("100").unwrap().parent_id = "900".into();
        store.execution = ReviewExecution::new(plan, j, Environment::Open115, 4).unwrap();
        *observer.world.lock().unwrap() = world.clone();
        let service = ReviewService::new(&store, &observer);
        let options = ReviewOptions {
            mode: ReviewMode::CurrentDirectoryContents,
            directory,
        };
        let review = service.preview(id, 4, &hash, options).await.unwrap();
        world.get_mut("100").unwrap().mtime = Some("2026-12-10T00:00:00Z".into());
        *observer.world.lock().unwrap() = world;
        assert!(matches!(
            service
                .close(id, 4, &hash, &review.hash().unwrap(), options)
                .await,
            Err(ReviewServiceError::ObservationChanged)
        ));
        let current = service.preview(id, 4, &hash, options).await.unwrap();
        observer
            .change_at
            .store(observer.current.load(SeqCst) + 1, SeqCst);
        assert!(
            service
                .close(id, 4, &hash, &current.hash().unwrap(), options)
                .await
                .is_err()
        );
        observer.change_at.store(usize::MAX, SeqCst);
        store.changed.store(true, SeqCst);
        assert!(
            service
                .close(id, 4, &hash, &current.hash().unwrap(), options)
                .await
                .is_err()
        );
        assert_eq!(store.writes.load(SeqCst), 0);
        store.changed.store(false, SeqCst);
        let closed = service
            .close(id, 4, &hash, &current.hash().unwrap(), options)
            .await
            .unwrap();
        let calls = observer.calls.load(SeqCst);
        observer.fail.store(true, SeqCst);
        assert_eq!(
            service
                .close(id, 4, &hash, &current.hash().unwrap(), options)
                .await
                .unwrap(),
            closed
        );
        assert!(matches!(
            service
                .close(
                    id,
                    4,
                    &hash,
                    &current.hash().unwrap(),
                    ReviewOptions {
                        mode: ReviewMode::CurrentDirectory,
                        directory
                    }
                )
                .await,
            Err(ReviewServiceError::Disposed)
        ));
        assert_eq!(observer.calls.load(SeqCst), calls);
        assert_eq!(store.writes.load(SeqCst), 1);
    }
}

#[tokio::test]
async fn review_service_reobserves_before_close_and_retries_closed_receipt_without_reads() {
    let (store, observer) = fixture_service();
    let service = ReviewService::new(&store, &observer);
    let id = uuid::Uuid::parse_str(&store.execution.journal().snapshot().execution_id).unwrap();
    let hash = store.execution.journal().hash().unwrap();
    let preview = service.preview(id, 4, &hash, None.into()).await.unwrap();
    assert_eq!(store.writes.load(SeqCst), 0);
    let confirmed = preview.hash().unwrap();
    let closed = service
        .close(id, 4, &hash, &confirmed, None.into())
        .await
        .unwrap();
    observer.fail.store(true, SeqCst);
    assert_eq!(
        service
            .close(id, 4, &hash, &confirmed, None.into())
            .await
            .unwrap(),
        closed
    );
    assert_eq!(observer.calls.load(SeqCst), 2);
    assert_eq!(store.writes.load(SeqCst), 1);
    assert!(matches!(
        service
            .close(id, 4, &hash, &"0".repeat(64), None.into())
            .await,
        Err(ReviewServiceError::Disposed)
    ));
    assert!(matches!(
        service.preview(id, 4, &hash, None.into()).await,
        Err(ReviewServiceError::Disposed)
    ));
}

#[tokio::test]
async fn review_service_rejects_stale_revision_incomplete_observation_and_binding_changes() {
    for mode in 0..5 {
        let (store, observer) = fixture_service();
        let service = ReviewService::new(&store, &observer);
        let id = uuid::Uuid::parse_str(&store.execution.journal().snapshot().execution_id).unwrap();
        let hash = store.execution.journal().hash().unwrap();
        let preview = service.preview(id, 4, &hash, None.into()).await.unwrap();
        match mode {
            0 => observer.fail.store(true, SeqCst),
            1 => observer
                .change_at
                .store(observer.current.load(SeqCst), SeqCst),
            2 => observer
                .change_at
                .store(observer.current.load(SeqCst) + 1, SeqCst),
            3 => store.changed.store(true, SeqCst),
            _ => {
                observer.world.lock().unwrap().clear();
            }
        }
        assert!(
            service
                .close(id, 4, &hash, &preview.hash().unwrap(), None.into())
                .await
                .is_err()
        );
        assert!(service.preview(id, 5, &hash, None.into()).await.is_err());
        assert_eq!(store.writes.load(SeqCst), 0);
    }
}

#[tokio::test]
async fn review_service_rejects_a_different_valid_layout_after_confirmation() {
    let (plan, mut j, mut world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    step(&mut j, &mut world, "900");
    j.dispatch().unwrap();
    let after = j.expected(true).unwrap();
    let (mut store, observer) = fixture_service();
    store.execution = ReviewExecution::new(plan, j, Environment::Open115, 4).unwrap();
    *observer.world.lock().unwrap() = world;
    let service = ReviewService::new(&store, &observer);
    let id = uuid::Uuid::parse_str(&store.execution.journal().snapshot().execution_id).unwrap();
    let hash = store.execution.journal().hash().unwrap();
    let before = service.preview(id, 4, &hash, None.into()).await.unwrap();
    *observer.world.lock().unwrap() = after;
    assert!(matches!(
        service
            .close(id, 4, &hash, &before.hash().unwrap(), None.into())
            .await,
        Err(ReviewServiceError::ObservationChanged)
    ));
    assert_eq!(store.writes.load(SeqCst), 0);
}

#[tokio::test]
async fn current_location_service_binds_mode_rechecks_changes_and_replays_without_reads() {
    let (plan, mut j, mut world) = fixture(&["旅行-old.mp4"]);
    j.start(&world).unwrap();
    step(&mut j, &mut world, "900");
    j.dispatch().unwrap();
    let (mut store, observer) = fixture_service();
    store.execution = ReviewExecution::new(plan, j, Environment::Open115, 4).unwrap();
    *observer.world.lock().unwrap() = world;
    let service = ReviewService::new(&store, &observer);
    let id = uuid::Uuid::parse_str(&store.execution.journal().snapshot().execution_id).unwrap();
    let hash = store.execution.journal().hash().unwrap();
    let options = ReviewOptions {
        mode: ReviewMode::CurrentLocation,
        directory: None,
    };
    let planned = service.preview(id, 4, &hash, None.into()).await.unwrap();
    assert!(matches!(
        service
            .close(id, 4, &hash, &planned.hash().unwrap(), options)
            .await,
        Err(ReviewServiceError::ObservationChanged)
    ));
    let current = service.preview(id, 4, &hash, options).await.unwrap();
    assert!(matches!(
        service
            .close(id, 4, &hash, &current.hash().unwrap(), None.into())
            .await,
        Err(ReviewServiceError::ObservationChanged)
    ));
    observer.world.lock().unwrap().get_mut("100").unwrap().name = "当前位置.mp4".into();
    assert!(matches!(
        service
            .close(id, 4, &hash, &current.hash().unwrap(), options)
            .await,
        Err(ReviewServiceError::ObservationChanged)
    ));
    let current = service.preview(id, 4, &hash, options).await.unwrap();
    for fence in 0..4 {
        match fence {
            0 => observer.fail.store(true, SeqCst),
            1 => observer
                .change_at
                .store(observer.current.load(SeqCst), SeqCst),
            2 => observer
                .change_at
                .store(observer.current.load(SeqCst) + 1, SeqCst),
            _ => store.changed.store(true, SeqCst),
        }
        assert!(
            service
                .close(id, 4, &hash, &current.hash().unwrap(), options)
                .await
                .is_err()
        );
        observer.fail.store(false, SeqCst);
        observer.change_at.store(usize::MAX, SeqCst);
        store.changed.store(false, SeqCst);
        assert_eq!(store.writes.load(SeqCst), 0);
    }
    let closed = service
        .close(id, 4, &hash, &current.hash().unwrap(), options)
        .await
        .unwrap();
    observer.fail.store(true, SeqCst);
    let calls = observer.calls.load(SeqCst);
    assert_eq!(
        service
            .close(id, 4, &hash, &current.hash().unwrap(), options)
            .await
            .unwrap(),
        closed
    );
    assert!(matches!(
        service
            .close(id, 4, &hash, &current.hash().unwrap(), None.into())
            .await,
        Err(ReviewServiceError::Disposed)
    ));
    assert_eq!(observer.calls.load(SeqCst), calls);
    assert_eq!(store.writes.load(SeqCst), 1);
}

#[tokio::test]
async fn current_directory_service_rechecks_name_binding_and_replays_only_the_same_identity() {
    for mode in [
        ReviewMode::CurrentDirectory,
        ReviewMode::CurrentDirectoryLocation,
    ] {
        for receipt in [false, true] {
            let (mut store, observer) = fixture_service();
            let plan = store.execution.plan().clone();
            let mut j = store.execution.journal().clone();
            if receipt {
                j.receipt(Some("900".into())).unwrap();
            }
            let directory = (!receipt).then_some("900");
            let original = j.snapshot().clone();
            let hash = j.hash().unwrap();
            let id = uuid::Uuid::parse_str(&original.execution_id).unwrap();
            let mut world = ExecutionReview::scan_subject(&j, directory)
                .unwrap()
                .expected(true)
                .unwrap();
            store.execution = ReviewExecution::new(plan, j, Environment::Open115, 4).unwrap();
            *observer.world.lock().unwrap() = world.clone();
            let service = ReviewService::new(&store, &observer);
            let options = ReviewOptions { mode, directory };
            let planned = service
                .preview(id, 4, &hash, directory.into())
                .await
                .unwrap();
            assert!(
                service
                    .close(id, 4, &hash, &planned.hash().unwrap(), options)
                    .await
                    .is_err()
            );
            let reviewed = service.preview(id, 4, &hash, options).await.unwrap();
            world.get_mut("900").unwrap().name = "新核验的目录名".into();
            if mode == ReviewMode::CurrentDirectoryLocation {
                world.get_mut("900").unwrap().parent_id = "10".into();
            }
            *observer.world.lock().unwrap() = world;
            assert!(matches!(
                service
                    .close(id, 4, &hash, &reviewed.hash().unwrap(), options)
                    .await,
                Err(ReviewServiceError::ObservationChanged)
            ));
            let fresh = service.preview(id, 4, &hash, options).await.unwrap();
            for fence in 0..4 {
                match fence {
                    0 => observer.fail.store(true, SeqCst),
                    1 => observer
                        .change_at
                        .store(observer.current.load(SeqCst), SeqCst),
                    2 => observer
                        .change_at
                        .store(observer.current.load(SeqCst) + 1, SeqCst),
                    _ => store.changed.store(true, SeqCst),
                }
                assert!(
                    service
                        .close(id, 4, &hash, &fresh.hash().unwrap(), options)
                        .await
                        .is_err()
                );
                observer.fail.store(false, SeqCst);
                observer.change_at.store(usize::MAX, SeqCst);
                store.changed.store(false, SeqCst);
                assert_eq!(store.writes.load(SeqCst), 0);
            }
            let closed = service
                .close(id, 4, &hash, &fresh.hash().unwrap(), options)
                .await
                .unwrap();
            let calls = observer.calls.load(SeqCst);
            observer.fail.store(true, SeqCst);
            assert_eq!(
                service
                    .close(id, 4, &hash, &fresh.hash().unwrap(), options)
                    .await
                    .unwrap(),
                closed
            );
            assert!(matches!(
                service
                    .close(id, 4, &hash, &fresh.hash().unwrap(), directory.into())
                    .await,
                Err(ReviewServiceError::Disposed)
            ));
            assert!(matches!(
                service
                    .close(
                        id,
                        4,
                        &hash,
                        &fresh.hash().unwrap(),
                        ReviewOptions {
                            mode,
                            directory: Some("901")
                        }
                    )
                    .await,
                Err(ReviewServiceError::Disposed)
            ));
            assert_eq!(observer.calls.load(SeqCst), calls);
            assert_eq!(store.writes.load(SeqCst), 1);
            assert_eq!(store.execution.journal().snapshot(), &original);
        }
    }
}
