//! Dedicated PG18 databases and a mutable loopback provider; no real cloud calls.
use super::*;
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};
use uuid::Uuid;
use vane_core::ids::FileId;
use vane_db::repos::organizer_executions as journal;
use vane_db::repos::organizer_sync as handoffs;
use vane_organizer::{
    ExecutionCommand, ExecutionJournal, ExecutionSnapshot, OrganizerRuleConfig, RenameOperation,
    RenameStep, enums::OrganizerExecutionStatus as Status,
    enums::OrganizerStepStatus as StepStatus,
};
use vane_server::organizer_execution::{OfflineExecutionError, prepare_offline, resume_offline};
use wiremock::{Request, Respond};

#[path = "organizer_sync.rs"]
mod sync_dispatch;

#[path = "organizer_formats.rs"]
mod formats;

fn chains(fx: &Fixture) {
    *fx.storage.ancestors.lock().unwrap() = Some(vec![
        (
            "10".into(),
            vec![("0".into(), "".into()), ("10".into(), "Inbox".into())],
        ),
        (
            "20".into(),
            vec![("0".into(), "".into()), ("20".into(), "Archive".into())],
        ),
    ]);
}

#[tokio::test]
#[ignore]
async fn offline_organizer_persisted_mkdir_receipt_recovers_without_claiming_or_creating_another_id()
 {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, _, preview, hash, selected) = setup(&fx).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let p = provider(&fx, &wire, Fault::None, 0, cancel.clone(), 0).await;
        let mut stored = prepare_offline(&fx.app, preview, &hash, selected)
            .await
            .unwrap();
        let id = execution_id(&stored);
        let before = stored.journal.expected(false).unwrap();
        stored.journal.start(&before).unwrap();
        stored.revision = journal::checkpoint(
            &pool,
            &stored.plan,
            &stored.journal,
            stored.revision,
            &"0".repeat(64),
        )
        .await
        .unwrap();
        stored.journal.dispatch().unwrap();
        stored.revision = journal::checkpoint(
            &pool,
            &stored.plan,
            &stored.journal,
            stored.revision,
            &"0".repeat(64),
        )
        .await
        .unwrap();
        let Some(ExecutionCommand::CreateDirectory {
            parent_id,
            name,
            parent_step: None,
        }) = stored.journal.current()
        else {
            panic!("expected mkdir")
        };
        // Simulate success and its durable receipt, then a crash before tree verification.
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .get_mut(parent_id)
            .unwrap()
            .push(SimpleEntry {
                id: "899",
                name: name.clone(),
                is_dir: true,
                size: 0,
                pc: None,
                sha1: None,
            });
        set_dir(&fx.storage, "899", vec![]);
        stored.journal.receipt(Some("899".into())).unwrap();
        journal::checkpoint(
            &pool,
            &stored.plan,
            &stored.journal,
            stored.revision,
            &"0".repeat(64),
        )
        .await
        .unwrap();
        let result = resume_offline(&fx.app, id, cancel).await.unwrap();
        assert_eq!(result.journal.snapshot().status, Status::Completed);
        assert_eq!(
            result.journal.snapshot().steps[0].created_id.as_deref(),
            Some("899")
        );
        assert_eq!(p.calls.load(SeqCst), 5);
        assert_eq!(p.next.load(SeqCst), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
fn hashed(id: &'static str, name: &str) -> SimpleEntry {
    let mut e = sfile(id, name, 200_000_000, "pickcode-never-expose");
    e.sha1 = Some("a".repeat(40));
    e
}
async fn setup(fx: &Fixture) -> (AccountId, Uuid, Uuid, String, Vec<String>) {
    chains(fx);
    let account = create_account(&fx.app, "offline-organizer-account").await;
    sqlx::query("UPDATE accounts SET quota_config=quota_config || $2 WHERE id=$1")
        .bind(account.as_uuid())
        .bind(json!({"list_qps":100.0,"qpm":1000,"qph":10000}))
        .execute(&fx.app.pool)
        .await
        .unwrap();
    let mut config = OrganizerRuleConfig::default();
    config.filename_pipeline.steps.push(RenameStep {
        name: "自定义字幕".into(),
        enabled: true,
        operation: RenameOperation::Replace {
            pattern: "-C$".into(),
            replacement: "-字幕".into(),
            replace_all: true,
            require_match: false,
        },
    });
    let (status,rule)=admin_call(fx.app.clone(),"POST","/api/v1/organizer/rules",Some(TOKEN),Some(json!({
        "name":"offline","account_id":account.to_string(),"source_dir_id":"10","source_dir_path":"/Inbox",
        "target_dir_id":"20","target_dir_path":"/Archive","config":config
    }))).await;
    assert_eq!(status, 201, "{rule}");
    let rule = Uuid::parse_str(rule["id"].as_str().unwrap()).unwrap();
    set_dir(
        &fx.storage,
        "10",
        vec![
            hashed("100", "ABP-123-ch.mp4"),
            hashed("101", "489155.com@MUKD-586-LTX.mp4"),
            sfile("102", "readme.txt", 200, "keep"),
        ],
    );
    set_dir(
        &fx.storage,
        "20",
        vec![SimpleEntry {
            id: "80",
            name: "既有归档".into(),
            is_dir: true,
            size: 0,
            pc: None,
            sha1: None,
        }],
    );
    set_dir(&fx.storage, "80", vec![hashed("81", "unread.mp4")]);
    let (status, plan) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/organizer/rules/{rule}/plan"),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 200, "{plan}");
    let preview = Uuid::parse_str(plan["run_id"].as_str().unwrap()).unwrap();
    let hash = plan["plan_hash"].as_str().unwrap().to_owned();
    let selected = plan["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["status"] == "READY")
        .map(|i| i["item_id"].as_str().unwrap().into())
        .collect();
    (account, rule, preview, hash, selected)
}
#[derive(Clone, Copy, Debug)]
enum Fault {
    None,
    MissingReceipt,
    LostReply,
    Unchanged,
    AutomaticName(Option<&'static str>),
    ContentChanged(Option<&'static str>),
    Foreign,
    RateLimit,
    Refusal,
    RootMoved,
    SlowReply,
}
struct Provider {
    storage: Arc<MockDriver>,
    calls: AtomicUsize,
    next: AtomicUsize,
    fault: Fault,
    at: usize,
    cancel: Arc<AtomicBool>,
    cancel_at: usize,
}
fn fields(request: &Request) -> BTreeMap<String, String> {
    let body = std::str::from_utf8(&request.body).unwrap();
    let boundary = request.headers["content-type"]
        .to_str()
        .unwrap()
        .split("boundary=")
        .nth(1)
        .unwrap();
    body.split(&format!("--{boundary}"))
        .filter_map(|part| {
            let (header, body) = part.split_once("\r\n\r\n")?;
            let key = header.split("name=\"").nth(1)?.split('"').next()?;
            Some((key.into(), body.trim_end_matches("\r\n").into()))
        })
        .collect()
}
impl Respond for Provider {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let call = self.calls.fetch_add(1, SeqCst) + 1;
        let fault = if call == self.at {
            self.fault
        } else {
            Fault::None
        };
        let fields = fields(request);
        assert_eq!(request.method, "POST");
        if call == self.cancel_at {
            self.cancel.store(true, SeqCst);
        }
        if matches!(fault, Fault::RateLimit) {
            return ResponseTemplate::new(429)
                .set_body_json(json!({"state":false,"message":"secret-body"}));
        }
        if matches!(fault, Fault::Refusal) {
            return ResponseTemplate::new(200)
                .set_body_json(json!({"state":false,"code":20004,"message":"secret-body"}));
        }
        let mut dirs = self.storage.dirs.lock().unwrap();
        let mut created = None;
        if !matches!(fault, Fault::Unchanged) {
            match request.url.path() {
                "/open/folder/add" => {
                    let id = ["900", "901", "902", "903"][self.next.fetch_add(1, SeqCst)];
                    let rows = dirs.entry(fields["pid"].clone()).or_default();
                    assert!(!rows.iter().any(|e| e.name == fields["file_name"]));
                    rows.push(SimpleEntry {
                        id,
                        name: fields["file_name"].clone(),
                        is_dir: true,
                        size: 0,
                        pc: None,
                        sha1: None,
                    });
                    dirs.insert(id.into(), vec![]);
                    created = Some(id);
                }
                "/open/ufile/move" => {
                    for id in fields["file_ids"].split(',') {
                        let target = &fields["to_cid"];
                        let source = dirs
                            .iter()
                            .find_map(|(p, rows)| {
                                rows.iter().any(|e| e.id == id).then(|| p.clone())
                            })
                            .unwrap();
                        let rows = dirs.get_mut(&source).unwrap();
                        let i = rows.iter().position(|e| e.id == id).unwrap();
                        let mut moved = rows.remove(i);
                        if matches!(fault, Fault::AutomaticName(target) if target.is_none_or(|t| t == id))
                        {
                            let (stem, ext) = moved.name.rsplit_once('.').unwrap();
                            moved.name = format!("{stem}(1).{ext}");
                        }
                        if matches!(fault, Fault::ContentChanged(target) if target.is_none_or(|t| t == id))
                        {
                            moved.sha1 = Some("b".repeat(40));
                        }
                        dirs.entry(target.clone()).or_default().push(moved);
                        if matches!(fault, Fault::Foreign) {
                            dirs.get_mut(target)
                                .unwrap()
                                .push(hashed("999", "foreign.mp4"));
                        }
                    }
                }
                "/open/ufile/delete" => {
                    for id in fields["file_ids"].split(',') {
                        assert!(dirs.get(id).is_none_or(|entries| entries.is_empty()));
                        let rows = dirs.get_mut(&fields["parent_id"]).unwrap();
                        // The first read after a batch still sees the last file.
                        if fields["file_ids"].contains(',') && rows.len() == 1 {
                            self.storage
                                .stale_once
                                .lock()
                                .unwrap()
                                .insert(fields["parent_id"].clone(), rows.clone());
                        }
                        rows.remove(rows.iter().position(|e| e.id == id).unwrap());
                    }
                }
                "/open/ufile/update" => {
                    let id = &fields["file_id"];
                    let name = &fields["file_name"];
                    let rows = dirs
                        .values_mut()
                        .find(|rows| rows.iter().any(|e| e.id == id))
                        .unwrap();
                    assert!(!rows.iter().any(|e| e.id != id && &e.name == name));
                    rows.iter_mut().find(|e| e.id == id).unwrap().name = name.clone();
                }
                path => panic!("unexpected write {path}"),
            }
        }
        drop(dirs);
        if matches!(fault, Fault::RootMoved) {
            self.storage
                .ancestors
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .iter_mut()
                .find(|(id, _)| id == "20")
                .unwrap()
                .1[1]
                .1 = "MovedArchive".into();
        }
        if matches!(fault, Fault::LostReply) {
            return ResponseTemplate::new(200).set_body_string("secret-body");
        }
        if matches!(fault, Fault::MissingReceipt) {
            created = None;
        }
        let response = ResponseTemplate::new(200)
            .set_body_json(json!({"state":true,"data":created.map(|id|json!({"file_id":id}))}));
        if matches!(fault, Fault::SlowReply) {
            response.set_delay(Duration::from_secs(2))
        } else {
            response
        }
    }
}
async fn provider(
    fx: &Fixture,
    wire: &MockServer,
    fault: Fault,
    at: usize,
    cancel: Arc<AtomicBool>,
    cancel_at: usize,
) -> Arc<Provider> {
    let p = Arc::new(Provider {
        storage: fx.storage.clone(),
        calls: AtomicUsize::new(0),
        next: AtomicUsize::new(0),
        fault,
        at,
        cancel,
        cancel_at,
    });
    struct Shared(Arc<Provider>);
    impl Respond for Shared {
        fn respond(&self, r: &Request) -> ResponseTemplate {
            self.0.respond(r)
        }
    }
    Mock::given(method("POST"))
        .and(wiremock::matchers::path_regex(
            "^/open/(folder/add|ufile/(move|update|delete))$",
        ))
        .respond_with(Shared(p.clone()))
        .mount(wire)
        .await;
    p
}
fn execution_id(j: &journal::StoredExecution) -> Uuid {
    Uuid::parse_str(&j.journal.snapshot().execution_id).unwrap()
}

/// Model verified effects without HTTP to isolate the final transaction contract.
async fn model_completion(
    fx: &Fixture,
    stored: &mut journal::StoredExecution,
    stop_before_final: bool,
) {
    stored
        .journal
        .start(&stored.journal.expected(false).unwrap())
        .unwrap();
    stored.revision = journal::checkpoint(
        &fx.app.pool,
        &stored.plan,
        &stored.journal,
        stored.revision,
        &vane_server::library::revision_for_test(&fx.app),
    )
    .await
    .unwrap();
    while let Some(command) = stored.journal.current().cloned() {
        let index = stored.journal.current_index().unwrap();
        stored.journal.dispatch().unwrap();
        stored.revision = journal::checkpoint(
            &fx.app.pool,
            &stored.plan,
            &stored.journal,
            stored.revision,
            &vane_server::library::revision_for_test(&fx.app),
        )
        .await
        .unwrap();
        stored
            .journal
            .receipt(
                if matches!(command, ExecutionCommand::CreateDirectory { .. }) {
                    Some((900 + index).to_string())
                } else {
                    None
                },
            )
            .unwrap();
        stored.revision = journal::checkpoint(
            &fx.app.pool,
            &stored.plan,
            &stored.journal,
            stored.revision,
            &vane_server::library::revision_for_test(&fx.app),
        )
        .await
        .unwrap();
        stored
            .journal
            .observe_after(&stored.journal.expected(true).unwrap())
            .unwrap();
        if stop_before_final && stored.journal.snapshot().status == Status::Completed {
            return;
        }
        stored.revision = journal::checkpoint(
            &fx.app.pool,
            &stored.plan,
            &stored.journal,
            stored.revision,
            &vane_server::library::revision_for_test(&fx.app),
        )
        .await
        .unwrap();
    }
}

async fn sync_request_ids(pool: &PgPool, execution: Uuid) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT id FROM organizer_sync_requests WHERE execution_id=$1 ORDER BY directory_step",
    )
    .bind(execution)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
#[ignore]
async fn organizer_sync_handoff_commits_only_with_the_final_verified_checkpoint() {
    event_cases::with_event_database(|pool| async move {
        let (fx,_) = fixture_with(&pool,|w|Box::pin(mount_instant_flow(w))).await;
        let (_,_,preview,hash,selected) = setup(&fx).await;
        let mut stored = prepare_offline(&fx.app,preview,&hash,selected).await.unwrap();
        let id = execution_id(&stored);
        assert!(sync_request_ids(&pool,id).await.is_empty());
        model_completion(&fx,&mut stored,true).await;
        let before = journal::get(&pool,id).await.unwrap().unwrap();
        assert_eq!(before.journal.snapshot().status,Status::Running);
        assert!(sync_request_ids(&pool,id).await.is_empty());
        // Force a request insert failure: completed state and audit must roll back too.
        sqlx::query("ALTER TABLE organizer_sync_requests ADD CONSTRAINT handoff_test_reject CHECK(false) NOT VALID").execute(&pool).await.unwrap();
        assert!(journal::checkpoint(&pool,&stored.plan,&stored.journal,stored.revision, &"0".repeat(64)).await.is_err());
        assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().revision,before.revision);
        let completions: i64 = sqlx::query_scalar("SELECT count(*) FROM organizer_sync_completions").fetch_one(&pool).await.unwrap();
        assert_eq!(completions,0);
        sqlx::query("ALTER TABLE organizer_sync_requests DROP CONSTRAINT handoff_test_reject").execute(&pool).await.unwrap();
        let revision = journal::checkpoint(&pool,&stored.plan,&stored.journal,stored.revision, &"0".repeat(64)).await.unwrap();
        let requests = sync_request_ids(&pool,id).await;
        assert_eq!(requests.len(),2);
        for request in &requests {
            let saved = handoffs::get(&pool,*request).await.unwrap().unwrap();
            assert_eq!(saved.status,vane_organizer::enums::OrganizerSyncStatus::Skipped);
            assert_eq!(saved.issue_code.as_deref(),Some("offline_execution"));
        }
        assert!(handoffs::due(&pool,32).await.unwrap().is_empty());
        assert!(journal::checkpoint(&pool,&stored.plan,&stored.journal,revision, &"0".repeat(64)).await.is_err());
        assert_eq!(sync_request_ids(&pool,id).await,requests);
        assert_eq!(journal::get(&pool,id).await.unwrap().unwrap().revision,revision);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_sync_handoff_captures_ownership_and_rejects_tampering_after_rule_edits() {
    event_cases::with_event_database(|pool| async move {
        let (fx,_) = fixture_with(&pool,|w|Box::pin(mount_instant_flow(w))).await;
        let (account,rule,preview,hash,selected) = setup(&fx).await;
        let task = vane_library::entity::SyncTask::create("archive",account,FileId::new("20").unwrap(),"/Archive",&format!("{}/archive-sync",fx.root()),&[],240).unwrap();
        sync_tasks::insert(&pool,&task).await.unwrap();
        // Disabled tasks are captured as pending; dispatch must wait, never force.
        sqlx::query("UPDATE sync_tasks SET enabled=false WHERE id=$1").bind(task.id().as_uuid()).execute(&pool).await.unwrap();
        let mut stored = prepare_offline(&fx.app,preview,&hash,selected).await.unwrap();
        let id = execution_id(&stored);
        sqlx::query("UPDATE organizer_executions SET environment='OPEN115' WHERE id=$1").bind(id).execute(&pool).await.unwrap();
        model_completion(&fx,&mut stored,false).await;
        let requests = sync_request_ids(&pool,id).await;
        assert_eq!(requests.len(),2);
        for request in &requests {
            let saved = handoffs::get(&pool,*request).await.unwrap().unwrap();
            assert_eq!(saved.status,vane_organizer::enums::OrganizerSyncStatus::Pending);
            let binding = saved.handoff.snapshot().task.as_ref().unwrap();
            assert_eq!(binding.task_id,task.id().to_string());
            assert_eq!(binding.root_path,"/Archive");
        }
        // Later preferences cannot silently change the captured authorization.
        sqlx::query("UPDATE organizer_rules SET auto_trigger_sync=false,target_dir_path='/Later' WHERE id=$1").bind(rule).execute(&pool).await.unwrap();
        let saved = handoffs::get(&pool,requests[0]).await.unwrap().unwrap();
        assert!(saved.completion.snapshot().rule.auto_trigger_sync);
        assert_eq!(saved.completion.snapshot().rule.target_dir_path,"/Archive");
        assert_eq!(saved.handoff.directory().absolute_path,format!("/Archive/{}",saved.handoff.directory().name));
        handoffs::defer(&pool,&saved.handoff,false,"task_disabled").await.unwrap();
        assert_eq!(handoffs::get(&pool,requests[0]).await.unwrap().unwrap().status,vane_organizer::enums::OrganizerSyncStatus::Pending);
        sqlx::query("UPDATE organizer_sync_requests SET relative_path='OTHER' WHERE id=$1").bind(requests[0]).execute(&pool).await.unwrap();
        assert!(handoffs::get(&pool,requests[0]).await.is_err());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_sync_handoff_accepts_only_its_exact_run_and_retains_the_audit() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (account, _, preview, hash, selected) = setup(&fx).await;
        let task = vane_library::entity::SyncTask::create(
            "archive",
            account,
            FileId::new("20").unwrap(),
            "/Archive",
            &format!("{}/archive-sync", fx.root()),
            &[],
            240,
        )
        .unwrap();
        sync_tasks::insert(&pool, &task).await.unwrap();
        let mut stored = prepare_offline(&fx.app, preview, &hash, selected)
            .await
            .unwrap();
        let id = execution_id(&stored);
        sqlx::query("UPDATE organizer_executions SET environment='OPEN115' WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        model_completion(&fx, &mut stored, false).await;
        let request = sync_request_ids(&pool, id).await[0];
        let saved = handoffs::get(&pool, request).await.unwrap().unwrap();
        assert!(handoffs::accept(&pool, &saved.handoff).await.is_err());
        let binding = saved.handoff.snapshot().task.as_ref().unwrap();
        let run_id = vane_core::ids::SyncRunId::from_uuid(request);
        sync_runs::start_path_request(
            &pool,
            task.id(),
            run_id,
            &binding.relative_path,
            &saved.handoff.directory().directory_id,
            &json!({"target":binding.relative_path}),
        )
        .await
        .unwrap();
        handoffs::accept(&pool, &saved.handoff).await.unwrap();
        let accepted = handoffs::get(&pool, request).await.unwrap().unwrap();
        assert_eq!(
            accepted.status,
            vane_organizer::enums::OrganizerSyncStatus::Accepted
        );
        assert_eq!(accepted.sync_run_id, Some(request));
        sync_runs::finish(
            &pool,
            run_id,
            SyncRunStatus::Completed,
            None,
            &json!({}),
            None,
        )
        .await
        .unwrap();
        sqlx::query("UPDATE sync_runs SET finished_at=now()-interval '10 days' WHERE id=$1")
            .bind(request)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(sync_runs::prune_history(&pool, 1, 1).await.unwrap(), 0);
        assert!(handoffs::get(&pool, request).await.unwrap().is_some());
        // A completed run alone does not settle durable requests or siblings.
        let url = format!("/api/v1/sync-tasks/{}", task.id());
        assert_eq!(admin_call(fx.app.clone(),"DELETE",&url,Some(TOKEN),None).await.0,409);
        let requests = sync_request_ids(&pool, id).await;
        for other in &requests {
            if *other != request {
                let pending = handoffs::get(&pool,*other).await.unwrap().unwrap();
                let path = &pending.handoff.snapshot().task.as_ref().unwrap().relative_path;
                let run = vane_core::ids::SyncRunId::from_uuid(*other);
                sync_runs::start_path_request(&pool,task.id(),run,path,&pending.handoff.directory().directory_id,&json!({"target":path})).await.unwrap();
                handoffs::accept(&pool,&pending.handoff).await.unwrap();
                sync_runs::finish(&pool,run,SyncRunStatus::Completed,None,&json!({}),None).await.unwrap();
            }
            sqlx::query("UPDATE library_requests SET status='succeeded',run_id=id WHERE id=$1").bind(other).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO organizer_task_claims(execution_id,task_id) VALUES($1,$2) ON CONFLICT DO NOTHING").bind(id).bind(task.id().as_uuid()).execute(&pool).await.unwrap();
        // Captured ownership and audit cannot disappear through task deletion.
        let (status, body) = admin_call(
            fx.app.clone(),
            "DELETE",
            &format!("/api/v1/sync-tasks/{}", task.id()),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 204, "{body}");
        assert!(sync_tasks::get(&pool, task.id()).await.unwrap().is_none());
        for archived in requests {
            let row = handoffs::get(&pool, archived).await.unwrap().unwrap();
            assert_eq!(row.sync_run_id,Some(archived));
            assert_eq!(sqlx::query_scalar::<_,String>("SELECT archived_result FROM organizer_sync_requests WHERE id=$1").bind(archived).fetch_one(&pool).await.unwrap(),"COMPLETED");
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn offline_organizer_nested_downloads_keep_residue_and_unknown_directories_are_not_followed()
{
    for foreign in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            let (_, rule, _, _, _) = setup(&fx).await;
            let directory = |id, name: &str| SimpleEntry {
                id,
                name: name.into(),
                is_dir: true,
                size: 0,
                pc: None,
                sha1: None,
            };
            set_dir(
                &fx.storage,
                "10",
                vec![
                    directory("50", "ABP-123-ch"),
                    directory("51", "MUKD-586-LTX"),
                ],
            );
            set_dir(
                &fx.storage,
                "50",
                vec![
                    hashed("100", "ABP-123-ch.mp4"),
                    sfile("102", "readme.txt", 200, "keep"),
                ],
            );
            set_dir(
                &fx.storage,
                "51",
                vec![
                    hashed("101", "489155.com@MUKD-586-LTX.mp4"),
                    sfile("103", "small.mp4", 2_000_000, "keep"),
                ],
            );
            let (status, preview) = admin_call(
                fx.app.clone(),
                "POST",
                &format!("/api/v1/organizer/rules/{rule}/plan"),
                Some(TOKEN),
                None,
            )
            .await;
            assert_eq!(status, 200, "{preview}");
            let run = Uuid::parse_str(preview["run_id"].as_str().unwrap()).unwrap();
            let selected = preview["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["item_id"].as_str().unwrap().into())
                .collect();
            let stored = prepare_offline(
                &fx.app,
                run,
                preview["plan_hash"].as_str().unwrap(),
                selected,
            )
            .await
            .unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let p = provider(&fx, &wire, Fault::None, 0, cancel.clone(), 0).await;
            if foreign {
                fx.storage
                    .dirs
                    .lock()
                    .unwrap()
                    .get_mut("10")
                    .unwrap()
                    .push(directory("777", "foreign"));
                set_dir(&fx.storage, "777", vec![hashed("778", "outside.mp4")]);
            }
            let result = resume_offline(&fx.app, execution_id(&stored), cancel)
                .await
                .unwrap();
            if foreign {
                assert_eq!(result.journal.snapshot().status, Status::NeedsReview);
                assert_eq!(p.calls.load(SeqCst), 0);
                assert!(
                    !fx.storage
                        .listing_calls
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|(id, _, _)| id == "777")
                );
            } else {
                assert_eq!(result.journal.snapshot().status, Status::Completed);
                assert_eq!(p.calls.load(SeqCst), 6);
                let dirs = fx.storage.dirs.lock().unwrap();
                assert_eq!(dirs["10"].len(), 2);
                assert_eq!(dirs["50"][0].id, "102");
                assert_eq!(dirs["51"][0].id, "103");
            }
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn offline_organizer_completes_custom_pipeline_keep_and_http_execute_respects_maintenance() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, rule, preview, hash, selected) = setup(&fx).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let p = provider(&fx, &wire, Fault::None, 0, cancel.clone(), 0).await;
        vane_db::repos::recovery::pause(&pool).await.unwrap();
        let (status, error) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/runs/{preview}/execute"),
            Some(TOKEN),
            Some(json!({"plan_hash":hash,"selected_item_ids":selected})),
        )
        .await;
        assert_eq!(status, 409);
        assert_eq!(error["error"]["code"], "recovery_held");
        vane_db::repos::recovery::resume(&pool).await.unwrap();
        assert_eq!(p.calls.load(SeqCst), 0);
        let stored = prepare_offline(&fx.app, preview, &hash, selected.clone())
            .await
            .unwrap();
        assert_eq!(stored.journal.snapshot().status, Status::Pending);
        fx.storage.listing_paths.store(true, SeqCst);
        fx.storage.ancestor_calls.lock().unwrap().clear();
        fx.storage.listing_calls.lock().unwrap().clear();
        let result = resume_offline(&fx.app, execution_id(&stored), cancel)
            .await
            .unwrap();
        assert_eq!(result.journal.snapshot().status, Status::Completed);
        // Resuming a released reservation still performs a cold scan. Only
        // the two destination listings follow the six ordinary writes.
        assert_eq!(fx.storage.ancestor_calls.lock().unwrap().len(), 4);
        assert_eq!(fx.storage.listing_calls.lock().unwrap().len(), 4);
        assert_eq!(p.calls.load(SeqCst), 6);
        assert_eq!(fx.storage.dirs.lock().unwrap()["10"][0].id, "102");
        {
            let dirs = fx.storage.dirs.lock().unwrap();
            assert!(
                dirs["900"]
                    .iter()
                    .chain(dirs["901"].iter())
                    .any(|e| e.name == "ABP-123-字幕.mp4")
            );
        }
        assert!(
            !fx.storage
                .listing_calls
                .lock()
                .unwrap()
                .iter()
                .any(|(id, _, _)| id == "80")
        );
        assert!(fx.storage.download_calls().is_empty());
        assert!(matches!(
            prepare_offline(&fx.app, preview, &hash, selected).await,
            Err(OfflineExecutionError::AlreadyStarted)
        ));
        resume_offline(
            &fx.app,
            execution_id(&result),
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .unwrap();
        assert_eq!(p.calls.load(SeqCst), 6);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "DELETE",
                &format!("/api/v1/organizer/rules/{rule}"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            204
        );
        assert!(
            vane_db::repos::organizer::get(&pool, rule)
                .await
                .unwrap()
                .unwrap()
                .retired_at
                .is_some()
        );
        assert_eq!(
            journal::get(&pool, execution_id(&result))
                .await
                .unwrap()
                .unwrap()
                .journal
                .hash()
                .unwrap(),
            result.journal.hash().unwrap()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn offline_organizer_cancel_during_write_verifies_then_resumes_without_repeating_steps() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, _, preview, hash, selected) = setup(&fx).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let p = provider(&fx, &wire, Fault::None, 0, cancel.clone(), 2).await;
        let stored = prepare_offline(&fx.app, preview, &hash, selected)
            .await
            .unwrap();
        let result = resume_offline(&fx.app, execution_id(&stored), cancel.clone())
            .await
            .unwrap();
        assert_eq!(result.journal.snapshot().status, Status::Cancelled);
        assert_eq!(
            result.journal.snapshot().steps[1].status,
            StepStatus::Verified
        );
        assert_eq!(p.calls.load(SeqCst), 2);
        cancel.store(false, SeqCst);
        let result = resume_offline(&fx.app, execution_id(&stored), cancel)
            .await
            .unwrap();
        assert_eq!(result.journal.snapshot().status, Status::Completed);
        assert_eq!(p.calls.load(SeqCst), 6);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn offline_organizer_uncertain_mkdir_is_never_claimed_or_replayed() {
    for fault in [Fault::MissingReceipt, Fault::LostReply] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            let (_, _, preview, hash, selected) = setup(&fx).await;
            let cancel = Arc::new(AtomicBool::new(false));
            let p = provider(&fx, &wire, fault, 1, cancel.clone(), 0).await;
            let stored = prepare_offline(&fx.app, preview, &hash, selected)
                .await
                .unwrap();
            let result = resume_offline(&fx.app, execution_id(&stored), cancel.clone())
                .await
                .unwrap();
            assert_eq!(result.journal.snapshot().status, Status::NeedsReview);
            assert_eq!(p.calls.load(SeqCst), 1);
            assert!(result.journal.snapshot().steps[0].created_id.is_none());
            let result = resume_offline(&fx.app, execution_id(&stored), cancel)
                .await
                .unwrap();
            assert_eq!(result.journal.snapshot().status, Status::NeedsReview);
            assert_eq!(p.calls.load(SeqCst), 1);
            assert_eq!(fx.storage.dirs.lock().unwrap()["10"].len(), 3);
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn offline_organizer_lost_reply_and_false_success_never_replay_the_move() {
    for fault in [Fault::LostReply, Fault::Unchanged] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            let (_, _, preview, hash, selected) = setup(&fx).await;
            let cancel = Arc::new(AtomicBool::new(false));
            let p = provider(&fx, &wire, fault, 2, cancel.clone(), 0).await;
            let stored = prepare_offline(&fx.app, preview, &hash, selected)
                .await
                .unwrap();
            let result = resume_offline(&fx.app, execution_id(&stored), cancel.clone())
                .await
                .unwrap();
            assert_eq!(result.journal.snapshot().status, Status::NeedsReview);
            // A missing response stops at once. A successful response with
            // no effect is discovered only at final verification.
            let lost = matches!(fault, Fault::LostReply);
            assert_eq!(p.calls.load(SeqCst), if lost { 2 } else { 6 });
            assert!(
                sync_request_ids(&pool, execution_id(&stored))
                    .await
                    .is_empty()
            );
            let result = resume_offline(&fx.app, execution_id(&stored), cancel)
                .await
                .unwrap();
            if lost {
                assert_eq!(result.journal.snapshot().status, Status::Completed);
                assert_eq!(p.calls.load(SeqCst), 6);
            } else {
                assert_eq!(result.journal.snapshot().status, Status::NeedsReview);
                assert_eq!(p.calls.load(SeqCst), 6);
                assert!(
                    sync_request_ids(&pool, execution_id(&stored))
                        .await
                        .is_empty()
                );
            }
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn offline_organizer_final_observation_rejects_wrong_content_and_moved_roots_without_replay()
{
    for fault in [
        Fault::AutomaticName(None),
        Fault::ContentChanged(None),
        Fault::Foreign,
        Fault::RootMoved,
    ] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
            fx.storage.listing_paths.store(true, SeqCst);
            let (_, _, preview, hash, selected) = setup(&fx).await;
            let cancel = Arc::new(AtomicBool::new(false));
            let p = provider(&fx, &wire, fault, 2, cancel.clone(), 0).await;
            let stored = prepare_offline(&fx.app, preview, &hash, selected)
                .await
                .unwrap();
            let result = resume_offline(&fx.app, execution_id(&stored), cancel.clone())
                .await
                .unwrap();
            let expected = if matches!(fault, Fault::AutomaticName(_)) {
                // The planned ID-based rename corrects the intermediate name.
                Status::Completed
            } else {
                Status::NeedsReview
            };
            assert_eq!(result.journal.snapshot().status, expected);
            assert_eq!(p.calls.load(SeqCst), 6);
            let result = resume_offline(&fx.app, execution_id(&stored), cancel)
                .await
                .unwrap();
            assert_eq!(result.journal.snapshot().status, expected);
            assert_eq!(p.calls.load(SeqCst), 6);
            assert!(
                fx.storage.dirs.lock().unwrap()["10"]
                    .iter()
                    .any(|e| e.id == "102")
            );
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn offline_organizer_rate_limit_pauses_and_definitive_refusal_is_terminal() {
    for fault in [Fault::RateLimit, Fault::Refusal] {
        event_cases::with_event_database(move |pool|async move {
            let (fx,wire)=fixture_with(&pool,|w|Box::pin(mount_instant_flow(w))).await;
            let (account,_,preview,hash,selected)=setup(&fx).await;
            let cancel=Arc::new(AtomicBool::new(false));let p=provider(&fx,&wire,fault,1,cancel.clone(),0).await;
            let stored=prepare_offline(&fx.app,preview,&hash,selected).await.unwrap();
            let result=resume_offline(&fx.app,execution_id(&stored),cancel.clone()).await.unwrap();
            let expected=if matches!(fault,Fault::RateLimit) {Status::PausedRateLimit} else {Status::Failed};
            assert_eq!(result.journal.snapshot().status,expected);assert_eq!(p.calls.load(SeqCst),1);
            if matches!(fault,Fault::RateLimit) {
                // Explicit test clock recovery, only this disposable account.
                fx.app.governor.align_cooldowns(fx.app.governor.observe_cooldowns(account),None,None);
                sqlx::query("UPDATE account_quota_states SET sync_cooldown_until=NULL,playback_cooldown_until=NULL WHERE account_id=$1").bind(account.as_uuid()).execute(&pool).await.unwrap();
            }
            let result=resume_offline(&fx.app,execution_id(&stored),cancel).await.unwrap();
            if matches!(fault,Fault::RateLimit) {assert_eq!(result.journal.snapshot().status,Status::Completed);assert_eq!(p.calls.load(SeqCst),7);}
            else {assert_eq!(result.journal.snapshot().status,Status::Failed);assert_eq!(p.calls.load(SeqCst),1);}
            fx.app.shutdown(Duration::from_secs(1)).await;
        }).await;
    }
}

#[tokio::test]
#[ignore]
async fn offline_organizer_crash_after_dispatch_and_effect_recovers_without_replay() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, _, preview, hash, selected) = setup(&fx).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let p = provider(&fx, &wire, Fault::SlowReply, 2, cancel.clone(), 0).await;
        let stored = prepare_offline(&fx.app, preview, &hash, selected)
            .await
            .unwrap();
        let id = execution_id(&stored);
        let app = fx.app.clone();
        let handle = tokio::spawn(async move { resume_offline(&app, id, cancel).await });
        assert!(
            until(
                || async {
                    p.calls.load(SeqCst) == 2 && !fx.storage.dirs.lock().unwrap()["900"].is_empty()
                },
                Duration::from_secs(10)
            )
            .await
        );
        handle.abort();
        let _ = handle.await;
        let saved = journal::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(
            saved.journal.snapshot().steps[1].status,
            StepStatus::InFlight
        );
        assert!(!saved.journal.snapshot().steps[1].accepted);
        let result = resume_offline(&fx.app, id, Arc::new(AtomicBool::new(false)))
            .await
            .unwrap();
        assert_eq!(result.journal.snapshot().status, Status::Completed);
        assert_eq!(p.calls.load(SeqCst), 6);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn offline_organizer_cas_tamper_rule_changes_and_locks_are_fenced() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, rule, preview, hash, selected) = setup(&fx).await;
        let cancel = Arc::new(AtomicBool::new(false));
        let p = provider(&fx, &wire, Fault::None, 0, cancel.clone(), 0).await;
        let guard = PgAdvisoryLockGuard::acquire(&pool, LockDomain::Organizer, rule)
            .await
            .unwrap();
        assert!(matches!(
            prepare_offline(&fx.app, preview, &hash, selected.clone()).await,
            Err(OfflineExecutionError::Busy)
        ));
        guard.unlock().await.unwrap();
        let guard = PgAdvisoryLockGuard::acquire(&pool, LockDomain::SyncRoots, Uuid::nil())
            .await
            .unwrap();
        assert!(matches!(
            prepare_offline(&fx.app, preview, &hash, selected.clone()).await,
            Err(OfflineExecutionError::Busy)
        ));
        guard.unlock().await.unwrap();
        let mut stored = prepare_offline(&fx.app, preview, &hash, selected)
            .await
            .unwrap();
        let id = execution_id(&stored);
        let old = stored.journal.clone();
        let world = stored.journal.expected(false).unwrap();
        stored.journal.start(&world).unwrap();
        stored.revision =
            journal::checkpoint(&pool, &stored.plan, &stored.journal, 0, &"0".repeat(64))
                .await
                .unwrap();
        assert!(
            journal::checkpoint(&pool, &stored.plan, &old, 0, &"0".repeat(64))
                .await
                .is_err()
        );
        assert!(
            journal::checkpoint(&pool, &stored.plan, &old, stored.revision, &"0".repeat(64))
                .await
                .is_err()
        );
        sqlx::query("UPDATE organizer_executions SET state_hash=repeat('b',64) WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(journal::get(&pool, id).await.is_err());
        sqlx::query("UPDATE organizer_executions SET state_hash=$2 WHERE id=$1")
            .bind(id)
            .bind(stored.journal.hash().unwrap())
            .execute(&pool)
            .await
            .unwrap();
        let (status, _) = admin_call(
            fx.app.clone(),
            "PATCH",
            &format!("/api/v1/organizer/rules/{rule}"),
            Some(TOKEN),
            Some(json!({"name":"edited"})),
        )
        .await;
        // The editor must preserve restart eligibility. Simulate an out-of-band
        // change separately so the recovery fence is still exercised.
        assert_eq!(status, 409);
        sqlx::query("UPDATE organizer_rules SET name='edited' WHERE id=$1")
            .bind(rule)
            .execute(&pool)
            .await
            .unwrap();
        let result = resume_offline(&fx.app, id, cancel).await.unwrap();
        assert_eq!(result.journal.snapshot().status, Status::NeedsReview);
        assert_eq!(
            result.journal.snapshot().failure.as_deref(),
            Some("root_changed")
        );
        assert_eq!(p.calls.load(SeqCst), 0);
        let snapshot: ExecutionSnapshot =
            serde_json::from_value(serde_json::to_value(result.journal.snapshot()).unwrap())
                .unwrap();
        assert!(ExecutionJournal::restore(&result.plan, snapshot).is_ok());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

async fn wait_execution(fx: &Fixture, id: Uuid) -> journal::StoredExecution {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if fx.app.runs.active() == 0 {
                // Read after the worker exits: it can commit its final
                // checkpoint between an earlier query and the active check.
                return journal::get(&fx.app.pool, id).await.unwrap().unwrap();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}
async fn start_live(fx: &Fixture, preview: Uuid, hash: &str, selected: Vec<String>) -> Uuid {
    let (status, value) = admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/organizer/runs/{preview}/execute"),
        Some(TOKEN),
        Some(json!({"plan_hash":hash,"selected_item_ids":selected})),
    )
    .await;
    assert_eq!(status, 202, "{value}");
    assert_eq!(value["environment"], "OPEN115");
    Uuid::parse_str(value["execution_id"].as_str().unwrap()).unwrap()
}

#[tokio::test]
#[ignore]
async fn organizer_execution_api_consumes_preview_once_and_commits_an_ordered_audit() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, rule, preview, hash, selected) = setup(&fx).await;
        let p = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;

        fx.storage.listing_paths.store(true, SeqCst);
        fx.storage.ancestor_calls.lock().unwrap().clear();
        fx.storage.listing_calls.lock().unwrap().clear();
        let id = start_live(&fx, preview, &hash, selected.clone()).await;
        let (status, _) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/runs/{preview}/execute"),
            Some(TOKEN),
            Some(json!({"plan_hash":hash,"selected_item_ids":selected})),
        )
        .await;
        assert_eq!(status, 409);
        let result = wait_execution(&fx, id).await;
        assert_eq!(result.journal.snapshot().status, Status::Completed);
        assert_eq!(p.calls.load(SeqCst), 6);
        assert!(fx.storage.ancestor_calls.lock().unwrap().is_empty());
        assert_eq!(
            fx.storage
                .listing_calls
                .lock()
                .unwrap()
                .iter()
                .map(|(id, _, _)| id.as_str())
                .collect::<Vec<_>>(),
            ["10", "20", "900", "901"]
        );
        let (status, value) = admin_call(
            fx.app.clone(),
            "GET",
            &format!("/api/v1/organizer/executions?rule_id={rule}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(value["executions"][0]["execution_id"], id.to_string());
        let (status, _) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/executions/{id}/resume"),
            Some(TOKEN),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, 409);
        assert_eq!(p.calls.load(SeqCst), 6);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_execution_api_persists_cancel_then_explicitly_resumes_after_verification() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, _, preview, hash, selected) = setup(&fx).await;
        let p = provider(
            &fx,
            &wire,
            Fault::SlowReply,
            1,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;

        let id = start_live(&fx, preview, &hash, selected).await;
        tokio::time::timeout(Duration::from_secs(10), async {
            while p.calls.load(SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        for _ in 0..2 {
            let (status, value) = admin_call(
                fx.app.clone(),
                "POST",
                &format!("/api/v1/organizer/executions/{id}/cancel"),
                Some(TOKEN),
                Some(json!({})),
            )
            .await;
            assert_eq!(status, 200);
            assert_eq!(value["cancel_requested"], true);
        }
        let result = wait_execution(&fx, id).await;
        assert_eq!(result.journal.snapshot().status, Status::Cancelled);
        assert!(result.cancel_requested);
        assert_eq!(p.calls.load(SeqCst), 1);
        assert_eq!(
            result.journal.snapshot().steps[0].status,
            StepStatus::Verified
        );
        vane_db::repos::recovery::pause(&pool).await.unwrap();
        let (status, _) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/executions/{id}/resume"),
            Some(TOKEN),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, 409);
        assert_eq!(p.calls.load(SeqCst), 1);
        vane_db::repos::recovery::resume(&pool).await.unwrap();
        let (status, _) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/executions/{id}/resume"),
            Some(TOKEN),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, 202);
        assert_eq!(
            wait_execution(&fx, id).await.journal.snapshot().status,
            Status::Completed
        );
        assert_eq!(p.calls.load(SeqCst), 6);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_execution_api_recovers_a_lost_move_reply_without_replaying_it() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, _, preview, hash, selected) = setup(&fx).await;
        let p = provider(
            &fx,
            &wire,
            Fault::LostReply,
            2,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;

        let id = start_live(&fx, preview, &hash, selected).await;
        let result = wait_execution(&fx, id).await;
        assert_eq!(result.journal.snapshot().status, Status::NeedsReview);
        assert_eq!(
            result.journal.snapshot().steps[1].status,
            StepStatus::InFlight
        );
        assert_eq!(p.calls.load(SeqCst), 2);
        let (status, _) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/executions/{id}/resume"),
            Some(TOKEN),
            Some(json!({})),
        )
        .await;
        assert_eq!(status, 202);
        assert_eq!(
            wait_execution(&fx, id).await.journal.snapshot().status,
            Status::Completed
        );
        assert_eq!(p.calls.load(SeqCst), 6);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_execution_cancel_after_quota_admission_withdraws_only_the_unsent_dispatch() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, _, preview, hash, selected) = setup(&fx).await;
        let p = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;

        let reservation =
            vane_server::organizer_execution::prepare_live(&fx.app, preview, &hash, selected)
                .await
                .unwrap();
        let id = execution_id(reservation.stored());
        let entered = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let reservation = reservation.with_admission_gate(entered.clone(), resume.clone());
        let app = fx.app.clone();
        let worker = tokio::spawn(async move {
            reservation
                .execute(&app, Arc::new(AtomicBool::new(false)))
                .await
        });
        tokio::time::timeout(Duration::from_secs(20), entered.notified())
            .await
            .unwrap();
        assert_eq!(
            journal::get(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .journal
                .snapshot()
                .steps[0]
                .status,
            StepStatus::InFlight
        );
        assert_eq!(p.calls.load(SeqCst), 0);
        journal::request_cancel(&pool, id).await.unwrap();
        resume.notify_one();
        let result = worker.await.unwrap().unwrap();
        assert_eq!(result.journal.snapshot().status, Status::Cancelled);
        assert_eq!(
            result.journal.snapshot().steps[0].status,
            StepStatus::Pending
        );
        assert_eq!(p.calls.load(SeqCst), 0);
        assert!(matches!(
            resume_offline(&fx.app, id, Arc::new(AtomicBool::new(false))).await,
            Err(OfflineExecutionError::EnvironmentChanged)
        ));
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_move_to_trash_dir_executes_archive_and_moves_source_folder_to_trash() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let account = fx.insert_account("trash-exec").await;
        sqlx::query("UPDATE accounts SET quota_config=quota_config || $2 WHERE id=$1")
            .bind(account.as_uuid())
            .bind(json!({"list_qps":100.0,"qpm":1000,"qph":10000}))
            .execute(&fx.app.pool)
            .await
            .unwrap();
        *fx.storage.ancestors.lock().unwrap() = Some(vec![
            (
                "10".into(),
                vec![("0".into(), "".into()), ("10".into(), "Inbox".into())],
            ),
            (
                "20".into(),
                vec![("0".into(), "".into()), ("20".into(), "Archive".into())],
            ),
            (
                "30".into(),
                vec![("0".into(), "".into()), ("30".into(), "Trash".into())],
            ),
        ]);
        set_dir(
            &fx.storage,
            "10",
            vec![SimpleEntry {
                id: "50",
                name: "ABP-123".into(),
                is_dir: true,
                size: 0,
                pc: None,
                sha1: None,
            }],
        );
        set_dir(
            &fx.storage,
            "50",
            vec![
                hashed("100", "ABP-123-ch.mp4"),
                sfile("101", "notes.txt", 32, "pickcode-notes"),
            ],
        );
        set_dir(&fx.storage, "20", vec![]);
        set_dir(&fx.storage, "30", vec![]);
        let config = OrganizerRuleConfig {
            cleanup_mode: vane_organizer::CleanupMode::MoveToTrashDir,
            ..Default::default()
        };
        let (status, created) = admin_call(
            fx.app.clone(),
            "POST",
            "/api/v1/organizer/rules",
            Some(TOKEN),
            Some(json!({
                "name": "trash-rule",
                "account_id": account.to_string(),
                "source_dir_id": "10",
                "source_dir_path": "/Inbox",
                "target_dir_id": "20",
                "target_dir_path": "/Archive",
                "trash_dir_id": "30",
                "trash_dir_path": "/Trash",
                "config": config,
            })),
        )
        .await;
        assert_eq!(status, 201, "{created}");
        let rule = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
        let (status, plan) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("/api/v1/organizer/rules/{rule}/plan"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200, "{plan}");
        let preview = Uuid::parse_str(plan["run_id"].as_str().unwrap()).unwrap();
        let hash = plan["plan_hash"].as_str().unwrap().to_owned();
        let selected: Vec<String> = plan["execution_supported_item_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(selected.len(), 1);
        let p = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;

        let id = start_live(&fx, preview, &hash, selected).await;
        let result = wait_execution(&fx, id).await;
        assert_eq!(
            result.journal.snapshot().status,
            Status::Completed,
            "{:?}",
            result.journal.snapshot().failure
        );
        // mkdir archive + move video + rename video + move leftover source folder to trash = 4 writes.
        assert_eq!(p.calls.load(SeqCst), 4);
        {
            let dirs = fx.storage.dirs.lock().unwrap();
            assert!(dirs["10"].is_empty(), "inbox should be clean");
            assert_eq!(dirs["30"].len(), 1);
            assert_eq!(dirs["30"][0].id, "50");
            assert_eq!(dirs["50"].len(), 1);
            assert_eq!(dirs["50"][0].name, "notes.txt");
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn retiring_rule_keeps_unknown_write_and_claims_and_allows_abandon_without_resume() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (account, rule, preview, hash, selected) = setup(&fx).await;
        let local=format!("{}/claim",fx.root());
        std::fs::create_dir_all(&local).unwrap();
        let (status,body)=admin_call(fx.app.clone(),"POST","/api/v1/sync-tasks",Some(TOKEN),Some(json!({"name":"archive-claim","account_id":account.to_string(),"remote_root_id":"20","remote_root_path":"/Archive","local_root":local}))).await;
        assert_eq!(status,201,"{body}");
        let task=TaskId::from_uuid(Uuid::parse_str(body["id"].as_str().unwrap()).unwrap());
        let stored=prepare_offline(&fx.app,preview,&hash,selected).await.unwrap();
        let (_, plan) = vane_db::repos::organizer::get_plan(&pool, preview)
            .await
            .unwrap()
            .unwrap();
        let id=execution_id(&stored);
        let mut journal=stored.journal;
        sqlx::query("UPDATE organizer_executions SET environment='OPEN115' WHERE id=$1").bind(id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO organizer_task_claims(execution_id,task_id) VALUES($1,$2)").bind(id).bind(task.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO organizer_claim_scopes(execution_id,account_id,root_id,root_path) SELECT $1,account_id,target_dir_id,target_dir_path FROM organizer_rules WHERE id=$2").bind(id).bind(rule).execute(&pool).await.unwrap();
        journal.start(&journal.expected(false).unwrap()).unwrap();
        let revision = journal::checkpoint(&pool, &plan, &journal, 0, &"0".repeat(64))
            .await
            .unwrap();
        journal.dispatch().unwrap();
        let revision = journal::checkpoint(&pool, &plan, &journal, revision, &"0".repeat(64))
            .await
            .unwrap();

        assert!(journal::blocks_task(&pool, task.as_uuid()).await.unwrap());
        let (status, error) = admin_call(
            fx.app.clone(),
            "DELETE",
            &format!("/api/v1/organizer/rules/{rule}"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 204, "{error}");
        assert!(journal::blocks_task(&pool, task.as_uuid()).await.unwrap());
        assert!(
            vane_server::organizer_execution::reserve_resume_live(&fx.app, id)
                .await
                .is_err()
        );
        assert_eq!(
            journal::get(&pool, id).await.unwrap().unwrap().revision,
            revision
        );
        assert!(
            prepare_offline(&fx.app, preview, &hash, vec![])
                .await
                .is_err()
        );
        // Operator can abandon the retired rule's stuck execution to release sync claims.
        vane_server::organizer_execution::abandon_remaining(
            &fx.app,
            id,
            revision,
            &journal.hash().unwrap(),
        )
        .await
        .unwrap();
        assert!(!journal::blocks_task(&pool, task.as_uuid()).await.unwrap());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_unfinished_capacity_is_atomic_and_disposition_releases_it() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (_, rule, preview, hash, selected) = setup(&fx).await;
        let stored = prepare_offline(&fx.app, preview, &hash, selected.clone())
            .await
            .unwrap();
        let (status, _) = admin_call(
            fx.app.clone(),
            "PUT",
            "/api/v1/settings/policies/resources",
            Some(TOKEN),
            Some(json!({"expected_version":null,"value":{"organizer_unfinished":1}})),
        )
        .await;
        assert_eq!(status, 200);
        let preview2 = vane_db::repos::organizer::save_plan(&pool, rule, &stored.plan)
            .await
            .unwrap();
        assert!(matches!(
            prepare_offline(&fx.app, preview2, &hash, selected.clone()).await,
            Err(OfflineExecutionError::Database(
                vane_db::DbError::OrganizerCapacity
            ))
        ));
        assert!(
            journal::for_preview(&pool, preview2)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(journal::unfinished_count(&pool).await.unwrap(), 1);
        vane_server::organizer_execution::abandon_remaining(
            &fx.app,
            execution_id(&stored),
            stored.revision,
            &stored.journal.hash().unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(journal::unfinished_count(&pool).await.unwrap(), 0);
        let preview3 = vane_db::repos::organizer::save_plan(&pool, rule, &stored.plan)
            .await
            .unwrap();
        let a = ExecutionJournal::new(
            Uuid::now_v7().to_string(),
            preview2.to_string(),
            &stored.plan,
            selected.clone(),
            stored.journal.expected(false).unwrap(),
        )
        .unwrap();
        let b = ExecutionJournal::new(
            Uuid::now_v7().to_string(),
            preview3.to_string(),
            &stored.plan,
            selected,
            stored.journal.expected(false).unwrap(),
        )
        .unwrap();
        // Independent transactions must not both admit the last remaining slot.
        let (a, b) = tokio::join!(
            journal::insert_bounded(&pool, &stored.plan, &a, stored.environment, &[], 32),
            journal::insert_bounded(&pool, &stored.plan, &b, stored.environment, &[], 32)
        );
        assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
        assert!(
            matches!(a, Err(vane_db::DbError::OrganizerCapacity))
                || matches!(b, Err(vane_db::DbError::OrganizerCapacity))
        );
        assert_eq!(journal::unfinished_count(&pool).await.unwrap(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_waiting_is_bounded_times_out_and_cancellation_releases_capacity() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (account, rule, _, _, _) = setup(&fx).await;
        let (status, _) = admin_call(fx.app.clone(), "PUT", "/api/v1/settings/policies/resources", Some(TOKEN), Some(json!({"expected_version":null,"value":{"organizer_running":1,"organizer_waiting":1,"organizer_wait_secs":1}}))).await;
        assert_eq!(status, 200);
        let (status, _) = admin_call(fx.app.clone(), "PATCH", &format!("/api/v1/accounts/{account}"), Some(TOKEN), Some(json!({"list_qps":0.1}))).await;
        assert_eq!(status, 200);
        let first = { let app=fx.app.clone(); tokio::spawn(async move { admin_call(app,"POST",&format!("/api/v1/organizer/rules/{rule}/plan"),Some(TOKEN),None).await }) };
        assert!(until(|| async { let (_,v)=admin_call(fx.app.clone(),"GET","/api/v1/settings/policies",Some(TOKEN),None).await; v["resource_usage"]["organizer"]["running"]==1 },Duration::from_secs(2)).await);
        let waiting = { let app=fx.app.clone(); tokio::spawn(async move { admin_call(app,"POST",&format!("/api/v1/organizer/rules/{rule}/plan"),Some(TOKEN),None).await }) };
        assert!(until(|| async { let (_,v)=admin_call(fx.app.clone(),"GET","/api/v1/settings/policies",Some(TOKEN),None).await; v["resource_usage"]["organizer"]["waiting"]==1 },Duration::from_secs(1)).await);
        let (status, value)=admin_call(fx.app.clone(),"POST",&format!("/api/v1/organizer/rules/{rule}/plan"),Some(TOKEN),None).await;
        assert_eq!(status,429); assert_eq!(value["error"]["code"],"organizer_capacity");
        let (status,value)=waiting.await.unwrap();
        assert_eq!(status,429); assert_eq!(value["error"]["code"],"organizer_wait_timeout");
        first.abort(); let _=first.await;
        let (_,v)=admin_call(fx.app.clone(),"GET","/api/v1/settings/policies",Some(TOKEN),None).await;
        assert_eq!(v["resource_usage"]["organizer"]["running"],0);
        assert_eq!(v["resource_usage"]["organizer"]["waiting"],0);
        assert_eq!(journal::unfinished_count(&pool).await.unwrap(),0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

async fn inbox_version(fx: &Fixture, rule: Uuid) -> String {
    vane_db::repos::organizer::get(&fx.app.pool, rule)
        .await
        .unwrap()
        .unwrap()
        .updated_at
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

async fn authorize_with_stock(fx: &Fixture, rule: Uuid, wire: &MockServer) {
    Mock::given(path("/open/offline/get_task_list"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"state":true,"code":0,"data":{"page":1,"page_count":1,"count":1,"tasks":[{"info_hash":"0123456789abcdef0123456789abcdef012","status":1,"file_id":"103","wp_path_id":"10"}]}}),
        ))
        .mount(wire)
        .await;
    let items = fx.storage.dirs.lock().unwrap().remove("10").unwrap();
    set_dir(&fx.storage, "10", vec![hashed("99", "OLD-999.mp4")]);
    let (status, body) = admin_call(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/organizer/rules/{rule}"),
        Some(TOKEN),
        Some(json!({"enabled":true,"expected_updated_at":inbox_version(fx,rule).await})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["protected_count"], 1);
    let mut items = items;
    items.push(hashed("99", "RENAMED-999.mp4"));
    items.push(hashed("103", "HOLD-103.mp4"));
    set_dir(&fx.storage, "10", items);
}

async fn tick_organizer(fx: &Fixture) {
    vane_server::Scheduler::new(fx.app.clone(), Default::default())
        .tick()
        .await;
    tokio::time::timeout(Duration::from_secs(30), async {
        while fx.app.runs.active() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[ignore]
async fn scheduled_organizer_requires_two_due_checks_and_inbox_authorization() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (_, rule, _, _, _) = setup(&fx).await;
        let p = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;
        let switch = || {
            admin_call(
                fx.app.clone(),
                "PUT",
                "/api/v1/organizer/write",
                Some(TOKEN),
                Some(json!({"enabled":true})),
            )
        };
        assert_eq!(switch().await.0, 404);
        sqlx::query("UPDATE organizer_rules SET config_json=config_json || $2 WHERE id=$1")
            .bind(rule)
            .bind(json!({"auto_execute":true}))
            .execute(&pool)
            .await
            .unwrap();
        let tick = || tick_organizer(&fx);
        tick().await;
        assert!(vane_db::repos::organizer::due_checks(&pool).await.unwrap().is_empty());
        sqlx::query("INSERT INTO organizer_checks(rule_id,rule_updated_at,next_check,event_due) SELECT id,updated_at,now(),now() FROM organizer_rules WHERE id=$1").bind(rule).execute(&pool).await.unwrap();
        // A due observation without an inbox baseline cannot be
        // reused as the first stable observation after authorizing the inbox.

        tick().await;
        assert_eq!(p.calls.load(SeqCst), 0);
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT stable_hash IS NULL FROM organizer_checks")
                .fetch_one(&pool)
                .await
                .unwrap()
        );

        sqlx::query("UPDATE organizer_checks SET event_due=now()").execute(&pool).await.unwrap();
        tick().await;
        assert!(sqlx::query_scalar::<_, bool>("SELECT stable_hash IS NULL FROM organizer_checks").fetch_one(&pool).await.unwrap());
        authorize_with_stock(&fx,rule,&wire).await;
        sqlx::query("UPDATE organizer_checks SET event_due=now(),rule_updated_at=(SELECT updated_at FROM organizer_rules WHERE id=organizer_checks.rule_id)")
            .execute(&pool)
            .await
            .unwrap();
        tick().await;
        tick().await;
        assert_eq!(p.calls.load(SeqCst), 0);
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT stable_hash IS NOT NULL FROM organizer_checks")
                .fetch_one(&pool)
                .await
                .unwrap()
        );
        sqlx::query("UPDATE organizer_checks SET event_due=now()")
            .execute(&pool)
            .await
            .unwrap();
        // A later upload gets no command until it has two matching observations.
        fx.storage.dirs.lock().unwrap().get_mut("10").unwrap().push(hashed("104","XYZ-789-ch.mp4"));
        tokio::join!(tick(), tick());
        assert_eq!(p.calls.load(SeqCst), 6);
        assert!(fx.storage.dirs.lock().unwrap()["10"].iter().any(|e|e.id=="104"));
        assert!(sqlx::query_scalar::<_,bool>("SELECT event_due IS NOT NULL AND stable_hash IS NULL FROM organizer_checks").fetch_one(&pool).await.unwrap());
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM organizer_executions WHERE status='COMPLETED'"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            1
        );
        for expected in [6,9] {
            sqlx::query("UPDATE organizer_checks SET event_due=now() WHERE event_due IS NOT NULL").execute(&pool).await.unwrap();
            tick().await;
            assert_eq!(p.calls.load(SeqCst),expected);
        }
        assert!(!fx.storage.dirs.lock().unwrap()["10"].iter().any(|e|e.id=="104"));
        vane_db::repos::organizer::set_enabled(&pool, rule, false)
            .await
            .unwrap();
        sqlx::query("UPDATE organizer_checks SET event_due=now()")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            vane_db::repos::organizer::due_checks(&pool)
                .await
                .unwrap()
                .is_empty()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_coalesces_events_without_disabled_source_fallback() {
    use vane_db::repos::{events, organizer};
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |w| Box::pin(mount_instant_flow(w))).await;
        let (account, rule, _, _, _) = setup(&fx).await;
        let p = provider(
            &fx,
            &wire,
            Fault::None,
            0,
            Arc::new(AtomicBool::new(false)),
            0,
        )
        .await;
        sqlx::query("UPDATE organizer_rules SET config_json=config_json || $2 WHERE id=$1")
            .bind(rule)
            .bind(json!({"auto_execute":true}))
            .execute(&pool)
            .await
            .unwrap();
        let tick = || tick_organizer(&fx);

        authorize_with_stock(&fx,rule,&wire).await;
        let cookie = fx
            .app
            .key
            .seal(
                b"UID=42_A1; CID=c; SEID=s; KID=k",
                &vane_core::crypto::RowAad::EventCookie(account),
            )
            .unwrap();
        events::save_cookie(&pool, account, &cookie).await.unwrap();
        // An enabled inbox alone neither schedules work nor blocks idle polling.
        assert!(!events::poll_context(&pool,account).await.unwrap().unwrap().inbox_pending);
        assert!(organizer::due_checks(&pool).await.unwrap().is_empty());
        let stamp = time::OffsetDateTime::now_utc().unix_timestamp();
        Mock::given(path("/android/behavior/detail"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "state":true,"data":{"list":[{
                    "id":"123","type":2,"file_id":"100","parent_id":"10",
                    "file_category":1,"file_name":"a.mkv","update_time":stamp
                }]}
            })))
            .expect(2)
            .mount(&wire)
            .await;
        fx.app.events.tick(&fx.app).await.unwrap();
        assert!(organizer::due_checks(&pool).await.unwrap().is_empty());
        let first = events::schedule(&pool).await.unwrap().1.unwrap();
        assert!(first > Duration::ZERO && first <= Duration::from_secs(5));
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT event_due-next_check=interval '5 seconds' FROM organizer_checks"
        ).fetch_one(&pool).await.unwrap());
        let advance = || async {
            assert_eq!(
                sqlx::query(
                    "UPDATE organizer_checks SET event_due=now() WHERE event_due IS NOT NULL"
                )
                .execute(&pool)
                .await
                .unwrap()
                .rows_affected(),
                1
            );
        };
        advance().await;
        tick().await;
        assert_eq!(p.calls.load(SeqCst), 0);
        assert!(organizer::due_checks(&pool).await.unwrap().is_empty());

        // New hints keep the first observation. Only a complete second read can admit a work.
        let source = events::source(&pool, account).await.unwrap().unwrap();
        assert!(events::poll_context(&pool, account).await.unwrap().unwrap().inbox_pending);
        let wake = |generation, parent: &'static str| {
            let snapshot = &source.snapshot;
            let pool = &pool;
            async move {
                events::commit_observation(
                    pool,
                    account,
                    generation,
                    snapshot,
                    &[],
                    events::Observation::Complete,
                    &[parent.into()],
                )
                .await
                .unwrap()
            }
        };
        let stable = || async {
            sqlx::query_scalar::<_, bool>("SELECT stable_hash IS NOT NULL FROM organizer_checks")
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        assert!(stable().await);
        assert!(!wake(source.generation + 1, "10").await);
        assert!(wake(source.generation, "20").await);
        assert!(stable().await);
        let due = || sqlx::query_scalar::<_,time::OffsetDateTime>(
            "SELECT event_due FROM organizer_checks"
        ).fetch_one(&pool);
        let before = due().await.unwrap();
        assert!(sqlx::query_scalar::<_,bool>(
            "SELECT event_due-checked_at=interval '60 seconds' FROM organizer_checks"
        ).fetch_one(&pool).await.unwrap());
        assert!(wake(source.generation, "10").await);
        assert_eq!(due().await.unwrap(), before);
        assert!(stable().await);
        let row = organizer::get(&pool, rule).await.unwrap().unwrap();
        assert!(
            organizer::begin_check(&pool, &row)
                .await
                .unwrap()
                .is_none()
        );
        advance().await;
        let check = organizer::begin_check(&pool, &row)
            .await
            .unwrap()
            .unwrap();
        assert!(check.previous.is_some());
        assert!(wake(source.generation, "10").await);
        assert!(
            !organizer::finish_check(&pool, &row, None)
                .await
                .unwrap()
        );
        advance().await;
        tick().await;
        assert_eq!(p.calls.load(SeqCst), 0);
        assert!(stable().await);
        // Replayed snapshots must not postpone confirmation.
        sqlx::query("UPDATE account_event_sources SET next_poll_at=now()")
            .execute(&pool)
            .await
            .unwrap();
        fx.app.events.tick(&fx.app).await.unwrap();
        assert!(stable().await);
        // A changed target without a corresponding hint must invalidate the
        // confirmation before any write, even on a healthy event source.
        fx.storage.dirs.lock().unwrap().get_mut("20").unwrap().push(hashed("104","XYZ-789.mp4"));
        advance().await;
        tick().await;
        assert_eq!(p.calls.load(SeqCst), 0);
        assert!(!stable().await);
        let retry_due=sqlx::query_scalar::<_,bool>(
            "SELECT checked_at IS NULL AND next_check<=now()+interval '1 minute' FROM organizer_checks"
        ).fetch_one(&pool).await.unwrap();
        assert!(retry_due);
        fx.storage.dirs.lock().unwrap().get_mut("20").unwrap().pop();
        sqlx::query("UPDATE organizer_checks SET next_check=now()").execute(&pool).await.unwrap();
        assert_eq!(organizer::due_checks(&pool).await.unwrap(),vec![rule]);
        // Inline paths avoid the independent parent lookup during final
        // verification, so each root is read exactly once per observation.
        fx.storage.listing_paths.store(true,SeqCst);
        fx.storage.listing_calls.lock().unwrap().clear();
        tick().await;
        assert!(stable().await);
        assert_eq!(p.calls.load(SeqCst),0);
        sqlx::query("UPDATE organizer_checks SET event_due=now()").execute(&pool).await.unwrap();
        tick().await;
        assert_eq!(p.calls.load(SeqCst), 6);
        assert_eq!(
            fx.storage.listing_calls.lock().unwrap().iter()
                .map(|(id,_,_)|id.as_str()).collect::<Vec<_>>(),
            ["20","10","20","10","900","901"]
        );
        sqlx::query("UPDATE organizer_checks SET next_check=now()")
            .execute(&pool)
            .await
            .unwrap();
        assert!(organizer::due_checks(&pool).await.unwrap().is_empty());
        sqlx::query("UPDATE account_event_sources SET last_success_at=now()-interval '4 minutes'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(organizer::due_checks(&pool).await.unwrap().is_empty());
        sqlx::query("UPDATE account_event_sources SET last_success_at=now()")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE organizer_checks SET checked_at=now()-interval '6 hours'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(organizer::due_checks(&pool).await.unwrap().is_empty());
        sqlx::query("UPDATE organizer_checks SET checked_at=now()")
            .execute(&pool)
            .await
            .unwrap();
        assert!(!events::poll_context(&pool, account).await.unwrap().unwrap().inbox_pending);
        assert!(wake(source.generation,"10").await);
        events::set_enabled(&pool, account, false).await.unwrap();
        advance().await;
        // Previously scheduled work survives a loss of events, but a crash
        // during observation can only cause two fresh retries.
        for _ in 0..3 {
            assert_eq!(organizer::due_checks(&pool).await.unwrap(),vec![rule]);
            assert!(organizer::begin_check(&pool,&row).await.unwrap().is_some());
            sqlx::query("UPDATE organizer_checks SET next_check=now()").execute(&pool).await.unwrap();
        }
        assert!(organizer::due_checks(&pool).await.unwrap().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn draft_snapshot_and_journal_commit_together_and_reject_tampering() {
    event_cases::with_event_database(|pool| async move {
        use vane_db::repos::organizer;
        let fx = fixture(&pool).await;
        let (_, _, run, hash, selected) = setup(&fx).await;
        assert!(organizer::get_plan(&pool, run).await.unwrap().is_none());
        sqlx::query("ALTER TABLE organizer_executions ADD CONSTRAINT reject_test_insert CHECK (false)").execute(&pool).await.unwrap();
        assert!(prepare_offline(&fx.app, run, &hash, selected.clone()).await.is_err());
        assert!(organizer::get_plan(&pool, run).await.unwrap().is_none());
        sqlx::query("ALTER TABLE organizer_executions DROP CONSTRAINT reject_test_insert").execute(&pool).await.unwrap();
        let stored = prepare_offline(&fx.app, run, &hash, selected.clone()).await.unwrap();
        assert!(prepare_offline(&fx.app, run, &hash, selected).await.is_err());
        assert_eq!(organizer::get_plan(&pool, run).await.unwrap().unwrap().1.hash(), hash);
        assert!(vane_db::repos::organizer_executions::get(&pool, execution_id(&stored)).await.unwrap().is_some());
        sqlx::query("UPDATE organizer_runs SET plan_json=jsonb_set(plan_json,'{entries,0,size_bytes}','\"1\"') WHERE id=$1").bind(run).execute(&pool).await.unwrap();
        assert!(organizer::get_plan(&pool,run).await.is_err());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn scheduled_naming_waits_for_stability_and_reuses_candidates_during_admission() {
    event_cases::with_event_database(|pool| async move {
        let (fx,wire)=fixture_with(&pool,|w|Box::pin(mount_instant_flow(w))).await;
        let (_,rule,_,_,_)=setup(&fx).await;
        let p=provider(&fx,&wire,Fault::None,0,Arc::new(AtomicBool::new(false)),0).await;

        let ai=MockServer::start().await;
        let settings=organizer_naming_cases::provider(&fx,&ai).await;
        Mock::given(path("/chat")).respond_with(organizer_naming_cases::Suggestions).mount(&ai).await;
        sqlx::query("UPDATE organizer_rules SET config_json=config_json || $2 WHERE id=$1")
            .bind(rule).bind(json!({"auto_execute":true,"ai_fallback_enabled":true,"ai_provider_version":settings["version"],"naming_profile":organizer_naming_cases::profile()}))
            .execute(&pool).await.unwrap();
        set_dir(&fx.storage,"10",vec![hashed("100","site_abc123.mp4")]);
        authorize_with_stock(&fx,rule,&wire).await;
        sqlx::query("INSERT INTO organizer_checks(rule_id,rule_updated_at,next_check,event_due) SELECT id,updated_at,now(),now() FROM organizer_rules WHERE id=$1 ON CONFLICT(rule_id) DO UPDATE SET event_due=now(),rule_updated_at=excluded.rule_updated_at").bind(rule).execute(&pool).await.unwrap();
        tick_organizer(&fx).await;
        assert!(ai.received_requests().await.unwrap().is_empty());
        assert_eq!(p.calls.load(SeqCst),0);
        sqlx::query("UPDATE organizer_checks SET event_due=now() WHERE stable_hash IS NOT NULL").execute(&pool).await.unwrap();
        tick_organizer(&fx).await;
        let requests=ai.received_requests().await.unwrap();
        assert_eq!(requests.len(),1);
        let sent=String::from_utf8_lossy(&requests[0].body);
        assert!(sent.contains("abc123") && !sent.contains("RENAMED") && !sent.contains("HOLD"));
        assert!(p.calls.load(SeqCst)>0);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM organizer_executions WHERE status='COMPLETED'").fetch_one(&pool).await.unwrap(),1);
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_inbox_reactivation_rotates_authorization_and_protects_new_stock() {
    use vane_db::repos::organizer;
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        let (_, rule, _, _, _) = setup(&fx).await;
        let endpoint = format!("/api/v1/organizer/rules/{rule}");
        let patch = |body| admin_call(fx.app.clone(), "PATCH", &endpoint, Some(TOKEN), Some(body));
        let mut config = organizer::get(&pool, rule)
            .await
            .unwrap()
            .unwrap()
            .config_json;
        config["auto_execute"] = json!(true);
        let (status, first) =
            patch(json!({"config":config,"expected_updated_at":inbox_version(&fx,rule).await}))
                .await;
        assert_eq!(status, 200, "{first}");
        assert!(first["baseline_revision"].is_string());
        assert_eq!(first["protected_count"], 3);
        let (status, renamed) =
            patch(json!({"name":"renamed","expected_updated_at":first["updated_at"]})).await;
        assert_eq!(status, 200, "{renamed}");
        assert_eq!(renamed["baseline_revision"], first["baseline_revision"]);
        let (status, paused) = patch(json!({"enabled":false})).await;
        assert_eq!(status, 200);
        assert!(paused.get("baseline_revision").is_none());
        assert!(!organizer::set_enabled(&pool, rule, true).await.unwrap());
        set_dir(&fx.storage, "10", vec![hashed("401", "NEW-401.mp4")]);
        assert_eq!(patch(json!({"enabled":true})).await.0, 409);
        let (status, changed) =
            patch(json!({"name":"new inbox","expected_updated_at":paused["updated_at"]})).await;
        assert_eq!(status, 200);
        assert_eq!(
            patch(json!({"enabled":true,"expected_updated_at":paused["updated_at"]}))
                .await
                .0,
            409
        );
        assert!(!organizer::get(&pool, rule).await.unwrap().unwrap().enabled);
        let (status, next) =
            patch(json!({"enabled":true,"expected_updated_at":changed["updated_at"]})).await;
        assert_eq!(status, 200, "{next}");
        assert_ne!(next["baseline_revision"], first["baseline_revision"]);
        assert_eq!(next["protected_count"], 1);
        assert!(next["config"].get("inbox_baseline").is_none());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
