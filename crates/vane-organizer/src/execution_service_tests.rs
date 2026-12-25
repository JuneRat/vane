use super::*;
use crate::{
    ExecutionFact, InputEntry, NamingInput, OrganizerEngine, OrganizerRuleConfig, PlanBinding,
    RenameOperation, RenamePipeline, RenameStep,
};
use std::{collections::VecDeque, sync::Mutex};

#[derive(Debug, thiserror::Error)]
#[error("offline checkpoint failed")]
struct StoreFailure;
#[derive(Clone, Copy)]
enum Behavior {
    Receipt,
    CrashAfterEffect,
    CancelBeforeSend,
    RateLimited,
}
struct Memory {
    journal: ExecutionJournal,
    revision: i64,
    world: ExecutionWorld,
    writes: Vec<ExecutionCommand>,
    checkpoints: usize,
    observations: usize,
    fail_checkpoint: Option<usize>,
    fail_observation: Option<usize>,
    cancelled: bool,
    behavior: VecDeque<Behavior>,
}
struct Harness {
    plan: OrganizerPlan,
    state: Mutex<Memory>,
    dispatched: tokio::sync::Notify,
}
impl Harness {
    fn new() -> Self {
        let config = OrganizerRuleConfig {
            folder_pipeline: RenamePipeline {
                input: NamingInput::VideoStem,
                steps: vec![RenameStep {
                    name: "rename".into(),
                    enabled: true,
                    operation: RenameOperation::Replace {
                        pattern: "-old$".into(),
                        replacement: "".into(),
                        replace_all: true,
                        require_match: false,
                    },
                }],
            },
            filename_pipeline: RenamePipeline {
                input: NamingInput::FolderName,
                steps: vec![],
            },
            ..Default::default()
        };
        let inputs = vec![InputEntry {
            file_id: "100".into(),
            parent_id: "10".into(),
            name: "Movie-old.mp4".into(),
            relative_path: "Movie-old.mp4".into(),
            is_dir: false,
            size_bytes: "104857600".into(),
            sha1: Some("a".repeat(40)),
            mtime: None,
        }];
        let world = inputs
            .iter()
            .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
            .collect();
        let plan = OrganizerEngine::new(config)
            .unwrap()
            .plan(
                inputs,
                vec![],
                Some(PlanBinding {
                    manual_source_path: None,
                    manual_target_path: None,
                    rule_id: Uuid::now_v7().to_string(),
                    rule_hash: "a".repeat(64),
                    account_id: Uuid::now_v7().to_string(),
                    source_dir_id: "10".into(),
                    target_dir_id: "20".into(),
                    trash_dir_id: None,
                }),
            )
            .unwrap();
        let selected = plan.items().iter().map(|i| i.item_id().into()).collect();
        let journal = ExecutionJournal::new(
            Uuid::now_v7().to_string(),
            Uuid::now_v7().to_string(),
            &plan,
            selected,
            world,
        )
        .unwrap();
        let world = journal.expected(false).unwrap();
        Self {
            plan,
            state: Mutex::new(Memory {
                journal,
                revision: 0,
                world,
                writes: vec![],
                checkpoints: 0,
                observations: 0,
                fail_checkpoint: None,
                fail_observation: None,
                cancelled: false,
                behavior: VecDeque::new(),
            }),
            dispatched: tokio::sync::Notify::new(),
        }
    }
    fn restore(&self) -> ExecutionRun {
        let m = self.state.lock().unwrap();
        ExecutionRun::new(
            self.plan.clone(),
            m.journal.clone(),
            Environment::Offline,
            m.revision,
        )
        .unwrap()
    }
}
#[async_trait::async_trait]
impl ExecutionStore for Harness {
    type Error = StoreFailure;
    async fn checkpoint(&self, execution: &ExecutionRun) -> Result<i64, Self::Error> {
        let mut m = self.state.lock().unwrap();
        m.checkpoints += 1;
        if m.fail_checkpoint == Some(m.checkpoints) {
            return Err(StoreFailure);
        }
        assert_eq!(execution.revision(), m.revision);
        m.journal.validate_successor(execution.journal()).unwrap();
        m.journal = execution.journal().clone();
        m.revision += 1;
        Ok(m.revision)
    }
    async fn cancelled(&self, _id: Uuid) -> Result<bool, Self::Error> {
        Ok(self.state.lock().unwrap().cancelled)
    }
    async fn admitted(&self, _execution: &ExecutionRun) -> bool {
        true
    }
}
#[async_trait::async_trait]
impl ExecutionObserver for Harness {
    type Context = ();
    async fn observe(
        &self,
        execution: &ExecutionRun,
        scope: ObservationScope,
    ) -> Result<((), ExecutionWorld), ExecutionObservationError> {
        let mut m = self.state.lock().unwrap();
        m.observations += 1;
        if m.fail_observation == Some(m.observations) {
            return Err(ExecutionObservationError::BindingChanged);
        }
        let mut actual = m.world.clone();
        if scope == ObservationScope::Archive {
            let dirs = execution.journal().archive_directories().unwrap();
            actual.retain(|_, f| dirs.contains(&f.parent_id));
        }
        Ok(((), actual))
    }
}
#[async_trait::async_trait]
impl ExecutionWriter<()> for Harness {
    async fn write(
        &self,
        _: &(),
        execution: &ExecutionRun,
        _: &AtomicBool,
    ) -> ExecutionWriteOutcome {
        let (behavior, created_id) = {
            let mut m = self.state.lock().unwrap();
            let current = execution.journal().current_index().unwrap();
            assert_eq!(
                m.journal.snapshot().steps[current].status,
                StepStatus::InFlight,
                "dispatch must be committed before transport entry"
            );
            let behavior = m.behavior.pop_front().unwrap_or(Behavior::Receipt);
            if matches!(behavior, Behavior::CancelBeforeSend) {
                m.cancelled = true;
                return ExecutionWriteOutcome::NotSent;
            }
            if matches!(behavior, Behavior::RateLimited) {
                return ExecutionWriteOutcome::RateLimited;
            }
            let command = execution.journal().current().unwrap().clone();
            m.writes.push(command.clone());
            let created_id = match command {
                ExecutionCommand::CreateDirectory {
                    parent_id, name, ..
                } => {
                    assert!(
                        m.world
                            .insert(
                                "80".into(),
                                ExecutionFact {
                                    parent_id,
                                    name,
                                    is_dir: true,
                                    size_bytes: "0".into(),
                                    sha1: None,
                                    mtime: None
                                }
                            )
                            .is_none()
                    );
                    Some("80".to_owned())
                }
                ExecutionCommand::MoveFile {
                    file_id,
                    directory_step,
                    target_dir_id,
                } => {
                    m.world.get_mut(&file_id).unwrap().parent_id = execution
                        .journal()
                        .move_parent_for(directory_step, target_dir_id.as_deref())
                        .unwrap()
                        .to_owned();
                    None
                }
                ExecutionCommand::RenameFile { file_id, name, .. } => {
                    m.world.get_mut(&file_id).unwrap().name = name;
                    None
                }
                ExecutionCommand::Recycle { file_id, .. } => {
                    m.world.remove(&file_id).unwrap();
                    None
                }
                ExecutionCommand::MoveToTrash {
                    file_id,
                    trash_dir_id,
                } => {
                    m.world.get_mut(&file_id).unwrap().parent_id = trash_dir_id;
                    None
                }
            };
            (behavior, created_id)
        };
        if matches!(behavior, Behavior::CrashAfterEffect) {
            self.dispatched.notify_one();
            std::future::pending::<()>().await;
        }
        ExecutionWriteOutcome::Receipt { created_id }
    }
}

#[tokio::test]
async fn dispatch_checkpoint_failure_prevents_all_network_effects() {
    let h = Harness::new();
    h.state.lock().unwrap().fail_checkpoint = Some(2);
    let mut execution = h.restore();
    assert!(matches!(
        ExecutionService::new(&h, &h, &h)
            .run(&mut execution, &AtomicBool::new(false))
            .await,
        Err(ExecutionServiceError::Storage(StoreFailure))
    ));
    let m = h.state.lock().unwrap();
    assert!(m.writes.is_empty());
    assert_eq!(m.journal.snapshot().steps[0].status, StepStatus::Pending);
}

#[tokio::test]
async fn ordinary_writes_share_a_single_final_verification() {
    let h = Harness::new();
    let mut execution = h.restore();
    ExecutionService::new(&h, &h, &h)
        .run(&mut execution, &AtomicBool::new(false))
        .await
        .unwrap();
    let m = h.state.lock().unwrap();
    assert_eq!(m.journal.snapshot().status, Status::Completed);
    assert_eq!(m.writes.len(), 3);
    assert_eq!(m.observations, 2);
    assert_eq!(m.checkpoints, 8);
    assert_eq!(m.world["100"].parent_id, "80");
    assert_eq!(m.world["100"].name, "Movie.mp4");
}

#[tokio::test]
async fn restart_between_receipts_checks_the_whole_prefix_before_dispatch() {
    for changed in [false, true] {
        let h = Harness::new();
        // Dispatch of rename fails to persist after durable mkdir and move.
        h.state.lock().unwrap().fail_checkpoint = Some(6);
        let mut execution = h.restore();
        let cancel = AtomicBool::new(false);
        let service = ExecutionService::new(&h, &h, &h);
        assert!(service.run(&mut execution, &cancel).await.is_err());
        {
            let mut m = h.state.lock().unwrap();
            assert_eq!(m.writes.len(), 2);
            assert_eq!(m.journal.snapshot().steps[1].status, StepStatus::Received);
            let file = m.world.get_mut("100").unwrap();
            file.mtime = Some("2026-12-24T10:00:00Z".into());
            if changed {
                file.size_bytes = "99999".into();
            }
        }
        let mut restored = h.restore();
        service.run(&mut restored, &cancel).await.unwrap();
        let m = h.state.lock().unwrap();
        if changed {
            assert_eq!(m.journal.snapshot().status, Status::NeedsReview);
            assert_eq!(m.writes.len(), 2);
        } else {
            assert_eq!(m.journal.snapshot().status, Status::Completed);
            assert_eq!(m.writes.len(), 3);
            assert_eq!(
                m.journal.snapshot().steps[1].observed_mtime.as_deref(),
                Some("2026-12-24T10:00:00Z")
            );
        }
    }
}

#[tokio::test]
async fn crashed_mkdir_cannot_claim_effect_without_a_persisted_receipt() {
    let h = Harness::new();
    h.state
        .lock()
        .unwrap()
        .behavior
        .push_back(Behavior::CrashAfterEffect);
    let mut execution = h.restore();
    let cancel = AtomicBool::new(false);
    let service = ExecutionService::new(&h, &h, &h);
    let mut future = Box::pin(service.run(&mut execution, &cancel));
    tokio::select! { _ = future.as_mut() => panic!("write must remain in flight"),
    _ = h.dispatched.notified() => {} }
    drop(future);
    let before = h.state.lock().unwrap().observations;
    let mut restored = h.restore();
    service.run(&mut restored, &cancel).await.unwrap();
    let m = h.state.lock().unwrap();
    assert_eq!(m.journal.snapshot().status, Status::NeedsReview);
    assert_eq!(m.journal.snapshot().steps[0].status, StepStatus::InFlight);
    assert_eq!(m.journal.snapshot().steps[0].created_id, None);
    assert_eq!(m.writes.len(), 1);
    assert_eq!(m.observations, before);
    assert!(m.world.contains_key("80"));
}

#[tokio::test]
async fn crashed_move_reconciles_the_fixed_file_and_never_sends_it_twice() {
    let h = Harness::new();
    h.state
        .lock()
        .unwrap()
        .behavior
        .extend([Behavior::Receipt, Behavior::CrashAfterEffect]);
    let mut execution = h.restore();
    let cancel = AtomicBool::new(false);
    let service = ExecutionService::new(&h, &h, &h);
    let mut future = Box::pin(service.run(&mut execution, &cancel));
    tokio::select! { _ = future.as_mut() => panic!("move must remain in flight"),
    _ = h.dispatched.notified() => {} }
    drop(future);
    let mut restored = h.restore();
    service.run(&mut restored, &cancel).await.unwrap();
    let m = h.state.lock().unwrap();
    assert_eq!(m.journal.snapshot().status, Status::Completed);
    assert_eq!(m.writes.len(), 3);
    assert_eq!(
        m.writes
            .iter()
            .filter(|c| matches!(c, ExecutionCommand::MoveFile { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn quota_refusal_is_saved_without_waiting_for_another_observation() {
    let h = Harness::new();
    h.state
        .lock()
        .unwrap()
        .behavior
        .push_back(Behavior::RateLimited);
    let mut execution = h.restore();
    ExecutionService::new(&h, &h, &h)
        .run(&mut execution, &AtomicBool::new(false))
        .await
        .unwrap();
    let m = h.state.lock().unwrap();
    assert_eq!(m.journal.snapshot().status, Status::PausedRateLimit);
    assert_eq!(m.journal.snapshot().steps[0].status, StepStatus::Refused);
    assert_eq!(m.observations, 1);
    assert!(m.writes.is_empty());
}

#[tokio::test]
async fn local_cancellation_withdraws_only_the_proven_unsent_dispatch() {
    let h = Harness::new();
    h.state
        .lock()
        .unwrap()
        .behavior
        .push_back(Behavior::CancelBeforeSend);
    let mut execution = h.restore();
    ExecutionService::new(&h, &h, &h)
        .run(&mut execution, &AtomicBool::new(false))
        .await
        .unwrap();
    let m = h.state.lock().unwrap();
    assert_eq!(m.journal.snapshot().status, Status::Cancelled);
    assert_eq!(m.journal.snapshot().steps[0].status, StepStatus::Pending);
    assert!(m.writes.is_empty());
    assert!(!m.world.contains_key("80"));
}

#[tokio::test]
async fn failed_receipt_commit_keeps_the_original_unknown_dispatch_after_restore() {
    let h = Harness::new();
    h.state.lock().unwrap().fail_checkpoint = Some(3);
    let mut execution = h.restore();
    let cancel = AtomicBool::new(false);
    let service = ExecutionService::new(&h, &h, &h);
    assert!(matches!(
        service.run(&mut execution, &cancel).await,
        Err(ExecutionServiceError::Storage(StoreFailure))
    ));
    let mut restored = h.restore();
    service.run(&mut restored, &cancel).await.unwrap();
    let m = h.state.lock().unwrap();
    assert_eq!(m.journal.snapshot().status, Status::NeedsReview);
    assert!(!m.journal.snapshot().steps[0].accepted);
    assert_eq!(m.writes.len(), 1);
}

#[tokio::test]
async fn failed_final_verification_keeps_receipts_without_claiming_completion() {
    let h = Harness::new();
    h.state.lock().unwrap().fail_observation = Some(2);
    let mut execution = h.restore();
    ExecutionService::new(&h, &h, &h)
        .run(&mut execution, &AtomicBool::new(false))
        .await
        .unwrap();
    let m = h.state.lock().unwrap();
    assert_eq!(m.journal.snapshot().status, Status::NeedsReview);
    assert_eq!(
        m.journal.snapshot().failure.as_deref(),
        Some("root_changed")
    );
    assert!(m.journal.snapshot().steps[0].accepted);
    assert_eq!(
        m.journal.snapshot().steps[0].created_id.as_deref(),
        Some("80")
    );
    assert_eq!(m.writes.len(), 3);
    assert_eq!(m.journal.snapshot().steps[0].status, StepStatus::Received);
}
