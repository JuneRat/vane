use super::*;
use crate::{ExecutionFact, InputEntry, OrganizerEngine};
use std::sync::Mutex;

#[derive(Debug, thiserror::Error)]
#[error("offline admission denied")]
struct Denied;
struct Lease(Uuid);
#[derive(Default)]
struct Memory {
    requires: usize,
    deny_at: Option<usize>,
    loads: usize,
    change_rule: bool,
    consumed: bool,
    closed: bool,
    reserved: usize,
    released: usize,
    observations: usize,
    claims: Vec<ExecutionClaimScope>,
    inserted: Vec<crate::ExecutionSnapshot>,
    resumes: usize,
}
struct Harness {
    plan: OrganizerPlan,
    journal: ExecutionJournal,
    foreign_plan: OrganizerPlan,
    foreign_journal: ExecutionJournal,
    memory: Mutex<Memory>,
}
fn fixture(id: Uuid, preview: Uuid) -> (OrganizerPlan, ExecutionJournal) {
    let entries = vec![InputEntry {
        file_id: "100".into(),
        parent_id: "10".into(),
        name: "ABP-123.mp4".into(),
        relative_path: "ABP-123.mp4".into(),
        is_dir: false,
        size_bytes: "104857600".into(),
        sha1: Some("a".repeat(40)),
        mtime: None,
    }];
    let world = entries
        .iter()
        .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
        .collect();
    let plan = OrganizerEngine::new(Default::default())
        .unwrap()
        .plan(
            entries,
            vec![],
            Some(crate::PlanBinding {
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
    let journal =
        ExecutionJournal::new(id.to_string(), preview.to_string(), &plan, selected, world).unwrap();
    (plan, journal)
}
impl Harness {
    fn new() -> Self {
        let id = Uuid::now_v7();
        let preview = Uuid::now_v7();
        let (plan, journal) = fixture(id, preview);
        let (foreign_plan, foreign_journal) = fixture(id, preview);
        Self {
            plan,
            journal,
            foreign_plan,
            foreign_journal,
            memory: Mutex::new(Memory::default()),
        }
    }
    fn id(&self) -> Uuid {
        Uuid::parse_str(&self.journal.snapshot().execution_id).unwrap()
    }
    fn preview(&self) -> Uuid {
        Uuid::parse_str(&self.journal.snapshot().preview_run_id).unwrap()
    }
    fn selected(&self) -> Vec<String> {
        self.journal.snapshot().selected_item_ids.clone()
    }
}
#[async_trait::async_trait]
impl ExecutionAdmissionStore for Harness {
    type Error = Denied;
    type Lease = Lease;
    async fn require(&self, _: Environment) -> Result<(), Denied> {
        let mut m = self.memory.lock().unwrap();
        m.requires += 1;
        if m.deny_at == Some(m.requires) {
            return Err(Denied);
        }
        Ok(())
    }
    async fn preview(&self, _: Uuid) -> Result<Option<OrganizerPlan>, Denied> {
        Ok(Some(self.plan.clone()))
    }
    async fn load(&self, _: Uuid) -> Result<Option<AdmissionExecution>, Denied> {
        let mut m = self.memory.lock().unwrap();
        m.loads += 1;
        let (plan, journal) = if m.change_rule && m.loads == 2 {
            (&self.foreign_plan, &self.foreign_journal)
        } else {
            (&self.plan, &self.journal)
        };
        Ok(Some(AdmissionExecution::new(
            ExecutionRun::new(plan.clone(), journal.clone(), Environment::Offline, 0).unwrap(),
            true,
        )))
    }
    async fn reserve(&self, rule: Uuid) -> Result<Lease, Denied> {
        self.memory.lock().unwrap().reserved += 1;
        Ok(Lease(rule))
    }
    async fn consumed(&self, _: Uuid) -> Result<bool, Denied> {
        Ok(self.memory.lock().unwrap().consumed)
    }
    async fn closed(&self, _: Uuid) -> Result<bool, Denied> {
        Ok(self.memory.lock().unwrap().closed)
    }
    async fn runnable(&self, _: Uuid) -> Result<bool, Denied> {
        Ok(true)
    }
    async fn claim(&self, lease: &mut Lease, scope: ExecutionClaimScope) -> Result<(), Denied> {
        assert_eq!(
            lease.0.to_string(),
            self.plan.snapshot().binding.as_ref().unwrap().rule_id
        );
        self.memory.lock().unwrap().claims.push(scope);
        Ok(())
    }
    async fn insert(&self, _: &Lease, execution: &ExecutionRun) -> Result<(), Denied> {
        self.memory
            .lock()
            .unwrap()
            .inserted
            .push(execution.journal().snapshot().clone());
        Ok(())
    }
    async fn request_resume(&self, _: Uuid) -> Result<(), Denied> {
        self.memory.lock().unwrap().resumes += 1;
        Ok(())
    }
    async fn release(&self, _: Lease) -> Result<(), Denied> {
        self.memory.lock().unwrap().released += 1;
        Ok(())
    }
}
#[async_trait::async_trait]
impl ExecutionAdmissionObserver for Harness {
    type Error = Denied;
    async fn baseline(
        &self,
        _: &OrganizerPlan,
    ) -> Result<(ExecutionWorld, Option<OrganizerPlan>), Denied> {
        self.memory.lock().unwrap().observations += 1;
        Ok((self.journal.expected(false).unwrap(), None))
    }
}

#[tokio::test]
async fn admission_rejects_a_stale_hash_before_reserving_and_persists_exact_preview_and_plan() {
    let h = Harness::new();
    let service = ExecutionAdmissionService::new(&h, &h);
    assert!(matches!(
        service
            .prepare(
                h.preview(),
                &"b".repeat(64),
                h.selected(),
                Environment::Offline
            )
            .await,
        Err(ExecutionAdmissionError::Domain(
            OrganizerError::HashMismatch
        ))
    ));
    assert_eq!(h.memory.lock().unwrap().reserved, 0);
    let prepared = service
        .prepare(
            h.preview(),
            h.plan.hash(),
            h.selected(),
            Environment::Offline,
        )
        .await
        .unwrap();
    let (execution, lease, cancel) = prepared.into_parts();
    assert_eq!(
        execution.journal().snapshot().preview_run_id,
        h.preview().to_string()
    );
    assert_eq!(execution.plan().hash(), h.plan.hash());
    assert_ne!(execution.id(), h.id());
    assert!(!cancel);
    assert_eq!(h.memory.lock().unwrap().inserted.len(), 1);
    h.release(lease).await.unwrap();
}

#[tokio::test]
async fn consumed_preview_releases_sessions_without_reading_or_recapturing_claims() {
    let h = Harness::new();
    h.memory.lock().unwrap().consumed = true;
    assert!(matches!(
        ExecutionAdmissionService::new(&h, &h)
            .prepare(
                h.preview(),
                h.plan.hash(),
                h.selected(),
                Environment::Offline
            )
            .await,
        Err(ExecutionAdmissionError::AlreadyStarted)
    ));
    let m = h.memory.lock().unwrap();
    assert_eq!(m.released, 1);
    assert_eq!(m.observations, 0);
    assert!(m.claims.is_empty());
    assert!(m.inserted.is_empty());
}

#[tokio::test]
async fn changed_admission_after_observation_cannot_persist_acceptance() {
    let h = Harness::new();
    h.memory.lock().unwrap().deny_at = Some(2);
    assert!(matches!(
        ExecutionAdmissionService::new(&h, &h)
            .prepare(
                h.preview(),
                h.plan.hash(),
                h.selected(),
                Environment::Offline
            )
            .await,
        Err(ExecutionAdmissionError::Infrastructure(Denied))
    ));
    let m = h.memory.lock().unwrap();
    assert_eq!(m.observations, 1);
    assert_eq!(m.released, 1);
    assert!(m.inserted.is_empty());
}

#[tokio::test]
async fn closed_execution_never_clears_cancellation_and_explicit_resume_keeps_original_claim_scope()
{
    let h = Harness::new();
    h.memory.lock().unwrap().closed = true;
    let service = ExecutionAdmissionService::new(&h, &h);
    assert!(matches!(
        service.resume(h.id(), Environment::Offline, true).await,
        Err(ExecutionAdmissionError::Disposed)
    ));
    assert_eq!(h.memory.lock().unwrap().resumes, 0);
    h.memory.lock().unwrap().closed = false;
    let prepared = service
        .resume(h.id(), Environment::Offline, true)
        .await
        .unwrap();
    let (execution, lease, cancel) = prepared.into_parts();
    assert_eq!(execution.id(), h.id());
    assert!(!cancel);
    {
        let m = h.memory.lock().unwrap();
        assert_eq!(m.resumes, 1);
        assert!(
            matches!(m.claims.as_slice(), [ExecutionClaimScope::Existing { execution_id }] if *execution_id == h.id())
        );
    }
    h.release(lease).await.unwrap();
}

#[tokio::test]
async fn changed_rule_between_loads_cannot_transfer_a_resume_into_the_locked_rule() {
    let h = Harness::new();
    h.memory.lock().unwrap().change_rule = true;
    assert!(matches!(
        ExecutionAdmissionService::new(&h, &h)
            .resume(h.id(), Environment::Offline, true)
            .await,
        Err(ExecutionAdmissionError::BindingChanged)
    ));
    let m = h.memory.lock().unwrap();
    assert_eq!(m.loads, 2);
    assert_eq!(m.released, 1);
    assert_eq!(m.resumes, 0);
    assert!(m.claims.is_empty());
}

#[test]
fn execution_run_restoration_rejects_negative_revision_and_foreign_plan() {
    let h = Harness::new();
    assert!(
        ExecutionRun::new(h.plan.clone(), h.journal.clone(), Environment::Offline, -1).is_err()
    );
    assert!(ExecutionRun::new(h.foreign_plan, h.journal, Environment::Offline, 0).is_err());
}
