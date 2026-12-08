//! Bounded file facts for protocol diagnostics. No links or credentials escape.
use super::*;
use std::collections::BTreeSet;
use vane_drivers::FileEntry;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Fact {
    parent_id: String,
    name: String,
    is_dir: bool,
    size_bytes: String,
    sha1: Option<String>,
    modified_at: Option<i64>,
}
impl Fact {
    fn from_entry(entry: FileEntry) -> ApiResult<(String, Self)> {
        if entry.name.len() > 255
            || entry.name.contains(['/', '\\'])
            || entry.name.chars().any(char::is_control)
            || validate_relative_path(&entry.name).is_err()
        {
            return Err(ApiError::conflict("测试目录含无效名称，无法完整核验"));
        }
        Ok((
            entry.file_id.to_string(),
            Self {
                parent_id: entry.parent_id.to_string(),
                name: entry.name,
                is_dir: entry.is_dir,
                size_bytes: entry.size_bytes.to_string(),
                sha1: entry.sha1.map(|hash| hash.to_string()),
                modified_at: entry.mtime.map(|time| time.unix_timestamp()),
            },
        ))
    }
}

async fn facts(app: &App, info: &AccountInfo, root: &FileId) -> ApiResult<BTreeMap<String, Fact>> {
    let mut queue = VecDeque::from([(root.clone(), 0)]);
    let mut seen = BTreeSet::from([root.to_string()]);
    let mut result = BTreeMap::new();
    let mut directories = 0;
    while let Some((id, depth)) = queue.pop_front() {
        directories += 1;
        if directories > 64 {
            return Err(ApiError::conflict("测试树超过 64 个目录限制"));
        }
        let entries = crate::organizer::list_complete(app, info, &id)
            .await
            .map_err(|error| match error {
                crate::organizer::ScanError::Upstream(error) => upstream_call_error(error),
                _ => ApiError::conflict("测试目录无法完整列举"),
            })?;
        for entry in entries {
            if !seen.insert(entry.file_id.to_string()) || result.len() >= 256 {
                return Err(ApiError::conflict("测试树重复 ID 或超过 256 个条目限制"));
            }
            if entry.is_dir {
                if depth >= 8 {
                    return Err(ApiError::conflict("测试树超过 8 层限制"));
                }
                queue.push_back((entry.file_id.clone(), depth + 1));
            }
            let (id, fact) = Fact::from_entry(entry)?;
            result.insert(id, fact);
        }
    }
    Ok(result)
}

fn hash(
    account: AccountId,
    root: &str,
    path: &str,
    facts: &BTreeMap<String, Fact>,
) -> ApiResult<String> {
    let bytes = serde_json::to_vec(&(
        "organizer-file-probe-v1",
        account.to_string(),
        root,
        path,
        facts,
    ))
    .map_err(|_| ApiError::internal("测试快照编码失败"))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

fn root_id(body: &RequestBody) -> ApiResult<FileId> {
    let root =
        FileId::new(&body.test_dir_id).map_err(|_| ApiError::bad_request("测试目录 ID 无效"))?;
    if root.as_str() == "0" || !root.as_str().bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ApiError::bad_request("测试目录须为非零十进制 ID"));
    }
    RemotePath::new(&body.test_dir_path).map_err(|_| ApiError::bad_request("测试目录路径无效"))?;
    Ok(root)
}

pub(in super::super) async fn inventory(
    State(state): State<Arc<AdminState>>,
    Path(account): Path<Uuid>,
    query: Result<Query<RequestBody>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let Query(body) = query.map_err(|_| ApiError::bad_request("测试查询无效或含未知字段"))?;
    let root = root_id(&body)?;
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
        let entries = facts(&state.app, &info, &root).await?;
        organizer::check_probe(&state.app, account, root.as_str(), &body.test_dir_path).await?;
        let snapshot_hash = hash(info.id(), root.as_str(), &body.test_dir_path, &entries)?;
        Ok(Json(serde_json::json!({
            "account_id":account.to_string(), "test_dir_id":root.to_string(),
            "test_dir_path":body.test_dir_path, "snapshot_hash":snapshot_hash,
            "entries":entries, "write_enabled":false,
        })))
    }
    .await;
    guard.unlock().await?;
    work
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in super::super) struct FilesRequest {
    test_dir_id: String,
    test_dir_path: String,
    snapshot_hash: String,
    source_ids: [String; 2],
}

#[derive(Serialize)]
struct FileStep {
    name: &'static str,
    request: ProbeWrite,
    attempts: Vec<ProbeReply>,
    verification: &'static str,
    observed_file: Option<Fact>,
}

#[derive(Serialize)]
struct FileReport {
    run_id: String,
    account_id: String,
    test_dir_id: String,
    test_dir_path: String,
    source_ids: [String; 2],
    outcome: &'static str,
    operations: Vec<FileStep>,
    failure: Option<Failure>,
    stopped_at: Option<&'static str>,
    verification_phase: Option<&'static str>,
    expected_files: BTreeMap<String, Fact>,
    source_files_restored: bool,
    write_enabled: bool,
    delete_tested: bool,
    subtitle_operations_tested: bool,
}

/// Exactly one known file may change to one of these fixed name/parent pairs.
struct Allowed {
    id: String,
    locations: Vec<(String, String)>,
}

fn same_content(a: &Fact, b: &Fact) -> bool {
    a.is_dir == b.is_dir && a.size_bytes == b.size_bytes && a.sha1 == b.sha1
}
fn same_fact(a: &Fact, b: &Fact) -> bool {
    same_content(a, b)
        && a.parent_id == b.parent_id
        && a.name == b.name
        && (a.is_dir || a.modified_at == b.modified_at)
}

struct FileProbe<'a> {
    app: &'a App,
    info: AccountInfo,
    root: FileId,
    root_path: String,
    ids: [FileId; 2],
    original: [Fact; 2],
    expected: BTreeMap<String, Fact>,
    hot: BTreeSet<String>,
    report: FileReport,
}
impl FileProbe<'_> {
    async fn verify(&self, allowed: Option<&Allowed>) -> Result<Option<Fact>, Failure> {
        organizer::check_probe(
            self.app,
            self.info.id().as_uuid(),
            self.root.as_str(),
            &self.root_path,
        )
        .await
        .map_err(Failure::root_check)?;
        let mut queue = VecDeque::from([self.root.to_string()]);
        let mut seen = BTreeSet::new();
        let mut actual = BTreeMap::new();
        while let Some(parent) = queue.pop_front() {
            if !seen.insert(parent.clone()) {
                return Err(Failure::check());
            }
            let id = FileId::new(&parent).map_err(|_| Failure::check())?;
            let entries = crate::organizer::list_complete(self.app, &self.info, &id)
                .await
                .map_err(|error| match error {
                    crate::organizer::ScanError::Upstream(error) => Failure::upstream(error),
                    _ => Failure::check(),
                })?;
            for entry in entries {
                let (id, fact) = Fact::from_entry(entry).map_err(|_| Failure::check())?;
                if fact.is_dir && self.hot.contains(&id) {
                    // Prove a known child is still under its expected parent before reading it.
                    if self
                        .expected
                        .get(&id)
                        .is_none_or(|expected| !same_fact(expected, &fact))
                    {
                        return Err(Failure::check());
                    }
                    queue.push_back(id.clone());
                }
                if actual.insert(id, fact).is_some() {
                    return Err(Failure::check());
                }
            }
        }
        if seen != self.hot {
            return Err(Failure::check());
        }
        let expected = self
            .expected
            .iter()
            .filter(|(_, fact)| self.hot.contains(&fact.parent_id));
        let mut count = 0;
        let mut observed = None;
        for (id, fact) in expected {
            count += 1;
            let current = actual.get(id).ok_or_else(Failure::check)?;
            if let Some(allowed) = allowed.filter(|allowed| allowed.id == *id) {
                if !same_content(fact, current)
                    || !allowed
                        .locations
                        .iter()
                        .any(|(parent, name)| parent == &current.parent_id && name == &current.name)
                {
                    return Err(Failure::check());
                }
                observed = Some(current.clone());
            } else if !same_fact(fact, current) {
                return Err(Failure::check());
            }
        }
        if count != actual.len() {
            return Err(Failure::check());
        }
        organizer::check_probe(
            self.app,
            self.info.id().as_uuid(),
            self.root.as_str(),
            &self.root_path,
        )
        .await
        .map_err(Failure::root_check)?;
        Ok(observed)
    }

    fn file(&self, index: usize) -> Result<Fact, Failure> {
        self.expected
            .get(self.ids[index].as_str())
            .cloned()
            .ok_or_else(Failure::check)
    }

    async fn write(
        &mut self,
        label: &'static str,
        request: ProbeWrite,
        allowed: Option<Allowed>,
        refusal_ok: bool,
    ) -> Result<ProbeReply, Failure> {
        self.report.stopped_at = Some(label);
        self.report.verification_phase = Some("BEFORE_WRITE");
        self.verify(None).await?;
        self.report.verification_phase = Some("WRITE");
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
        self.report.operations.push(FileStep {
            name: label,
            request: request.clone(),
            attempts: observations.into_inner().map_err(|_| Failure::check())?,
            verification: "NOT_VERIFIED",
            observed_file: None,
        });
        let reply = result.map_err(Failure::upstream)?;
        if !reply.accepted && !refusal_ok {
            let mut failure = Failure::check();
            failure.kind = "business_refused";
            failure.upstream_code = reply.code.map(i64::unsigned_abs);
            return Err(failure);
        }
        if let ProbeWrite::CreateFolder { parent, name } = &request {
            let id = reply.created_id.as_ref().ok_or_else(Failure::check)?;
            if self.expected.contains_key(id) || id == self.root.as_str() {
                return Err(Failure::check());
            }
            self.expected.insert(
                id.clone(),
                Fact {
                    parent_id: parent.to_string(),
                    name: name.clone(),
                    is_dir: true,
                    size_bytes: "0".into(),
                    sha1: None,
                    modified_at: None,
                },
            );
            self.hot.insert(id.clone());
        }
        self.report.verification_phase = Some("AFTER_WRITE");
        let observed = self
            .verify(if reply.accepted {
                allowed.as_ref()
            } else {
                None
            })
            .await?;
        if let (Some(allowed), Some(fact)) = (&allowed, &observed) {
            self.expected.insert(allowed.id.clone(), fact.clone());
        }
        if let Some(step) = self.report.operations.last_mut() {
            step.observed_file = observed;
            step.verification = if reply.accepted {
                "OBSERVED_FACTS_VERIFIED"
            } else {
                "REFUSED_TREE_UNCHANGED"
            };
        }
        tracing::info!("organizer file probe verified: {label}");
        Ok(reply)
    }

    async fn create(
        &mut self,
        label: &'static str,
        parent: &FileId,
        name: String,
    ) -> Result<FileId, Failure> {
        let reply = self
            .write(
                label,
                ProbeWrite::CreateFolder {
                    parent: parent.clone(),
                    name,
                },
                None,
                false,
            )
            .await?;
        FileId::new(&reply.created_id.ok_or_else(Failure::check)?).map_err(|_| Failure::check())
    }

    async fn rename(
        &mut self,
        label: &'static str,
        index: usize,
        name: String,
        names: Vec<String>,
        refusal_ok: bool,
    ) -> Result<(), Failure> {
        let current = self.file(index)?;
        let id = self.ids[index].clone();
        let allowed = Allowed {
            id: id.to_string(),
            locations: names
                .into_iter()
                .map(|name| (current.parent_id.clone(), name))
                .collect(),
        };
        self.write(
            label,
            ProbeWrite::Rename { id, name },
            Some(allowed),
            refusal_ok,
        )
        .await?;
        Ok(())
    }
    async fn move_to(
        &mut self,
        label: &'static str,
        index: usize,
        parent: &FileId,
        conflict: bool,
    ) -> Result<(), Failure> {
        let current = self.file(index)?;
        let id = self.ids[index].clone();
        let mut locations = vec![(parent.to_string(), current.name.clone())];
        if conflict {
            locations.push((current.parent_id.clone(), current.name.clone()));
            locations.push((parent.to_string(), "occupied(1).mp4".into()));
            locations.push((parent.to_string(), "occupied.mp4(1)".into()));
        }
        self.write(
            label,
            ProbeWrite::Move {
                id,
                parent: parent.clone(),
            },
            Some(Allowed {
                id: self.ids[index].to_string(),
                locations,
            }),
            conflict,
        )
        .await?;
        Ok(())
    }

    async fn suite(&mut self) -> Result<(), Failure> {
        let root = self.root.clone();
        let suite = self
            .create(
                "create_file_suite",
                &root,
                format!("vane-file-probe-{}", self.report.run_id),
            )
            .await?;
        let left = self.create("create_left", &suite, "left".into()).await?;
        let right = self.create("create_right", &suite, "right".into()).await?;
        self.move_to("move_file_a", 0, &left, false).await?;
        self.move_to("move_file_b", 1, &right, false).await?;
        self.rename(
            "rename_without_extension",
            0,
            "probe-no-extension".into(),
            vec!["probe-no-extension".into(), "probe-no-extension.mp4".into()],
            false,
        )
        .await?;
        self.rename(
            "rename_with_extension",
            0,
            "probe-full.mp4".into(),
            vec!["probe-full.mp4".into(), "probe-full.mp4.mp4".into()],
            false,
        )
        .await?;
        let full_names_supported = self.file(0)?.name == "probe-full.mp4";
        self.rename(
            "rename_different_extension",
            0,
            "probe-other.bin".into(),
            vec![
                "probe-other.bin".into(),
                "probe-other.mp4".into(),
                "probe-other.bin.mp4".into(),
                self.file(0)?.name,
            ],
            true,
        )
        .await?;
        let name = if full_names_supported {
            "occupied.mp4"
        } else {
            "occupied"
        };
        self.rename(
            "prepare_collision_a",
            0,
            name.into(),
            vec!["occupied.mp4".into()],
            false,
        )
        .await?;
        let name = if full_names_supported {
            "other.mp4"
        } else {
            "other"
        };
        self.rename(
            "prepare_collision_b",
            1,
            name.into(),
            vec!["other.mp4".into()],
            false,
        )
        .await?;
        self.move_to("move_b_beside_a", 1, &left, false).await?;
        let name = if full_names_supported {
            "occupied.mp4"
        } else {
            "occupied"
        };
        self.rename(
            "file_rename_conflict",
            1,
            name.into(),
            vec!["other.mp4".into(), "occupied(1).mp4".into()],
            true,
        )
        .await?;
        self.move_to("move_b_to_right", 1, &right, false).await?;
        self.rename(
            "prepare_move_conflict",
            1,
            name.into(),
            vec!["occupied.mp4".into()],
            false,
        )
        .await?;
        self.move_to("file_move_conflict", 1, &left, true).await?;
        for index in 0..2 {
            let original = self.original[index].clone();
            let name = if full_names_supported {
                original.name.clone()
            } else {
                original
                    .name
                    .strip_suffix(".mp4")
                    .ok_or_else(Failure::check)?
                    .to_owned()
            };
            self.rename(
                if index == 0 {
                    "restore_name_a"
                } else {
                    "restore_name_b"
                },
                index,
                name,
                vec![original.name],
                false,
            )
            .await?;
            let parent = FileId::new(&original.parent_id).map_err(|_| Failure::check())?;
            self.move_to(
                if index == 0 {
                    "restore_parent_a"
                } else {
                    "restore_parent_b"
                },
                index,
                &parent,
                false,
            )
            .await?;
        }
        self.report.verification_phase = Some("FINAL_FULL_SCAN");
        let all = facts(self.app, &self.info, &self.root)
            .await
            .map_err(Failure::root_check)?;
        if all.len() != self.expected.len()
            || self
                .expected
                .iter()
                .any(|(id, fact)| all.get(id).is_none_or(|current| !same_fact(fact, current)))
        {
            return Err(Failure::check());
        }
        organizer::check_probe(
            self.app,
            self.info.id().as_uuid(),
            self.root.as_str(),
            &self.root_path,
        )
        .await
        .map_err(Failure::root_check)?;
        self.report.source_files_restored = (0..2).all(|index| {
            self.file(index).is_ok_and(|fact| {
                same_content(&fact, &self.original[index])
                    && fact.name == self.original[index].name
                    && fact.parent_id == self.original[index].parent_id
            })
        });
        Ok(())
    }
}

pub(in super::super) async fn file_probe(
    State(state): State<Arc<AdminState>>,
    Path(account): Path<Uuid>,
    body: Result<Json<FilesRequest>, axum::extract::rejection::JsonRejection>,
) -> ApiResult<Json<serde_json::Value>> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("文件测试请求无效或含未知字段"))?;
    let request = RequestBody {
        test_dir_id: body.test_dir_id.clone(),
        test_dir_path: body.test_dir_path.clone(),
    };
    let root = root_id(&request)?;
    if body.source_ids[0] == body.source_ids[1]
        || body.snapshot_hash.len() != 64
        || !body
            .snapshot_hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(ApiError::bad_request("需要两个不同样本和完整快照摘要"));
    }
    let ids = [
        FileId::new(&body.source_ids[0]),
        FileId::new(&body.source_ids[1]),
    ];
    let [a, b] = ids;
    let ids = [
        a.map_err(|_| ApiError::bad_request("样本 ID 无效"))?,
        b.map_err(|_| ApiError::bad_request("样本 ID 无效"))?,
    ];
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
        let expected = facts(&state.app, &info, &root).await?;
        if hash(info.id(), root.as_str(), &body.test_dir_path, &expected)? != body.snapshot_hash {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "organizer_probe_snapshot_changed",
                "样本事实已变化，请重新列举",
            ));
        }
        let get = |id: &FileId| -> ApiResult<Fact> {
            let fact = expected
                .get(id.as_str())
                .ok_or_else(|| ApiError::bad_request("样本不在指定测试树内"))?;
            if fact.is_dir
                || !fact.name.ends_with(".mp4")
                || fact.sha1.is_none()
                || fact
                    .size_bytes
                    .parse::<u64>()
                    .ok()
                    .is_none_or(|size| size == 0 || size > 64 * 1024 * 1024)
            {
                return Err(ApiError::bad_request(
                    "文件协议测试仅接受两份有内容摘要、非空且不超过 64 MiB 的小写 .mp4 样本",
                ));
            }
            Ok(fact.clone())
        };
        let original = [get(&ids[0])?, get(&ids[1])?];
        let mut hot = BTreeSet::from([root.to_string()]);
        hot.extend(
            expected
                .iter()
                .filter(|(_, fact)| fact.is_dir)
                .map(|(id, _)| id.clone()),
        );
        // Reserve the suite's three directories/entries before any write.
        if hot.len() > 61 || expected.len() > 253 {
            return Err(ApiError::conflict("测试树没有容纳三份测试目录的扫描预算"));
        }
        let mut probe = FileProbe {
            app: &state.app,
            info,
            root: root.clone(),
            root_path: body.test_dir_path.clone(),
            ids,
            original,
            expected,
            hot,
            report: FileReport {
                run_id: Uuid::now_v7().to_string(),
                account_id: account.to_string(),
                test_dir_id: root.to_string(),
                test_dir_path: body.test_dir_path,
                source_ids: body.source_ids,
                outcome: "STOPPED",
                operations: Vec::new(),
                failure: None,
                stopped_at: None,
                verification_phase: None,
                expected_files: BTreeMap::new(),
                source_files_restored: false,
                write_enabled: false,
                delete_tested: false,
                subtitle_operations_tested: false,
            },
        };
        match probe.suite().await {
            Ok(()) => {
                probe.report.outcome = "FILE_SUITE_OBSERVED";
                probe.report.stopped_at = None;
                probe.report.verification_phase = None;
            }
            Err(failure) => probe.report.failure = Some(failure),
        }
        for id in &probe.ids {
            if let Some(fact) = probe.expected.get(id.as_str()) {
                probe
                    .report
                    .expected_files
                    .insert(id.to_string(), fact.clone());
            }
        }
        Ok(Json(
            serde_json::to_value(probe.report)
                .map_err(|_| ApiError::internal("文件测试报告编码失败"))?,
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
    fn inventory_hash_binds_content_identity_location_and_account() {
        let account = AccountId::from_uuid(Uuid::nil());
        let fact = Fact {
            parent_id: "10".into(),
            name: "sample.mp4".into(),
            is_dir: false,
            size_bytes: "9007199254740993".into(),
            sha1: Some("a".repeat(40)),
            modified_at: Some(42),
        };
        let original = BTreeMap::from([("9007199254740994".into(), fact.clone())]);
        let expected = hash(account, "10", "/Test", &original).unwrap();
        for changed in ["name", "sha1", "size", "parent"] {
            let mut f = fact.clone();
            match changed {
                "name" => f.name = "new.mp4".into(),
                "sha1" => f.sha1 = Some("b".repeat(40)),
                "size" => f.size_bytes = "1".into(),
                _ => f.parent_id = "11".into(),
            }
            assert_ne!(
                hash(
                    account,
                    "10",
                    "/Test",
                    &BTreeMap::from([("9007199254740994".into(), f)])
                )
                .unwrap(),
                expected
            );
        }
        assert_ne!(
            hash(
                AccountId::from_uuid(Uuid::now_v7()),
                "10",
                "/Test",
                &original
            )
            .unwrap(),
            expected
        );
        assert_ne!(hash(account, "10", "/Other", &original).unwrap(), expected);
    }
}
