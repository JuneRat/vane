//! Nonempty KEEP journals and durable sync handoffs in an isolated restore.
use super::*;
use serde_json::json;
use time::OffsetDateTime;
use vane_organizer::{
    ExecutionCommand, ExecutionCompletion, ExecutionDisposition, ExecutionFact, ExecutionJournal,
    ExecutionReview, InputEntry, ItemStatus, ObservedWorld, OrganizerEngine, OrganizerPlan,
    OrganizerRule, OrganizerRuleParams, RenameOperation, RenameStep, SyncHandoff, SyncTaskBinding,
    enums::OrganizerExecutionEnvironment as Environment, enums::OrganizerExecutionStatus as Status,
    enums::OrganizerStepStatus as StepStatus,
};

const TABLES: &[&str] = &[
    "organizer_rules",
    "organizer_runs",
    "organizer_executions",
    "organizer_execution_checkpoints",
    "organizer_execution_controls",
    "organizer_sync_completions",
    "organizer_sync_requests",
    "organizer_execution_dispositions",
    "organizer_claim_scopes",
    "organizer_task_claims",
    "sync_runs",
    "sync_tasks",
    "accounts",
    "account_quota_states",
    "_sqlx_migrations",
];

fn literal(value: impl std::fmt::Display) -> String {
    format!("'{}'", value.to_string().replace('\'', "''"))
}

struct JournalFixture<'a> {
    project: &'a Project<'a>,
    rule: OrganizerRule,
    plan: OrganizerPlan,
    journal: ExecutionJournal,
    revision: i64,
}

impl JournalFixture<'_> {
    fn save(&mut self, previous: &ExecutionJournal) {
        previous.validate_successor(&self.journal).unwrap();
        self.revision += 1;
        let snapshot = self.journal.snapshot();
        let changes: Vec<_> = previous
            .snapshot()
            .steps
            .iter()
            .zip(&snapshot.steps)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(index, (a, b))| json!({"index":index,"previous":a,"next":b}))
            .collect();
        self.project.sql(&format!("BEGIN;
            UPDATE organizer_executions SET status={},state_hash={},state_json={}::jsonb,revision={}
            WHERE id={};
            INSERT INTO organizer_execution_checkpoints(execution_id,revision,status,state_hash,detail_json)
            VALUES ({},{},{},{},{}::jsonb); COMMIT;",
            literal(snapshot.status), literal(self.journal.hash().unwrap()),
            literal(serde_json::to_string(snapshot).unwrap()), self.revision, literal(&snapshot.execution_id),
            literal(&snapshot.execution_id), self.revision, literal(snapshot.status),
            literal(self.journal.hash().unwrap()), literal(json!({"failure":snapshot.failure,"step_changes":changes}))));
    }

    fn transition(&mut self, change: impl FnOnce(&mut ExecutionJournal)) {
        let previous = self.journal.clone();
        change(&mut self.journal);
        self.save(&previous);
    }

    fn start(&mut self) {
        self.transition(|journal| journal.start(&journal.expected(false).unwrap()).unwrap());
    }

    fn complete_current(&mut self) {
        self.transition(|journal| journal.dispatch().unwrap());
        self.transition(|journal| {
            let directory = matches!(
                journal.current(),
                Some(ExecutionCommand::CreateDirectory { .. })
            );
            journal.receipt(directory.then(|| "900".into())).unwrap();
        });
        self.transition(|journal| {
            journal
                .observe_after(&journal.expected(true).unwrap())
                .unwrap()
        });
    }

    fn cancel(&self) {
        let id = literal(&self.journal.snapshot().execution_id);
        self.project.sql(&format!("UPDATE organizer_executions SET cancel_requested=true WHERE id={id};
            INSERT INTO organizer_execution_controls(execution_id,kind) VALUES({id},'CANCEL_REQUESTED')"));
    }

    fn retain_claims(&self) {
        let id = literal(&self.journal.snapshot().execution_id);
        self.project.sql(&format!(
            "BEGIN;
            INSERT INTO organizer_claim_scopes(execution_id,account_id,root_id,root_path)
            VALUES({id},{},'20','/Archive');
            INSERT INTO organizer_task_claims(execution_id,task_id) SELECT {id},id FROM sync_tasks;
            COMMIT;",
            literal(&self.rule.params().account_id)
        ));
    }

    fn close(&mut self, review: Option<&ExecutionReview>) -> ExecutionDisposition {
        let original = self.journal.snapshot().clone();
        let hash = self.journal.hash().unwrap();
        let disposition = if let Some(review) = review {
            ExecutionDisposition::abandon_reviewed(
                &self.journal,
                Environment::Open115,
                self.revision,
                &hash,
                review,
            )
            .unwrap()
        } else {
            ExecutionDisposition::abandon_remaining(
                &self.journal,
                Environment::Open115,
                self.revision,
                &hash,
            )
            .unwrap()
        };
        let snapshot = disposition.snapshot();
        self.project.sql(&format!("BEGIN;
            INSERT INTO organizer_execution_dispositions(execution_id,expected_revision,closed_revision,journal_hash,disposition)
            VALUES({},{},{},{},{}::jsonb);
            UPDATE organizer_executions SET revision={} WHERE id={};
            INSERT INTO organizer_execution_checkpoints(execution_id,revision,status,state_hash,detail_json)
            VALUES({},{},{},{},{}::jsonb); COMMIT;",
            literal(&original.execution_id), self.revision, snapshot.closed_revision, literal(&hash),
            literal(json!(snapshot)), snapshot.closed_revision, literal(&original.execution_id),
            literal(&original.execution_id), snapshot.closed_revision, literal(original.status),
            literal(&hash), literal(json!({"disposition":snapshot}))));
        self.revision = snapshot.closed_revision;
        assert_eq!(self.journal.snapshot(), &original);
        assert_eq!(self.journal.hash().unwrap(), hash);
        ExecutionDisposition::restore(
            &ExecutionJournal::restore(&self.plan, original).unwrap(),
            Environment::Open115,
            self.revision,
            snapshot.clone(),
        )
        .unwrap();
        disposition
    }

    fn capture(&self, status: &str, run: bool) {
        let completion = ExecutionCompletion::new(&self.plan, &self.journal, &self.rule).unwrap();
        let id = Uuid::now_v7();
        let task = self.project.rows("sync_tasks")[0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let directory = &completion.directories()[0];
        let handoff = SyncHandoff::new(
            &completion,
            id.to_string(),
            directory.step_index,
            Some(SyncTaskBinding {
                task_id: task.clone(),
                root_id: "0".into(),
                root_path: "/".into(),
                relative_path: directory.absolute_path.trim_start_matches('/').into(),
            }),
        )
        .unwrap();
        let run_sql = if run {
            format!("UPDATE sync_tasks SET last_run_seq=last_run_seq+1 WHERE id={};
                INSERT INTO sync_runs(id,task_id,run_seq,mode,status,scope_path,requested_target_id)
                SELECT {},id,last_run_seq,'PATH_TRIGGER','PAUSED_COOLDOWN',{},{} FROM sync_tasks WHERE id={};",
                literal(&task), literal(id), literal(&handoff.snapshot().task.as_ref().unwrap().relative_path),
                literal(&directory.directory_id), literal(&task))
        } else {
            String::new()
        };
        let linked = if status == "NEEDS_REVIEW" {
            literal(id)
        } else {
            "NULL".into()
        };
        let issue = if status == "NEEDS_REVIEW" {
            "'archive_facts_changed'"
        } else {
            "NULL"
        };
        self.project.sql(&format!("BEGIN; {run_sql}
            INSERT INTO organizer_sync_completions(execution_id,state_hash,state_json) VALUES({},{},{}::jsonb);
            INSERT INTO organizer_sync_requests(id,execution_id,directory_step,status,task_id,task_root_id,
                task_root_path,relative_path,binding_hash,sync_run_id,issue_code,retry_after)
            VALUES({},{},{},{},{},'0','/',{},{},{linked},{issue},now()+interval '1 day'); COMMIT;",
            literal(&completion.snapshot().execution_id),literal(completion.hash().unwrap()),
            literal(serde_json::to_string(completion.snapshot()).unwrap()),literal(id),
            literal(&completion.snapshot().execution_id),directory.step_index,literal(status),literal(&task),
            literal(&handoff.snapshot().task.as_ref().unwrap().relative_path),literal(handoff.hash().unwrap())));
    }
}

fn fixture<'a>(project: &'a Project<'a>, label: &str) -> JournalFixture<'a> {
    fixture_in(project, label, 22)
}

fn fixture_in<'a>(project: &'a Project<'a>, label: &str, schema: i64) -> JournalFixture<'a> {
    fixture_with_scope(project, label, schema, false)
}

fn fixture_with_scope<'a>(
    project: &'a Project<'a>,
    label: &str,
    schema: i64,
    scoped: bool,
) -> JournalFixture<'a> {
    fixture_with_contents(project, label, schema, scoped, false)
}

fn fixture_with_contents<'a>(
    project: &'a Project<'a>,
    label: &str,
    schema: i64,
    scoped: bool,
    contents: bool,
) -> JournalFixture<'a> {
    let account = project.rows("accounts")[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut config = vane_organizer::OrganizerRuleConfig::default();
    config.filename_pipeline.steps.push(RenameStep {
        name: "可编辑后缀".into(),
        enabled: true,
        operation: RenameOperation::Replace {
            pattern: "-C$".into(),
            replacement: "-中字".into(),
            replace_all: true,
            require_match: false,
        },
    });
    let rule = OrganizerRule::new(OrganizerRuleParams {
        id: Uuid::now_v7().to_string(),
        name: label.into(),
        account_id: account,
        source_dir_id: "10".into(),
        source_dir_path: "/Inbox".into(),
        target_dir_id: "20".into(),
        target_dir_path: "/Archive".into(),
        trash_dir_id: None,
        trash_dir_path: None,
        config,
        auto_trigger_sync: true,
    })
    .unwrap();
    let entry = InputEntry {
        file_id: "100".into(),
        parent_id: "10".into(),
        name: "ABP-123-ch.mp4".into(),
        relative_path: "ABP-123-ch.mp4".into(),
        is_dir: false,
        size_bytes: "200000000".into(),
        sha1: Some("a".repeat(40)),
        mtime: None,
    };
    let mut entries = vec![entry];
    if contents {
        entries[0].size_bytes = "9007199254740993".into();
        let mut subtitle = entries[0].clone();
        subtitle.file_id = "102".into();
        subtitle.name = "ABP-123-ch.srt".into();
        subtitle.relative_path = subtitle.name.clone();
        entries.push(subtitle);
    }
    let mut target_names = Vec::new();
    if scoped {
        let mut extra = entries[0].clone();
        extra.file_id = "101".into();
        extra.name = "XYZ-456.mp4".into();
        extra.relative_path = extra.name.clone();
        entries.push(extra);
        entries.push(InputEntry {
            file_id: "30".into(),
            parent_id: "10".into(),
            name: "Scanned".into(),
            relative_path: "Scanned".into(),
            is_dir: true,
            size_bytes: "0".into(),
            sha1: None,
            mtime: None,
        });
        target_names.push("Existing".into());
    }
    let mut baseline = entries
        .iter()
        .map(|e| (e.file_id.clone(), ExecutionFact::from_input(e)))
        .collect::<vane_organizer::ExecutionWorld>();
    if scoped {
        baseline.insert(
            "80".into(),
            ExecutionFact {
                parent_id: "20".into(),
                name: "Existing".into(),
                is_dir: true,
                size_bytes: "0".into(),
                sha1: None,
                mtime: None,
            },
        );
    }
    let plan = OrganizerEngine::new(rule.params().config.clone())
        .unwrap()
        .plan(entries, target_names, Some(rule.binding().unwrap()))
        .unwrap();
    let preview = Uuid::now_v7();
    let journal = ExecutionJournal::new(
        Uuid::now_v7().to_string(),
        preview.to_string(),
        &plan,
        plan.items()
            .iter()
            .filter(|item| item.status() == ItemStatus::Ready)
            .map(|item| item.item_id().to_owned())
            .collect(),
        baseline,
    )
    .unwrap();
    let params = rule.params();
    let snapshot = journal.snapshot();
    let execution_sql = if schema >= 20 {
        let environment = if schema >= 21 { "OPEN115" } else { "OFFLINE" };
        format!("INSERT INTO organizer_executions(id,preview_run_id,rule_id,environment,status,state_hash,state_json)
            VALUES({},{},{},{},'PENDING',{},{}::jsonb);",
            literal(&snapshot.execution_id),literal(preview),literal(&params.id),literal(environment),
            literal(journal.hash().unwrap()),literal(serde_json::to_string(snapshot).unwrap()))
    } else {
        String::new()
    };
    let audit_sql = if schema >= 21 {
        format!("INSERT INTO organizer_execution_checkpoints(execution_id,revision,status,state_hash,detail_json)
            VALUES({},0,'PENDING',{},{}::jsonb);",literal(&snapshot.execution_id),
            literal(journal.hash().unwrap()),literal(serde_json::to_string(snapshot).unwrap()))
    } else {
        String::new()
    };
    project.sql(&format!("BEGIN;
        INSERT INTO organizer_rules(id,name,account_id,source_dir_id,source_dir_path,target_dir_id,target_dir_path,config_json)
        VALUES({},{},{},'10','/Inbox','20','/Archive',{}::jsonb);
        INSERT INTO organizer_runs(id,rule_id,mode,status,plan_hash,plan_json,stats_json,finished_at)
        VALUES({},{} ,'DRY_RUN','PLANNED',{},{}::jsonb,'{{}}',now());
        {execution_sql} {audit_sql} COMMIT;",
        literal(&params.id),literal(label),literal(&params.account_id),literal(serde_json::to_string(&params.config).unwrap()),
        literal(preview),literal(&params.id),literal(plan.hash()),literal(serde_json::to_string(plan.snapshot()).unwrap())));
    JournalFixture {
        project,
        rule,
        plan,
        journal,
        revision: 0,
    }
}

#[test]
#[ignore = "requires Docker Compose and VANE_TEST_BACKUP_IMAGE"]
fn organizer_recovery_reads_legacy_schema_without_migration_or_dispatch() {
    if std::env::var("VANE_TEST_BACKUP_IMAGE").is_err() {
        return;
    }
    for schema in [18, 19, 20, 21] {
        let dir = tempdir().unwrap();
        let spec = format!("hex:{}", "42".repeat(32));
        let project = Project {
            dir: dir.path(),
            name: format!("vane-recovery-{}", Uuid::now_v7().simple()),
            spec: &spec,
        };
        success(
            project
                .compose()
                .args(["up", "-d", "--wait", "--wait-timeout", "90", "postgres"]),
        );
        apply_legacy_schema(&project, schema);
        seed(&project, &MasterKey::from_high_entropy([0x42; 32]), true);
        if schema >= 19 {
            let mut saved = fixture_in(&project, "legacy", schema);
            if schema == 20 {
                // A genuine 0020 offline crash has no audit/control columns yet.
                saved
                    .journal
                    .start(&saved.journal.expected(false).unwrap())
                    .unwrap();
                saved.journal.dispatch().unwrap();
                project.sql(&format!("UPDATE organizer_executions SET revision=2,status='RUNNING',state_hash={},state_json={}::jsonb WHERE id={}",
                    literal(saved.journal.hash().unwrap()),literal(serde_json::to_string(saved.journal.snapshot()).unwrap()),
                    literal(&saved.journal.snapshot().execution_id)));
            }
        }
        let before = project.rows("_sqlx_migrations");
        let accounts = project.rows("accounts");
        let quotas = project.rows("account_quota_states");
        let journals = (schema >= 20).then(|| project.rows("organizer_executions"));
        let report = String::from_utf8(success(project.compose().args([
            "run",
            "--rm",
            "--no-deps",
            "vane",
            "verify-restore",
        ])))
        .unwrap();
        assert!(report.contains("1 accounts, 1 media servers"));
        assert_eq!(
            project.rows("_sqlx_migrations"),
            before,
            "recovery must not migrate an old backup"
        );
        assert_eq!(project.rows("accounts"), accounts);
        assert_eq!(project.rows("account_quota_states"), quotas);
        if let Some(journals) = journals {
            assert_eq!(
                project.rows("organizer_executions"),
                journals,
                "legacy unknown writes must stay untouched"
            );
        }
        if schema >= 19 {
            assert!(report.contains("1 rules, 1 previews"));
        } else {
            assert!(!report.contains("Organizer records verified"));
        }
        println!("read-only organizer recovery on schema {schema:04}: passed");
    }
}

fn sql_in(project: &Project, sql: &str) -> Vec<u8> {
    success(project.compose().args([
        "exec",
        "-T",
        "postgres",
        "psql",
        "-XqAt",
        "-v",
        "ON_ERROR_STOP=1",
        "-U",
        "fixture",
        "-d",
        "organizer_restore",
        "-c",
        sql,
    ]))
}

fn snapshot(project: &Project, restored: bool) -> serde_json::Value {
    let sql = format!("SELECT jsonb_build_object({})", TABLES.iter().map(|table| format!(
        "'{table}',(SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text),'[]'::jsonb) FROM {table} t)"
    )).collect::<Vec<_>>().join(","));
    serde_json::from_slice(&if restored {
        sql_in(project, &sql)
    } else {
        project.sql(&sql)
    })
    .unwrap()
}

fn verify(project: &Project) -> Command {
    let mut cmd = project.compose();
    cmd.args([
        "run",
        "--rm",
        "--no-deps",
        "-e",
        "VANE_DATABASE_URL=postgres://fixture@postgres/organizer_restore",
        "vane",
        "verify-restore",
    ]);
    cmd
}

#[test]
#[ignore = "requires Docker Compose and VANE_TEST_BACKUP_IMAGE"]
fn organizer_restore_preserves_unknown_writes_audit_and_original_sync_runs() {
    let Ok(image) = std::env::var("VANE_TEST_BACKUP_IMAGE") else {
        return;
    };
    let dir = tempdir().unwrap();
    let spec = format!("hex:{}", "42".repeat(32));
    let project = Project {
        dir: dir.path(),
        name: format!("vane-test-{}", Uuid::now_v7().simple()),
        spec: &spec,
    };
    success(
        project
            .compose()
            .args(["up", "-d", "--wait", "--wait-timeout", "90"]),
    );
    let key = MasterKey::from_high_entropy([0x42; 32]);
    seed(&project, &key, true);
    // Keep all fixture jobs disabled while building durable crash windows.
    project.sql("UPDATE sync_tasks SET last_run_seq=1");
    let _pending = fixture(&project, "pending");
    let mut mkdir = fixture(&project, "unknown-mkdir");
    mkdir.start();
    mkdir.transition(|journal| journal.dispatch().unwrap());
    mkdir.cancel();
    mkdir.retain_claims();
    let mut movement = fixture(&project, "unknown-move");
    movement.start();
    movement.complete_current();
    movement.transition(|journal| journal.dispatch().unwrap());
    movement.cancel();
    movement.retain_claims();
    let mut cancelled = fixture(&project, "cancelled");
    cancelled.start();
    cancelled.cancel();
    cancelled.transition(|journal| journal.stop(Status::Cancelled, "admission_denied").unwrap());
    for (label, status, run) in [
        ("unlinked-reservation", "PENDING", true),
        ("review-with-original-run", "NEEDS_REVIEW", true),
    ] {
        let mut complete = fixture(&project, label);
        complete.start();
        while complete.journal.current().is_some() {
            complete.complete_current();
        }
        complete.capture(status, run);
    }
    let mut abandoned = fixture(&project, "abandoned-v1");
    abandoned.start();
    abandoned.cancel();
    abandoned.retain_claims();
    let v1 = abandoned.close(None);
    assert_eq!(v1.snapshot().version, 1);
    assert!(v1.review().is_none());

    let mut planned = fixture(&project, "reviewed-planned-v1");
    planned.start();
    planned.complete_current();
    planned.transition(|journal| journal.dispatch().unwrap());
    planned.cancel();
    planned.retain_claims();
    let now = OffsetDateTime::now_utc();
    let review = ExecutionReview::observe(
        &planned.journal,
        Environment::Open115,
        planned.revision,
        ObservedWorld::new(planned.journal.expected(false).unwrap(), now, now).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(review.snapshot().version, 1);
    assert!(review.snapshot().location.is_none());
    planned.close(Some(&review));

    let mut current_cases = Vec::new();
    for rename in [false, true] {
        for receipt in [false, true] {
            let mut current = fixture(&project, &format!("current-{rename}-{receipt}"));
            current.start();
            current.complete_current();
            if rename {
                current.complete_current();
            }
            current.transition(|journal| journal.dispatch().unwrap());
            let file_id = match current.journal.current().unwrap() {
                ExecutionCommand::MoveFile { file_id, .. } if !rename => file_id.clone(),
                ExecutionCommand::RenameFile { file_id, .. } if rename => file_id.clone(),
                _ => panic!("fixture requires the selected unresolved file operation"),
            };
            if receipt {
                current.transition(|journal| journal.receipt(None).unwrap());
            }
            current.cancel();
            current.retain_claims();
            let mut world = current.journal.expected(false).unwrap();
            let file = world.get_mut(&file_id).unwrap();
            file.parent_id = "10".into();
            file.name = "reviewed-current.mp4".into();
            file.mtime = Some("2026-12-10T00:00:00Z".into());
            let now = OffsetDateTime::now_utc();
            let review = ExecutionReview::observe_current_location(
                &current.journal,
                Environment::Open115,
                current.revision,
                ObservedWorld::new(world, now, now).unwrap(),
            )
            .unwrap();
            assert_eq!(review.snapshot().version, 2);
            current.close(Some(&review));
            current_cases.push((current, file_id, review));
        }
    }
    let mut directory_cases = Vec::new();
    for location in [false, true] {
        for receipt in [false, true] {
            let mut current = fixture_with_scope(
                &project,
                &format!("directory-{location}-{receipt}"),
                22,
                location,
            );
            current.start();
            if location {
                current.complete_current();
                while !matches!(
                    current.journal.current(),
                    Some(ExecutionCommand::CreateDirectory { .. })
                ) {
                    current.complete_current();
                }
            }
            current.transition(|journal| journal.dispatch().unwrap());
            if receipt {
                current.transition(|journal| journal.receipt(Some("901".into())).unwrap());
            }
            current.cancel();
            current.retain_claims();
            let mut world =
                ExecutionReview::scan_subject(&current.journal, (!receipt).then_some("901"))
                    .unwrap()
                    .expected(true)
                    .unwrap();
            world.get_mut("901").unwrap().name = "reviewed-directory".into();
            let now = OffsetDateTime::now_utc();
            if location {
                world.get_mut("901").unwrap().parent_id = if receipt { "900" } else { "30" }.into();
            }
            let observe = if location {
                ExecutionReview::observe_current_directory_location
            } else {
                ExecutionReview::observe_current_directory
            };
            let review = observe(
                &current.journal,
                Environment::Open115,
                current.revision,
                ObservedWorld::new(world, now, now).unwrap(),
                (!receipt).then_some("901"),
            )
            .unwrap();
            assert_eq!(review.snapshot().version, if location { 4 } else { 3 });
            current.close(Some(&review));
            directory_cases.push((current, "901".to_owned(), review));
        }
    }
    let mut contents_cases = Vec::new();
    for receipt in [false, true] {
        let mut current = fixture_with_contents(
            &project,
            &format!("directory-contents-{receipt}"),
            22,
            true,
            true,
        );
        current.start();
        current.transition(|journal| journal.dispatch().unwrap());
        if receipt {
            current.transition(|journal| journal.receipt(Some("901".into())).unwrap());
        }
        current.cancel();
        current.retain_claims();
        let mut world =
            ExecutionReview::scan_subject(&current.journal, (!receipt).then_some("901"))
                .unwrap()
                .expected(true)
                .unwrap();
        // The unknown mkdir stays at its planned name and parent. One case
        // contains a proper subset; the other contains both planned files.
        let member_ids = if receipt {
            &["100", "102"][..]
        } else {
            &["100"][..]
        };
        for id in member_ids {
            let file = world.get_mut(*id).unwrap();
            file.parent_id = "901".into();
            file.mtime = Some("2026-12-10T00:00:00Z".into());
        }
        let now = OffsetDateTime::now_utc();
        let review = ExecutionReview::observe_current_directory_contents(
            &current.journal,
            Environment::Open115,
            current.revision,
            ObservedWorld::new(world, now, now).unwrap(),
            (!receipt).then_some("901"),
        )
        .unwrap();
        assert_eq!(review.snapshot().version, 5);
        let files = review.snapshot().files.as_ref().unwrap();
        assert_eq!(files.len(), member_ids.len());
        assert!(
            files
                .iter()
                .all(|file| file.size_bytes == "9007199254740993")
        );
        current.close(Some(&review));
        contents_cases.push((current, "901".to_owned(), review));
    }
    let expected = snapshot(&project, false);
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/backup.py");
    let backup =
        String::from_utf8(success(project.command(script).args(["create", "backups"]))).unwrap();
    let bundle = dir.path().join(backup.trim());
    let manifest_path = bundle.join("manifest.json");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    for table in TABLES
        .iter()
        .filter(|table| table.starts_with("organizer_"))
    {
        assert_eq!(
            manifest["inventory"]["organizer"][table],
            expected[table].as_array().unwrap().len(),
            "{table}"
        );
    }
    let mut drill = project.command(script);
    drill.arg("drill").arg(&bundle).args(["--image", &image]);
    assert!(
        String::from_utf8(success(&mut drill))
            .unwrap()
            .contains("18 executions")
    );
    success(project.compose().args([
        "exec",
        "-T",
        "postgres",
        "createdb",
        "-U",
        "fixture",
        "organizer_restore",
    ]));
    success(
        project
            .compose()
            .args([
                "exec",
                "-T",
                "postgres",
                "pg_restore",
                "--single-transaction",
                "--no-owner",
                "--no-acl",
                "-U",
                "fixture",
                "-d",
                "organizer_restore",
            ])
            .stdin(Stdio::from(
                std::fs::File::open(bundle.join("vane.dump")).unwrap(),
            )),
    );
    for _ in 0..2 {
        assert_eq!(
            snapshot(&project, true),
            expected,
            "all durable facts and original run IDs survive restore"
        );
        let report = String::from_utf8(success(&mut verify(&project))).unwrap();
        assert!(report.contains("18 rules, 18 previews, 18 executions"));
        assert!(report.contains("2 completions, 2 sync requests"));
        assert_eq!(
            snapshot(&project, true),
            expected,
            "verification must not resume or normalize unresolved work"
        );
    }
    let journals = expected["organizer_executions"].as_array().unwrap();
    let unknown = journals
        .iter()
        .find(|row| row["id"] == mkdir.journal.snapshot().execution_id)
        .unwrap();
    assert_eq!(unknown["cancel_requested"], true);
    assert_eq!(
        unknown["state_json"]["steps"][0]["status"],
        StepStatus::InFlight.to_string()
    );
    assert_eq!(
        unknown["state_json"]["steps"][0]["created_id"],
        serde_json::Value::Null
    );
    let dispositions = expected["organizer_execution_dispositions"]
        .as_array()
        .unwrap();
    assert_eq!(dispositions.len(), 12);
    for (current, _, review) in current_cases
        .iter()
        .chain(&directory_cases)
        .chain(&contents_cases)
    {
        let state = current.journal.snapshot();
        let row = journals
            .iter()
            .find(|row| row["id"] == state.execution_id)
            .unwrap();
        assert_eq!(row["state_json"], json!(state));
        assert_eq!(row["state_hash"], current.journal.hash().unwrap());
        assert_eq!(row["revision"], current.revision);
        assert_eq!(row["cancel_requested"], true);
        let closed = dispositions
            .iter()
            .find(|row| row["execution_id"] == state.execution_id)
            .unwrap();
        assert_eq!(closed["disposition"]["review"], json!(review.snapshot()));
        assert_eq!(
            closed["closed_revision"],
            closed["expected_revision"].as_i64().unwrap() + 1
        );
        assert!(
            !expected["organizer_sync_completions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["execution_id"] == state.execution_id)
        );
    }
    // Each corruption is committed on this disposable restored database. A
    // table copy restores the exact original rows before the next negative case.
    let cases = [
        (
            "organizer_rules",
            "UPDATE organizer_rules SET config_json=jsonb_set(config_json,'{filename_pipeline,steps,0,operation,pattern}','\"[\"')",
        ),
        (
            "organizer_runs",
            "UPDATE organizer_runs SET plan_hash=repeat('0',64)",
        ),
        (
            "organizer_executions",
            "UPDATE organizer_executions SET state_hash=repeat('0',64)",
        ),
        (
            "organizer_execution_checkpoints",
            "UPDATE organizer_execution_checkpoints SET detail_json='{}' WHERE revision=0",
        ),
        (
            "organizer_execution_checkpoints",
            "DELETE FROM organizer_execution_checkpoints WHERE revision=1",
        ),
        (
            "organizer_sync_completions",
            "UPDATE organizer_sync_completions SET state_hash=repeat('0',64)",
        ),
        (
            "organizer_sync_requests",
            "UPDATE organizer_sync_requests SET binding_hash=repeat('0',64)",
        ),
        (
            "sync_runs",
            "UPDATE sync_runs SET requested_target_id='999' WHERE requested_target_id IS NOT NULL",
        ),
        (
            "organizer_sync_requests",
            "DELETE FROM organizer_sync_requests",
        ),
    ];
    for (table, mutation) in cases {
        sql_in(
            &project,
            &format!("CREATE TABLE recovery_saved AS TABLE {table}; {mutation}"),
        );
        let result = verify(&project).output().unwrap();
        assert!(
            !result.status.success(),
            "corrupted {table} must be rejected"
        );
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(
            error.contains("organizer recovery record or binding is invalid"),
            "fixed recovery error is required"
        );
        assert!(!error.contains("drill-refresh") && !error.contains("drill-access"));
        sql_in(
            &project,
            &format!(
                "SET session_replication_role=replica; DELETE FROM {table}; INSERT INTO {table} SELECT * FROM recovery_saved; DROP TABLE recovery_saved"
            ),
        );
        assert_eq!(snapshot(&project, true), expected);
    }
    // Match the changed disposition in its audit too: rejection must come from
    // the restored domain evidence, rather than a stale SQL audit comparison.
    let (current, file_id, review) = &current_cases[0];
    let id = literal(&current.journal.snapshot().execution_id);
    let mut forbidden = review.snapshot().clone();
    forbidden.location.as_mut().unwrap().parent_id = "777".into();
    let mut forbidden_world = current.journal.expected(false).unwrap();
    let file = forbidden_world.get_mut(file_id).unwrap();
    file.parent_id = "777".into();
    file.name = forbidden.location.as_ref().unwrap().name.clone();
    file.mtime = forbidden.observed_mtime.clone();
    forbidden.world_hash = blake3::hash(&serde_json::to_vec(&forbidden_world).unwrap())
        .to_hex()
        .to_string();
    let changes = [
        "jsonb_set(disposition,'{version}','9')".to_owned(),
        "jsonb_set(disposition,'{review,version}','1')".into(),
        "jsonb_set(disposition,'{review,position}','\"after\"')".into(),
        "disposition #- '{review,location}'".into(),
        "jsonb_set(disposition,'{review,location,name}','\"../outside.mp4\"')".into(),
        "jsonb_set(disposition,'{review,world_hash}',to_jsonb(repeat('0',64)))".into(),
        format!(
            "jsonb_set(disposition,'{{review}}',{}::jsonb)",
            literal(json!(forbidden))
        ),
    ];
    for change in changes {
        reject_review_evidence(&project, &id, &change, &expected);
    }
    for index in [0, 2] {
        let (current, directory_id, review) = &directory_cases[index];
        let forbidden_parent = if index == 0 { "10" } else { "80" };
        let id = literal(&current.journal.snapshot().execution_id);
        let mut forbidden = review.snapshot().clone();
        forbidden.location.as_mut().unwrap().parent_id = forbidden_parent.into();
        let mut forbidden_world =
            ExecutionReview::scan_subject(&current.journal, Some(directory_id))
                .unwrap()
                .expected(true)
                .unwrap();
        let directory = forbidden_world.get_mut(directory_id).unwrap();
        directory.parent_id = forbidden_parent.into();
        directory.name = forbidden.location.as_ref().unwrap().name.clone();
        forbidden.world_hash = blake3::hash(&serde_json::to_vec(&forbidden_world).unwrap())
            .to_hex()
            .to_string();
        let mut changes = vec![
            "jsonb_set(disposition,'{review,version}','2')".to_owned(),
            "jsonb_set(disposition,'{review,position}','\"current_location\"')".into(),
            "disposition #- '{review,directory}'".into(),
            "jsonb_set(disposition,'{review,directory,source}','\"receipt\"')".into(),
            "jsonb_set(disposition,'{review,directory,id}','\"100\"')".into(),
            "jsonb_set(disposition,'{review,observed_mtime}','\"2026-12-10T00:00:00Z\"')".into(),
            "jsonb_set(disposition,'{review,location,name}','\"../outside\"')".into(),
            format!(
                "jsonb_set(disposition,'{{review}}',{}::jsonb)",
                literal(json!(forbidden))
            ),
        ];
        if index == 2 {
            changes.push("jsonb_set(jsonb_set(disposition,'{review,version}','3'),'{review,position}','\"current_directory\"')".into());
        }
        for change in changes {
            reject_review_evidence(&project, &id, &change, &expected);
        }
    }
    for (current, directory_id, review) in &contents_cases {
        let id = literal(&current.journal.snapshot().execution_id);
        let mut forbidden = review.snapshot().clone();
        let operator_directory = (review.snapshot().directory.as_ref().unwrap().source
            == vane_organizer::DirectoryIdentitySource::Operator)
            .then_some(directory_id.as_str());
        let mut forbidden_world =
            ExecutionReview::scan_subject(&current.journal, operator_directory)
                .unwrap()
                .expected(true)
                .unwrap();
        for member in forbidden.files.as_ref().unwrap() {
            let file = forbidden_world.get_mut(&member.id).unwrap();
            file.parent_id = directory_id.clone();
            file.mtime = member.mtime.clone();
        }
        // 101 is a valid baseline file, but the original command graph moves
        // it into another mkdir. A recomputed digest cannot grant membership.
        let foreign = forbidden_world.get_mut("101").unwrap();
        foreign.parent_id = directory_id.clone();
        forbidden
            .files
            .as_mut()
            .unwrap()
            .push(vane_organizer::ReviewedDirectoryFile {
                id: "101".into(),
                name: foreign.name.clone(),
                size_bytes: foreign.size_bytes.clone(),
                sha1: foreign.sha1.clone().unwrap(),
                mtime: foreign.mtime.clone(),
            });
        forbidden
            .files
            .as_mut()
            .unwrap()
            .sort_by(|a, b| a.id.cmp(&b.id));
        forbidden.world_hash = blake3::hash(&serde_json::to_vec(&forbidden_world).unwrap())
            .to_hex()
            .to_string();
        let mut changes = vec![
            "jsonb_set(disposition,'{review,version}','4')".to_owned(),
            "jsonb_set(disposition,'{review,position}','\"current_directory_location\"')".into(),
            "disposition #- '{review,files}'".into(),
            "jsonb_set(disposition,'{review,files}','[]')".into(),
            "jsonb_set(disposition,'{review,files,0,id}','\"777\"')".into(),
            "jsonb_set(disposition,'{review,files,0,name}','\"changed.mp4\"')".into(),
            "jsonb_set(disposition,'{review,files,0,size_bytes}','\"0\"')".into(),
            "jsonb_set(disposition,'{review,files,0,sha1}',to_jsonb(repeat('b',40)))".into(),
            "jsonb_set(disposition,'{review,files,0,mtime}','\"invalid\"')".into(),
            "jsonb_set(disposition,'{review,world_hash}',to_jsonb(repeat('0',64)))".into(),
            "jsonb_set(disposition,'{review,location,parent_id}','\"30\"')".into(),
            "jsonb_set(disposition,'{review,location,name}','\"Changed\"')".into(),
            format!(
                "jsonb_set(disposition,'{{review}}',{}::jsonb)",
                literal(json!(forbidden))
            ),
        ];
        if review.snapshot().directory.as_ref().unwrap().source
            == vane_organizer::DirectoryIdentitySource::Operator
        {
            changes.push("jsonb_set(disposition,'{review,directory,source}','\"receipt\"')".into());
        }
        for change in changes {
            reject_review_evidence(&project, &id, &change, &expected);
        }
    }
    for table in TABLES
        .iter()
        .filter(|table| table.starts_with("organizer_"))
    {
        let mut altered = manifest.clone();
        altered["inventory"]["organizer"][table] = json!(0);
        std::fs::write(&manifest_path, serde_json::to_vec(&altered).unwrap()).unwrap();
        let result = project
            .command(script)
            .arg("drill")
            .arg(&bundle)
            .args(["--image", &image])
            .output()
            .unwrap();
        assert!(
            !result.status.success(),
            "missing {table} count must be rejected"
        );
        assert!(String::from_utf8_lossy(&result.stderr).contains("record counts differ"));
    }
    std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert_eq!(
        snapshot(&project, false),
        expected,
        "the source backup state must remain untouched"
    );
    println!(
        "organizer restore: 18 executions, 12 dispositions, v1/v2/v3/v4/v5 reviews, unknown mkdir/move, cancellation, claims, audit and original sync runs preserved"
    );
}

fn reject_review_evidence(project: &Project, id: &str, change: &str, expected: &serde_json::Value) {
    sql_in(project, &format!("BEGIN;
            CREATE TABLE saved_dispositions AS TABLE organizer_execution_dispositions;
            CREATE TABLE saved_checkpoints AS TABLE organizer_execution_checkpoints;
            UPDATE organizer_execution_dispositions SET disposition={change} WHERE execution_id={id};
            UPDATE organizer_execution_checkpoints c SET detail_json=jsonb_build_object('disposition',d.disposition)
            FROM organizer_execution_dispositions d WHERE c.execution_id=d.execution_id AND c.revision=d.closed_revision AND d.execution_id={id}; COMMIT;"));
    let corrupted = snapshot(project, true);
    let result = verify(project).output().unwrap();
    assert!(
        !result.status.success(),
        "corrupt disposition evidence must be rejected: {change}"
    );
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("organizer recovery record or binding is invalid")
    );
    assert_eq!(
        snapshot(project, true),
        corrupted,
        "negative verification must remain read-only"
    );
    sql_in(project, "BEGIN; SET LOCAL session_replication_role=replica;
            DELETE FROM organizer_execution_dispositions; INSERT INTO organizer_execution_dispositions SELECT * FROM saved_dispositions;
            DELETE FROM organizer_execution_checkpoints; INSERT INTO organizer_execution_checkpoints SELECT * FROM saved_checkpoints;
            DROP TABLE saved_dispositions; DROP TABLE saved_checkpoints; COMMIT;");
    assert_eq!(snapshot(project, true), *expected);
}
