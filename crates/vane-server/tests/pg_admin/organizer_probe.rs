//! Stage 0 exercises the real shared admission/auth service with disposable mock trees.
use super::*;
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
};
use wiremock::{Request, Respond};

#[path = "organizer_probe/files.rs"]
mod files;

fn test_root(fx: &Fixture) {
    *fx.storage.ancestors.lock().unwrap() = Some(vec![(
        "10".into(),
        vec![("0".into(), "".into()), ("10".into(), "Test".into())],
    )]);
}
fn request() -> serde_json::Value {
    json!({"test_dir_id":"10","test_dir_path":"/Test"})
}
fn route(account: AccountId) -> String {
    format!("/api/v1/accounts/{account}/organizer-probe")
}

#[tokio::test]
#[ignore]
async fn organizer_probe_inventory_is_complete_bounded_authenticated_and_has_no_write_calls() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        test_root(&fx);
        let account = create_account(&fx.app, "probe-inventory-account").await;
        fast_mock_quota(&pool, account).await;
        set_dir(
            &fx.storage,
            "10",
            vec![sfile(
                "9007199254740994",
                "sample.mp4",
                9007199254740993,
                "private-pickcode",
            )],
        );
        let url = format!(
            "{}/inventory?test_dir_id=10&test_dir_path=%2FTest",
            route(account)
        );
        let before = wire.received_requests().await.unwrap().len();
        assert_eq!(
            admin_call(fx.app.clone(), "GET", &url, None, None).await.0,
            401
        );
        let (status, report) = admin_call(fx.app.clone(), "GET", &url, Some(TOKEN), None).await;
        assert_eq!(status, 200, "{report}");
        assert_eq!(
            report["entries"]["9007199254740994"]["size_bytes"],
            "9007199254740993"
        );
        assert_eq!(report["entries"].as_object().unwrap().len(), 1);
        assert_eq!(report["snapshot_hash"].as_str().unwrap().len(), 64);
        assert!(!report.to_string().contains("private-pickcode"));
        let many = (1000..1257)
            .map(|id| {
                sfile(
                    Box::leak(id.to_string().into_boxed_str()),
                    "sample.mp4",
                    1,
                    "private-pickcode",
                )
            })
            .collect();
        set_dir(&fx.storage, "10", many);
        assert_eq!(
            admin_call(fx.app.clone(), "GET", &url, Some(TOKEN), None)
                .await
                .0,
            409
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "GET",
                &(url.clone() + "&unexpected=1"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            400
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "GET",
                &url.replace("%2FTest", "%2FWrong"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            409
        );
        assert_eq!(wire.received_requests().await.unwrap().len(), before);
        fx.app.shutdown(Duration::from_secs(1)).await;
        pool.close().await;
    })
    .await;
}

struct Provider {
    storage: Arc<MockDriver>,
    next: AtomicUsize,
    calls: AtomicUsize,
    foreign_after_create: AtomicBool,
    auto_rename_on_move_conflict: bool,
}
impl Provider {
    fn fields(request: &Request) -> BTreeMap<String, String> {
        // The diagnostic transport uses exactly the official multipart text fields.
        let body = std::str::from_utf8(&request.body).unwrap();
        let boundary = request
            .headers
            .get("content-type")
            .unwrap()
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
    fn reply(accepted: bool, id: Option<&str>) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "state":accepted,"code":if accepted {0} else {10004},
            "message":"response-token-must-never-escape","data":id.map(|id|json!({"file_id":id}))
        }))
    }
}
impl Respond for Provider {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        self.calls.fetch_add(1, SeqCst);
        let fields = Self::fields(request);
        let mut dirs = self.storage.dirs.lock().unwrap();
        match request.url.path() {
            "/open/folder/add" => {
                let parent = fields.get("pid").unwrap();
                let name = fields.get("file_name").unwrap();
                let entries = dirs.entry(parent.clone()).or_default();
                if entries.iter().any(|entry| &entry.name == name) {
                    return Self::reply(false, None);
                }
                let id = ["100", "101", "102", "103", "104"][self.next.fetch_add(1, SeqCst)];
                entries.push(SimpleEntry {
                    id,
                    name: name.clone(),
                    is_dir: true,
                    size: 0,
                    pc: None,
                    sha1: None,
                });
                if self.foreign_after_create.load(SeqCst) {
                    entries.push(sfile("999", "foreign-file.mp4", 100, "foreign"));
                }
                dirs.insert(id.into(), vec![]);
                Self::reply(true, Some(id))
            }
            "/open/ufile/update" => {
                let id = fields.get("file_id").unwrap();
                let name = fields.get("file_name").unwrap();
                let entries = dirs
                    .values_mut()
                    .find(|entries| entries.iter().any(|entry| entry.id == id))
                    .unwrap();
                if entries.iter().any(|entry| &entry.name == name) {
                    return Self::reply(false, None);
                }
                entries
                    .iter_mut()
                    .find(|entry| entry.id == id)
                    .unwrap()
                    .name = name.clone();
                Self::reply(true, None)
            }
            "/open/ufile/move" => {
                let id = fields.get("file_ids").unwrap();
                assert!(!id.contains(','));
                let parent = fields.get("to_cid").unwrap();
                let source = dirs
                    .iter()
                    .find_map(|(parent, entries)| {
                        entries
                            .iter()
                            .find(|entry| entry.id == id)
                            .map(|entry| (parent.clone(), entry.clone()))
                    })
                    .unwrap();
                let mut moved = source.1;
                if dirs[parent].iter().any(|entry| entry.name == moved.name) {
                    if !self.auto_rename_on_move_conflict {
                        return Self::reply(false, None);
                    }
                    moved.name = if !moved.is_dir {
                        let (stem, extension) = moved.name.rsplit_once('.').unwrap();
                        format!("{stem}(1).{extension}")
                    } else {
                        format!("{}(1)", moved.name)
                    };
                }
                dirs.get_mut(&source.0)
                    .unwrap()
                    .retain(|entry| entry.id != id);
                dirs.get_mut(parent).unwrap().push(moved);
                Self::reply(true, None)
            }
            _ => panic!("unexpected write endpoint"),
        }
    }
}

#[tokio::test]
#[ignore]
async fn organizer_probe_verifies_own_directories_and_all_conflicts_without_delete() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        test_root(&fx);
        let account = create_account(&fx.app, "probe-account").await;
        fast_mock_quota(&pool, account).await;
        let provider = Arc::new(Provider {
            storage: fx.storage.clone(),
            next: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            foreign_after_create: AtomicBool::new(false),
            auto_rename_on_move_conflict: false,
        });
        let responder = provider.clone();
        Mock::given(method("POST"))
            .and(path("/open/folder/add"))
            .respond_with(move |r: &Request| responder.respond(r))
            .expect(6)
            .mount(&wire)
            .await;
        let responder = provider.clone();
        Mock::given(method("POST"))
            .and(path("/open/ufile/update"))
            .respond_with(move |r: &Request| responder.respond(r))
            .expect(2)
            .mount(&wire)
            .await;
        let responder = provider.clone();
        Mock::given(method("POST"))
            .and(path("/open/ufile/move"))
            .respond_with(move |r: &Request| responder.respond(r))
            .expect(2)
            .mount(&wire)
            .await;
        let (status, report) = admin_call(
            fx.app.clone(),
            "POST",
            &route(account),
            Some(TOKEN),
            Some(request()),
        )
        .await;
        assert_eq!(status, 200, "{report}");
        assert_eq!(report["outcome"], "DIRECTORY_SUITE_VERIFIED");
        assert_eq!(report["operations"].as_array().unwrap().len(), 10);
        assert_eq!(report["operations"][8]["name"], "mkdir_conflict");
        assert_eq!(report["operations"][9]["name"], "move_conflict");
        for step in report["operations"].as_array().unwrap() {
            assert!(matches!(
                step["verification"].as_str(),
                Some("EXACT_TREE_VERIFIED" | "CONFLICT_TREE_UNCHANGED")
            ));
            assert_eq!(step["attempts"].as_array().unwrap().len(), 1);
        }
        assert_eq!(report["write_enabled"], false);
        assert_eq!(report["delete_tested"], false);
        assert_eq!(report["file_operations_tested"], false);
        let encoded = report.to_string();
        for secret in ["response-token-must-never-escape", "AT-NEW", "RT-NEW"] {
            assert!(!encoded.contains(secret));
        }
        assert_eq!(provider.calls.load(SeqCst), 10);
        assert_eq!(
            fx.storage.dirs.lock().unwrap()["101"]
                .iter()
                .find(|e| e.id == "102")
                .unwrap()
                .name,
            "renamed"
        );
        // A repeated HTTP request sees the nonempty root and cannot create another suite.
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &route(account),
                Some(TOKEN),
                Some(request())
            )
            .await
            .0,
            409
        );
        assert_eq!(provider.calls.load(SeqCst), 10);
        fx.app.shutdown(Duration::from_secs(1)).await;
        pool.close().await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_probe_checks_auth_files_live_roots_paths_and_registry_lock_before_writing() {
    event_cases::with_event_database(|pool|async move {
        let (fx,wire)=fixture_with(&pool,|wire|Box::pin(mount_instant_flow(wire))).await;
        test_root(&fx);let account=create_account(&fx.app,"probe-boundary-account").await;
        let before=wire.received_requests().await.unwrap().len();
        assert_eq!(admin_call(fx.app.clone(),"POST",&route(account),None,Some(request())).await.0,401);
        assert_eq!(admin_call(fx.app.clone(),"POST",&route(account),Some(TOKEN),Some(json!({"test_dir_id":"0","test_dir_path":"/"}))).await.0,400);
        assert_eq!(admin_call(fx.app.clone(),"POST",&route(account),Some(TOKEN),Some(json!({"test_dir_id":"10","test_dir_path":"/Wrong"}))).await.0,409);
        assert_eq!(admin_call(fx.app.clone(),"POST",&route(account),Some(TOKEN),Some(json!({"test_dir_id":"10","test_dir_path":"/Test","source_id":"secret"}))).await.0,400);
        fx.storage.dirs.lock().unwrap().insert("10".into(),vec![sfile("900","existing.mp4",1,"existing")]);
        assert_eq!(admin_call(fx.app.clone(),"POST",&route(account),Some(TOKEN),Some(request())).await.0,409);
        fx.storage.dirs.lock().unwrap().clear();
        let guard=fx.app.locks.try_acquire(LockDomain::SyncRoots,uuid::Uuid::nil()).await.unwrap().unwrap();
        assert_eq!(admin_call(fx.app.clone(),"POST",&route(account),Some(TOKEN),Some(request())).await.0,409);guard.unlock().await.unwrap();
        let (status,_)=admin_call(fx.app.clone(),"POST","/api/v1/sync-tasks",Some(TOKEN),Some(json!({
            "name":"probe-overlap","account_id":account.to_string(),"remote_root_id":"10","remote_root_path":"/Test","local_root":fx.root(),"enabled":false
        }))).await;
        assert_eq!(status,201);
        assert_eq!(admin_call(fx.app.clone(),"POST",&route(account),Some(TOKEN),Some(request())).await.0,409);
        assert_eq!(wire.received_requests().await.unwrap().len(),before);
        fx.app.shutdown(Duration::from_secs(1)).await;pool.close().await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn organizer_probe_refusal_quota_and_uncertain_outcomes_never_replay_writes() {
    for (status, code, kind) in [
        (200, 1001, "business_refused"),
        (503, 503, "uncertain_server_outcome"),
        (429, 0, "rate_limited"),
    ] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
            test_root(&fx);
            let account = create_account(&fx.app, "probe-error-account").await;
            Mock::given(method("POST"))
                .and(path("/open/folder/add"))
                .respond_with(
                    ResponseTemplate::new(status)
                        .insert_header("Retry-After", "17")
                        .set_body_json(
                            json!({"state":false,"code":code,"message":"never-echo-this-token"}),
                        ),
                )
                .expect(1)
                .mount(&wire)
                .await;
            let (http, report) = admin_call(
                fx.app.clone(),
                "POST",
                &route(account),
                Some(TOKEN),
                Some(request()),
            )
            .await;
            assert_eq!(http, 200, "{report}");
            assert_eq!(report["outcome"], "STOPPED");
            assert_eq!(report["failure"]["kind"], kind);
            assert_eq!(report["operations"].as_array().unwrap().len(), 1);
            assert_eq!(
                report["operations"][0]["attempts"][0]["http_status"],
                status
            );
            assert_eq!(
                report["operations"][0]["attempts"][0]["retry_after_seconds"],
                17
            );
            assert!(!report.to_string().contains("never-echo-this-token"));
            assert!(fx.storage.dirs.lock().unwrap().is_empty());
            if status == 429 {
                assert!(
                    accounts::quota_state(&pool, account)
                        .await
                        .unwrap()
                        .unwrap()
                        .sync_cooldown_until
                        .is_some()
                );
            }
            fx.app.shutdown(Duration::from_secs(1)).await;
            pool.close().await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn organizer_probe_stops_when_an_external_file_appears_after_create() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        test_root(&fx);
        let account = create_account(&fx.app, "probe-race-account").await;
        let provider = Provider {
            storage: fx.storage.clone(),
            next: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            foreign_after_create: AtomicBool::new(true),
            auto_rename_on_move_conflict: false,
        };
        Mock::given(method("POST"))
            .and(path("/open/folder/add"))
            .respond_with(provider)
            .expect(1)
            .mount(&wire)
            .await;
        let (status, report) = admin_call(
            fx.app.clone(),
            "POST",
            &route(account),
            Some(TOKEN),
            Some(request()),
        )
        .await;
        assert_eq!(status, 200, "{report}");
        assert_eq!(report["outcome"], "STOPPED");
        assert_eq!(report["failure"]["kind"], "facts_changed_or_incomplete");
        assert_eq!(report["operations"].as_array().unwrap().len(), 1);
        assert!(
            fx.storage.dirs.lock().unwrap()["10"]
                .iter()
                .any(|entry| entry.id == "999")
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
        pool.close().await;
    })
    .await;
}

async fn fast_mock_quota(pool: &PgPool, account: AccountId) {
    // Only the isolated Mock account: retain shared admission while avoiding
    // minute-long wall-clock sleeps for a complete deterministic tree script.
    sqlx::query("UPDATE accounts SET quota_config=quota_config || $2 WHERE id=$1")
        .bind(account.as_uuid())
        .bind(json!({"list_qps":100.0,"qpm":1000,"qph":10000}))
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore]
async fn organizer_probe_stops_after_successful_auto_renamed_move_without_replaying() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        test_root(&fx);
        let account = create_account(&fx.app, "probe-auto-rename-account").await;
        fast_mock_quota(&pool, account).await;
        let provider = Arc::new(Provider {
            storage: fx.storage.clone(),
            next: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            foreign_after_create: AtomicBool::new(false),
            auto_rename_on_move_conflict: true,
        });
        let responder = provider.clone();
        Mock::given(method("POST"))
            .respond_with(move |r: &Request| responder.respond(r))
            .expect(10)
            .mount(&wire)
            .await;
        let (status, report) = admin_call(
            fx.app.clone(),
            "POST",
            &route(account),
            Some(TOKEN),
            Some(request()),
        )
        .await;
        assert_eq!(status, 200, "{report}");
        assert_eq!(report["outcome"], "STOPPED");
        assert_eq!(report["stopped_at"], "move_conflict");
        assert_eq!(report["verification_phase"], "AFTER_WRITE");
        assert_eq!(report["failure"]["kind"], "facts_changed_or_incomplete");
        assert_eq!(
            report["operations"][8]["verification"],
            "CONFLICT_TREE_UNCHANGED"
        );
        assert_eq!(report["operations"][9]["attempts"][0]["accepted"], true);
        assert_eq!(report["operations"].as_array().unwrap().len(), 10);
        assert_eq!(provider.calls.load(SeqCst), 10);
        {
            let dirs = fx.storage.dirs.lock().unwrap();
            assert!(!dirs["100"].iter().any(|entry| entry.id == "104"));
            assert!(
                dirs["101"]
                    .iter()
                    .any(|entry| entry.id == "104" && entry.name == "occupied(1)")
            );
            assert!(
                dirs["101"]
                    .iter()
                    .any(|entry| entry.id == "103" && entry.name == "occupied")
            );
        }
        fx.app.shutdown(Duration::from_secs(1)).await;
        pool.close().await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_probe_accepts_empty_nested_roots_and_rejects_registered_ancestors() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        *fx.storage.ancestors.lock().unwrap() = Some(vec![
            (
                "10".into(),
                vec![
                    ("0".into(), "".into()),
                    ("9".into(), "Test".into()),
                    ("10".into(), "Empty".into()),
                ],
            ),
            (
                "9".into(),
                vec![("0".into(), "".into()), ("9".into(), "Test".into())],
            ),
        ]);
        let account = create_account(&fx.app, "nested-probe-account").await;
        let body = json!({"test_dir_id":"10","test_dir_path":"/Test/Empty"});
        Mock::given(method("POST"))
            .and(path("/open/folder/add"))
            .respond_with(Provider::reply(false, None))
            .expect(1)
            .mount(&wire)
            .await;
        let (status, report) = admin_call(
            fx.app.clone(), "POST", &route(account), Some(TOKEN), Some(body.clone()),
        ).await;
        assert_eq!(status, 200, "{report}");
        assert_eq!(report["failure"]["kind"], "business_refused");
        assert_eq!(report["stopped_at"], "create_suite");
        assert_eq!(report["verification_phase"], "WRITE");
        fx.storage.dirs.lock().unwrap().insert("10".into(), vec![sfile("900", "existing.mp4", 1, "existing")]);
        assert_eq!(admin_call(fx.app.clone(), "POST", &route(account), Some(TOKEN), Some(body.clone())).await.0, 409);
        fx.storage.dirs.lock().unwrap().clear();
        let (status, value) = admin_call(
            fx.app.clone(), "POST", "/api/v1/sync-tasks", Some(TOKEN), Some(json!({
                "name":"probe-registered-ancestor", "account_id":account.to_string(),
                "remote_root_id":"9", "remote_root_path":"/Test", "local_root":fx.root(), "enabled":false
            })),
        ).await;
        assert_eq!(status, 201, "{value}");
        let (status, value) = admin_call(fx.app.clone(), "POST", &route(account), Some(TOKEN), Some(body)).await;
        assert_eq!(status, 409);
        assert_eq!(value["error"]["code"], "organizer_root_overlap");
        fx.app.shutdown(Duration::from_secs(1)).await;
        pool.close().await;
    }).await;
}
