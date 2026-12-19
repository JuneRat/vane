//! Opt-in Stage 0 diagnostics. Directory probes require an empty isolated root;
//! file probes bind two small samples to a complete inventory. No deletion exists.
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Mutex,
};

use super::*;
use crate::{AccountDirectory, AccountInfo, PgAccountDirectory};
use vane_core::enums::QuotaClass;
use vane_drivers::{
    ErrorKind,
    open115::organizer_probe::{ProbeReply, ProbeWrite},
};
use vane_library_adapter::Channel;

mod files;
pub(super) use files::{file_probe, inventory};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RequestBody {
    test_dir_id: String,
    test_dir_path: String,
}

#[derive(Clone, Debug, Serialize)]
struct Failure {
    kind: &'static str,
    upstream_code: Option<u64>,
    check_code: Option<&'static str>,
    check_status: Option<u16>,
}
impl Failure {
    fn check() -> Self {
        Self {
            kind: "facts_changed_or_incomplete",
            upstream_code: None,
            check_code: None,
            check_status: None,
        }
    }
    fn root_check(error: impl Into<ApiError>) -> Self {
        let error = error.into();
        Self {
            kind: "root_check_failed",
            upstream_code: None,
            check_code: Some(error.code),
            check_status: Some(error.status.as_u16()),
        }
    }
    fn upstream(error: OrchestrationError) -> Self {
        let (kind, upstream_code) = match error {
            OrchestrationError::AdmissionDenied => ("admission_denied", None),
            OrchestrationError::InCooldown { .. } => ("auth_cooldown", None),
            OrchestrationError::AccountUnavailable(_) => ("account_unavailable", None),
            OrchestrationError::Driver(DriverError::Upstream { code, kind, .. }) => (
                match kind {
                    ErrorKind::RateLimited => "rate_limited",
                    ErrorKind::Retryable => "uncertain_server_outcome",
                    _ => "upstream_refused",
                },
                Some(code),
            ),
            OrchestrationError::Driver(DriverError::Transport(_)) => {
                ("uncertain_transport_outcome", None)
            }
            OrchestrationError::Driver(DriverError::Protocol(_)) => {
                ("uncertain_protocol_outcome", None)
            }
            _ => ("account_service_failed", None),
        };
        Self {
            kind,
            upstream_code,
            check_code: None,
            check_status: None,
        }
    }
}

#[derive(Serialize)]
struct Step {
    name: &'static str,
    request: ProbeWrite,
    attempts: Vec<ProbeReply>,
    verification: &'static str,
}
#[derive(Serialize)]
struct Report {
    run_id: String,
    account_id: String,
    test_dir_id: String,
    test_dir_path: String,
    suite_name: String,
    outcome: &'static str,
    operations: Vec<Step>,
    failure: Option<Failure>,
    stopped_at: Option<&'static str>,
    verification_phase: Option<&'static str>,
    /// Expected facts, not a recovery instruction or an assertion after failure.
    expected_tree: Tree,
    write_enabled: bool,
    delete_tested: bool,
    file_operations_tested: bool,
}
type Tree = BTreeMap<String, BTreeMap<String, String>>;

struct Probe<'a> {
    app: &'a App,
    info: AccountInfo,
    root: FileId,
    root_path: String,
    report: Report,
}

impl Probe<'_> {
    /// Parent-first verification prevents reading a known child after it has
    /// been moved out of the designated tree. Every listing includes files.
    async fn verify(&self) -> Result<(), Failure> {
        organizer::check_probe(
            self.app,
            self.info.id().as_uuid(),
            self.root.as_str(),
            &self.root_path,
        )
        .await
        .map_err(Failure::root_check)?;
        let mut queue = VecDeque::from([self.root.to_string()]);
        let mut seen = std::collections::BTreeSet::new();
        while let Some(id) = queue.pop_front() {
            if !seen.insert(id.clone()) {
                return Err(Failure::check());
            }
            let expected = self
                .report
                .expected_tree
                .get(&id)
                .ok_or_else(Failure::check)?;
            let id = FileId::new(&id).map_err(|_| Failure::check())?;
            let entries = crate::organizer::list_complete(self.app, &self.info, &id)
                .await
                .map_err(|error| match error {
                    crate::organizer::ScanError::Upstream(error) => Failure::upstream(error),
                    _ => Failure::check(),
                })?;
            let mut actual = BTreeMap::new();
            for entry in entries {
                if !entry.is_dir {
                    return Err(Failure::check());
                }
                actual.insert(entry.file_id.to_string(), entry.name);
            }
            if &actual != expected {
                return Err(Failure::check());
            }
            queue.extend(expected.keys().cloned());
        }
        if seen.len() != self.report.expected_tree.len() {
            return Err(Failure::check());
        }
        Ok(())
    }

    async fn write(
        &mut self,
        name: &'static str,
        request: ProbeWrite,
        conflict: bool,
    ) -> Result<Option<FileId>, Failure> {
        self.report.stopped_at = Some(name);
        self.report.verification_phase = Some("BEFORE_WRITE");
        self.verify().await?;
        self.report.verification_phase = Some("WRITE");
        // Admission/auth replay metadata stays bounded and never includes credentials.
        let observations = Mutex::new(Vec::new());
        let driver = &self.app.open115;
        let result = self
            .app
            .upstream
            .mutate(
                &self.info,
                Channel::List,
                QuotaClass::Incremental,
                Duration::from_secs(30),
                Duration::from_secs(30),
                |creds| {
                    let request = &request;
                    let observations = &observations;
                    async move {
                        let reply = driver.organizer_probe(&creds, request).await?;
                        {
                            let mut attempts = observations.lock().map_err(|_| {
                                DriverError::Protocol("probe observation unavailable".into())
                            })?;
                            if attempts.len() >= 8 {
                                return Err(DriverError::Protocol("probe attempt limit".into()));
                            }
                            attempts.push(reply.clone());
                        }
                        reply.check_for_replay()?;
                        Ok(reply)
                    }
                },
            )
            .await;
        self.report.operations.push(Step {
            name,
            request: request.clone(),
            attempts: observations.into_inner().map_err(|_| Failure::check())?,
            verification: "NOT_VERIFIED",
        });
        let reply = result.map_err(Failure::upstream)?;
        if !reply.accepted && !conflict {
            return Err(Failure {
                kind: "business_refused",
                upstream_code: reply.code.map(i64::unsigned_abs),
                check_code: None,
                check_status: None,
            });
        }
        let created = if conflict {
            if reply.accepted
                && let Some(id) = &reply.created_id
            {
                let existing = match &request {
                    ProbeWrite::CreateFolder { parent, name } => self
                        .report
                        .expected_tree
                        .get(parent.as_str())
                        .is_some_and(|entries| entries.get(id) == Some(name)),
                    _ => false,
                };
                if !existing {
                    return Err(Failure {
                        kind: "conflict_returned_unowned_id",
                        upstream_code: None,
                        check_code: None,
                        check_status: None,
                    });
                }
            }
            None
        } else {
            self.apply(&request, &reply)?
        };
        self.report.verification_phase = Some("AFTER_WRITE");
        self.verify().await?;
        if let Some(step) = self.report.operations.last_mut() {
            step.verification = if conflict {
                "CONFLICT_TREE_UNCHANGED"
            } else {
                "EXACT_TREE_VERIFIED"
            };
        }
        Ok(created)
    }

    fn apply(
        &mut self,
        request: &ProbeWrite,
        reply: &ProbeReply,
    ) -> Result<Option<FileId>, Failure> {
        let tree = &mut self.report.expected_tree;
        match request {
            ProbeWrite::CreateFolder { parent, name } => {
                let id = reply.created_id.as_ref().ok_or(Failure {
                    kind: "mkdir_id_missing",
                    upstream_code: None,
                    check_code: None,
                    check_status: None,
                })?;
                if tree.contains_key(id) {
                    return Err(Failure::check());
                }
                let entries = tree.get_mut(parent.as_str()).ok_or_else(Failure::check)?;
                if entries.values().any(|n| n == name) {
                    return Err(Failure::check());
                }
                entries.insert(id.clone(), name.clone());
                tree.insert(id.clone(), BTreeMap::new());
                Ok(Some(FileId::new(id).map_err(|_| Failure::check())?))
            }
            ProbeWrite::Rename { id, name } => {
                let entries = tree
                    .values_mut()
                    .find(|entries| entries.contains_key(id.as_str()))
                    .ok_or_else(Failure::check)?;
                if entries.values().any(|n| n == name) {
                    return Err(Failure::check());
                }
                entries.insert(id.to_string(), name.clone());
                Ok(None)
            }
            ProbeWrite::Move { id, parent } => {
                if id == parent || !tree.contains_key(parent.as_str()) {
                    return Err(Failure::check());
                }
                let old = tree
                    .values_mut()
                    .find_map(|entries| entries.remove(id.as_str()))
                    .ok_or_else(Failure::check)?;
                let entries = tree.get_mut(parent.as_str()).ok_or_else(Failure::check)?;
                if entries.values().any(|n| n == &old) {
                    return Err(Failure::check());
                }
                entries.insert(id.to_string(), old);
                Ok(None)
            }
        }
    }

    async fn create(
        &mut self,
        label: &'static str,
        parent: &FileId,
        name: String,
    ) -> Result<FileId, Failure> {
        self.write(
            label,
            ProbeWrite::CreateFolder {
                parent: parent.clone(),
                name,
            },
            false,
        )
        .await?
        .ok_or_else(Failure::check)
    }

    async fn suite(&mut self) -> Result<(), Failure> {
        let root = self.root.clone();
        let suite = self
            .create("create_suite", &root, self.report.suite_name.clone())
            .await?;
        let destination = self
            .create("create_destination", &suite, "destination".into())
            .await?;
        let source = self
            .create("create_source", &suite, "source".into())
            .await?;
        self.write(
            "rename_directory",
            ProbeWrite::Rename {
                id: source.clone(),
                name: "renamed".into(),
            },
            false,
        )
        .await?;
        self.write(
            "move_directory",
            ProbeWrite::Move {
                id: source.clone(),
                parent: destination.clone(),
            },
            false,
        )
        .await?;
        self.create("create_conflict_target", &destination, "occupied".into())
            .await?;
        self.write(
            "rename_conflict",
            ProbeWrite::Rename {
                id: source,
                name: "occupied".into(),
            },
            true,
        )
        .await?;
        let moving = self
            .create("create_conflict_source", &suite, "occupied".into())
            .await?;
        self.write(
            "mkdir_conflict",
            ProbeWrite::CreateFolder {
                parent: destination.clone(),
                name: "occupied".into(),
            },
            true,
        )
        .await?;
        // 115 may move a colliding directory under an automatically changed
        // name. Keep this last so its fail-closed stop preserves earlier facts.
        self.write(
            "move_conflict",
            ProbeWrite::Move {
                id: moving,
                parent: destination,
            },
            true,
        )
        .await?;
        Ok(())
    }
}

pub(super) async fn probe(
    State(state): State<Arc<AdminState>>,
    Path(account): Path<Uuid>,
    body: Result<Json<RequestBody>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("测试请求格式无效或含未知字段"))?;
    let root =
        FileId::new(&body.test_dir_id).map_err(|_| ApiError::bad_request("测试目录 ID 无效"))?;
    if root.as_str() == "0" || !root.as_str().bytes().all(|c| c.is_ascii_digit()) {
        return Err(ApiError::bad_request("测试目录须为非零十进制 ID"));
    }
    RemotePath::new(&body.test_dir_path).map_err(|_| ApiError::bad_request("测试目录路径无效"))?;
    let info = PgAccountDirectory::new(state.app.pool.clone())
        .info(AccountId::from_uuid(account))
        .await?;
    if info.status() != AccountStatus::Active || info.driver_kind() != DriverKind::Open115 {
        return Err(ApiError::conflict("诊断仅支持 ACTIVE 的 115 账号"));
    }
    let guard = state
        .app
        .locks
        .try_acquire(LockDomain::SyncRoots, Uuid::nil())
        .await?
        .ok_or_else(|| ApiError::conflict("目录配置正在变更或已有协议测试"))?;
    let work = async {
        organizer::check_probe(&state.app, account, root.as_str(), &body.test_dir_path).await?;
        let entries = crate::organizer::list_complete(&state.app, &info, &root)
            .await
            .map_err(|error| match error {
                crate::organizer::ScanError::Upstream(error) => upstream_call_error(error),
                _ => ApiError::conflict("测试目录无法完整列举"),
            })?;
        if !entries.is_empty() {
            return Err(ApiError::conflict("测试目录必须为空，包含文件也会拒绝"));
        }
        let run = Uuid::now_v7().to_string();
        let mut probe = Probe {
            app: &state.app,
            info,
            root: root.clone(),
            root_path: body.test_dir_path.clone(),
            report: Report {
                run_id: run.clone(),
                account_id: account.to_string(),
                test_dir_id: root.to_string(),
                test_dir_path: body.test_dir_path,
                suite_name: format!("vane-probe-{run}"),
                outcome: "STOPPED",
                operations: Vec::new(),
                failure: None,
                stopped_at: None,
                verification_phase: None,
                expected_tree: BTreeMap::from([(root.to_string(), BTreeMap::new())]),
                write_enabled: false,
                delete_tested: false,
                file_operations_tested: false,
            },
        };
        match probe.suite().await {
            Ok(()) => {
                probe.report.outcome = "DIRECTORY_SUITE_VERIFIED";
                probe.report.stopped_at = None;
                probe.report.verification_phase = None;
            }
            Err(failure) => probe.report.failure = Some(failure),
        }
        Ok(Json(
            serde_json::to_value(probe.report)
                .map_err(|_| ApiError::internal("诊断记录编码失败"))?,
        ))
    }
    .await;
    guard.unlock().await?;
    work
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_check_failures_preserve_only_safe_codes_and_statuses() {
        for (code, status) in [
            ("quota", StatusCode::TOO_MANY_REQUESTS),
            ("upstream", StatusCode::BAD_GATEWAY),
            ("organizer_root_overlap", StatusCode::CONFLICT),
        ] {
            let failure = Failure::root_check(ApiError::new(status, code, "secret-token"));
            let value = serde_json::to_value(failure).unwrap();
            assert_eq!(value["kind"], "root_check_failed");
            assert_eq!(value["check_code"], code);
            assert_eq!(value["check_status"], status.as_u16());
            assert!(!value.to_string().contains("secret-token"));
        }
    }
}
