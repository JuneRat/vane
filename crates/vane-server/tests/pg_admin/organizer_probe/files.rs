//! File writes run only against a mutable Wiremock tree, never real cloud files.
use super::*;

#[derive(Clone, Copy, Debug)]
enum Extensions {
    Preserve,
    Append,
    Literal,
}
#[derive(Clone, Copy, Debug)]
enum DifferentExtension {
    Append,
    Replace,
    Refuse,
    Literal,
}
#[derive(Clone, Copy, Debug)]
enum Fault {
    None,
    MissingId,
    Size,
    Sha1,
    ForeignFile,
    UncertainResponse,
}

struct FileProvider {
    inner: Provider,
    extensions: Extensions,
    different: DifferentExtension,
    fault: Fault,
    auto_rename_conflict: bool,
}
impl Respond for FileProvider {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let reply = if request.url.path() == "/open/ufile/update" {
            self.inner.calls.fetch_add(1, SeqCst);
            let fields = Provider::fields(request);
            assert_eq!(fields.len(), 2);
            let id = &fields["file_id"];
            let name = &fields["file_name"];
            let mut dirs = self.inner.storage.dirs.lock().unwrap();
            let entries = dirs
                .values_mut()
                .find(|entries| entries.iter().any(|entry| entry.id == id))
                .unwrap();
            let current = entries.iter().find(|entry| entry.id == id).unwrap();
            let extension = current
                .name
                .rsplit_once('.')
                .map(|(_, ext)| ext)
                .unwrap_or("mp4");
            let mut target = if name.ends_with(".bin") {
                match self.different {
                    DifferentExtension::Append => format!("{name}.{extension}"),
                    DifferentExtension::Replace => {
                        format!("{}.{}", name.strip_suffix(".bin").unwrap(), extension)
                    }
                    DifferentExtension::Refuse => return Provider::reply(false, None),
                    DifferentExtension::Literal => name.clone(),
                }
            } else {
                match self.extensions {
                    Extensions::Preserve if !name.ends_with(&format!(".{extension}")) => {
                        format!("{name}.{extension}")
                    }
                    Extensions::Append => format!("{name}.{extension}"),
                    _ => name.clone(),
                }
            };
            if entries
                .iter()
                .any(|entry| entry.id != id && entry.name == target)
            {
                if !self.auto_rename_conflict {
                    return Provider::reply(false, None);
                }
                target = "occupied(1).mp4".into();
            }
            entries
                .iter_mut()
                .find(|entry| entry.id == id)
                .unwrap()
                .name = target;
            Provider::reply(true, None)
        } else {
            self.inner.respond(request)
        };
        if self.inner.calls.load(SeqCst) == 4 {
            let mut dirs = self.inner.storage.dirs.lock().unwrap();
            match self.fault {
                Fault::MissingId => {
                    for entries in dirs.values_mut() {
                        entries.retain(|entry| entry.id != "901");
                    }
                }
                Fault::Size | Fault::Sha1 => {
                    let file = dirs
                        .values_mut()
                        .flat_map(|entries| entries.iter_mut())
                        .find(|entry| entry.id == "901")
                        .unwrap();
                    if matches!(self.fault, Fault::Size) {
                        file.size += 1;
                    } else {
                        file.sha1 = Some("c".repeat(40));
                    }
                }
                Fault::ForeignFile => {
                    dirs.get_mut("12")
                        .unwrap()
                        .push(sample("999", "external.mp4", 1))
                }
                Fault::UncertainResponse => {
                    return ResponseTemplate::new(503)
                        .set_body_json(json!({"state":false,"code":503}));
                }
                Fault::None => {}
            }
        }
        reply
    }
}

fn sample(id: &'static str, name: &str, size: u64) -> SimpleEntry {
    let mut file = sfile(id, name, size, "private-pickcode");
    file.sha1 = Some(if id == "901" { "a" } else { "b" }.repeat(40));
    file
}
fn sample_tree(fx: &Fixture) {
    test_root(fx);
    set_dir(
        &fx.storage,
        "10",
        vec![
            SimpleEntry {
                id: "11",
                name: "downloads".into(),
                is_dir: true,
                size: 0,
                pc: None,
                sha1: None,
            },
            SimpleEntry {
                id: "12",
                name: "untouched-empty".into(),
                is_dir: true,
                size: 0,
                pc: None,
                sha1: None,
            },
        ],
    );
    set_dir(
        &fx.storage,
        "11",
        vec![
            sample("901", "A.mp4", 14_000_000),
            sample("902", "B.mp4", 15_000_000),
            sample("903", "main.mp4", 4_000_000_000),
        ],
    );
    set_dir(&fx.storage, "12", vec![]);
}
async fn inventory(fx: &Fixture, account: AccountId) -> serde_json::Value {
    let (status, value) = admin_call(
        fx.app.clone(),
        "GET",
        &format!(
            "{}/inventory?test_dir_id=10&test_dir_path=%2FTest",
            route(account)
        ),
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 200, "{value}");
    value
}
fn file_request(snapshot: &serde_json::Value) -> serde_json::Value {
    json!({"test_dir_id":"10","test_dir_path":"/Test","snapshot_hash":snapshot["snapshot_hash"],"source_ids":["901","902"]})
}
async fn mount_files(
    fx: &Fixture,
    wire: &MockServer,
    extensions: Extensions,
    different: DifferentExtension,
    fault: Fault,
    auto_rename_conflict: bool,
) -> Arc<FileProvider> {
    let provider = Arc::new(FileProvider {
        inner: Provider {
            storage: fx.storage.clone(),
            next: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            foreign_after_create: AtomicBool::new(false),
            auto_rename_on_move_conflict: true,
        },
        extensions,
        different,
        fault,
        auto_rename_conflict,
    });
    for endpoint in ["/open/folder/add", "/open/ufile/update", "/open/ufile/move"] {
        let responder = provider.clone();
        Mock::given(method("POST"))
            .and(path(endpoint))
            .respond_with(move |r: &Request| responder.respond(r))
            .mount(wire)
            .await;
    }
    provider
}

#[tokio::test]
#[ignore]
async fn organizer_probe_files_observes_extensions_conflicts_and_restores_identity() {
    for (extensions, different, rename_conflict) in [
        (Extensions::Preserve, DifferentExtension::Append, false),
        (Extensions::Preserve, DifferentExtension::Replace, true),
        (Extensions::Preserve, DifferentExtension::Refuse, false),
        (Extensions::Append, DifferentExtension::Append, false),
        (Extensions::Literal, DifferentExtension::Literal, false),
    ] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
            sample_tree(&fx);
            let account = create_account(&fx.app, "file-success").await;
            fast_mock_quota(&pool, account).await;
            let before = inventory(&fx, account).await;
            let provider = mount_files(
                &fx,
                &wire,
                extensions,
                different,
                Fault::None,
                rename_conflict,
            )
            .await;
            let (status, report) = admin_call(
                fx.app.clone(),
                "POST",
                &format!("{}/files", route(account)),
                Some(TOKEN),
                Some(file_request(&before)),
            )
            .await;
            assert_eq!(status, 200, "{report}");
            assert_eq!(
                report["outcome"], "FILE_SUITE_OBSERVED",
                "{extensions:?} {different:?}: {report}"
            );
            assert_eq!(report["source_files_restored"], true);
            assert_eq!(provider.inner.calls.load(SeqCst), 19);
            let steps = report["operations"].as_array().unwrap();
            assert_eq!(steps.len(), 19);
            assert_eq!(
                steps[11]["verification"],
                if rename_conflict {
                    "OBSERVED_FACTS_VERIFIED"
                } else {
                    "REFUSED_TREE_UNCHANGED"
                }
            );
            assert_eq!(steps[14]["observed_file"]["name"], "occupied(1).mp4");
            assert_eq!(
                steps[5]["observed_file"]["name"],
                if matches!(extensions, Extensions::Literal) {
                    "probe-no-extension"
                } else {
                    "probe-no-extension.mp4"
                }
            );
            assert_eq!(
                steps[6]["observed_file"]["name"],
                if matches!(extensions, Extensions::Append) {
                    "probe-full.mp4.mp4"
                } else {
                    "probe-full.mp4"
                }
            );
            for step in steps {
                assert_eq!(step["attempts"].as_array().unwrap().len(), 1);
                assert_ne!(step["verification"], "NOT_VERIFIED");
            }
            for flag in [
                "write_enabled",
                "delete_tested",
                "subtitle_operations_tested",
            ] {
                assert_eq!(report[flag], false);
            }
            for secret in [
                "private-pickcode",
                "response-token-must-never-escape",
                "AT-NEW",
                "RT-NEW",
            ] {
                assert!(!report.to_string().contains(secret));
            }
            let after = inventory(&fx, account).await;
            for (id, fact) in before["entries"].as_object().unwrap() {
                assert_eq!(after["entries"][id], *fact);
            }
            assert_eq!(
                after["entries"].as_object().unwrap().len(),
                before["entries"].as_object().unwrap().len() + 3
            );
            // Replaying the same request cannot create another suite.
            assert_eq!(
                admin_call(
                    fx.app.clone(),
                    "POST",
                    &format!("{}/files", route(account)),
                    Some(TOKEN),
                    Some(file_request(&before))
                )
                .await
                .0,
                409
            );
            assert_eq!(provider.inner.calls.load(SeqCst), 19);
            fx.app.shutdown(Duration::from_secs(1)).await;
            pool.close().await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn organizer_probe_files_stops_on_missing_content_foreign_or_uncertain_facts_without_replay()
{
    for fault in [
        Fault::MissingId,
        Fault::Size,
        Fault::Sha1,
        Fault::ForeignFile,
        Fault::UncertainResponse,
    ] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
            sample_tree(&fx);
            let account = create_account(&fx.app, "file-fault").await;
            fast_mock_quota(&pool, account).await;
            let body = file_request(&inventory(&fx, account).await);
            let provider = mount_files(
                &fx,
                &wire,
                Extensions::Preserve,
                DifferentExtension::Append,
                fault,
                false,
            )
            .await;
            let (status, report) = admin_call(
                fx.app.clone(),
                "POST",
                &format!("{}/files", route(account)),
                Some(TOKEN),
                Some(body),
            )
            .await;
            assert_eq!(status, 200, "{report}");
            assert_eq!(report["outcome"], "STOPPED", "{fault:?}: {report}");
            assert_eq!(report["stopped_at"], "move_file_a");
            assert_eq!(
                report["verification_phase"],
                if matches!(fault, Fault::UncertainResponse) {
                    "WRITE"
                } else {
                    "AFTER_WRITE"
                }
            );
            assert_eq!(report["source_files_restored"], false);
            assert_eq!(provider.inner.calls.load(SeqCst), 4);
            assert_eq!(report["operations"].as_array().unwrap().len(), 4);
            assert_eq!(report["operations"][3]["verification"], "NOT_VERIFIED");
            assert_eq!(
                report["failure"]["kind"],
                if matches!(fault, Fault::UncertainResponse) {
                    "uncertain_server_outcome"
                } else {
                    "facts_changed_or_incomplete"
                }
            );
            assert!(
                fx.storage.dirs.lock().unwrap()["11"]
                    .iter()
                    .any(|entry| entry.id == "902" && entry.name == "B.mp4")
            );
            fx.app.shutdown(Duration::from_secs(1)).await;
            pool.close().await;
        })
        .await;
    }
}

#[tokio::test]
#[ignore]
async fn organizer_probe_files_rejects_stale_outside_large_duplicate_and_unknown_requests_without_writes()
 {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        sample_tree(&fx);
        let account = create_account(&fx.app, "file-boundaries").await;
        fast_mock_quota(&pool, account).await;
        let body = file_request(&inventory(&fx, account).await);
        let url = format!("{}/files", route(account));
        let count = wire.received_requests().await.unwrap().len();
        assert_eq!(
            admin_call(fx.app.clone(), "POST", &url, None, Some(body.clone()))
                .await
                .0,
            401
        );
        for (field, value, expected) in [
            ("source_ids", json!(["901", "901"]), 400),
            ("source_ids", json!(["901", "999"]), 400),
            ("source_ids", json!(["901", "903"]), 400),
            ("snapshot_hash", json!("0".repeat(64)), 409),
            ("snapshot_hash", json!("invalid"), 400),
            ("test_dir_path", json!("/Wrong"), 409),
            ("delete", json!(true), 400),
        ] {
            let mut request = body.clone();
            request[field] = value;
            let (status, reply) =
                admin_call(fx.app.clone(), "POST", &url, Some(TOKEN), Some(request)).await;
            assert_eq!(status, expected, "{field}: {reply}");
        }
        for invalid in ["empty", "large", "sha1", "uppercase", "directory"] {
            sample_tree(&fx);
            {
                let mut dirs = fx.storage.dirs.lock().unwrap();
                let file = &mut dirs.get_mut("11").unwrap()[0];
                match invalid {
                    "empty" => file.size = 0,
                    "large" => file.size = 64 * 1024 * 1024 + 1,
                    "sha1" => file.sha1 = None,
                    "uppercase" => file.name = "A.MP4".into(),
                    "directory" => file.is_dir = true,
                    _ => unreachable!(),
                }
            }
            let request = file_request(&inventory(&fx, account).await);
            assert_eq!(
                admin_call(fx.app.clone(), "POST", &url, Some(TOKEN), Some(request))
                    .await
                    .0,
                400,
                "{invalid}"
            );
        }
        sample_tree(&fx);
        let fresh = file_request(&inventory(&fx, account).await);
        fx.storage.dirs.lock().unwrap().get_mut("11").unwrap()[0].name = "changed.mp4".into();
        assert_eq!(
            admin_call(fx.app.clone(), "POST", &url, Some(TOKEN), Some(fresh))
                .await
                .0,
            409
        );
        let guard = fx
            .app
            .locks
            .try_acquire(LockDomain::SyncRoots, uuid::Uuid::nil())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            admin_call(fx.app.clone(), "POST", &url, Some(TOKEN), Some(body))
                .await
                .0,
            409
        );
        guard.unlock().await.unwrap();
        assert_eq!(wire.received_requests().await.unwrap().len(), count);
        fx.app.shutdown(Duration::from_secs(1)).await;
        pool.close().await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn organizer_probe_files_stops_if_extension_semantics_prevent_the_next_exact_name() {
    event_cases::with_event_database(|pool| async move {
        let (fx, wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        sample_tree(&fx);
        let account = create_account(&fx.app, "file-extension-change").await;
        fast_mock_quota(&pool, account).await;
        let body = file_request(&inventory(&fx, account).await);
        let provider = mount_files(
            &fx,
            &wire,
            Extensions::Preserve,
            DifferentExtension::Literal,
            Fault::None,
            false,
        )
        .await;
        let (status, report) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("{}/files", route(account)),
            Some(TOKEN),
            Some(body),
        )
        .await;
        assert_eq!(status, 200);
        assert_eq!(report["outcome"], "STOPPED");
        assert_eq!(
            report["operations"][7]["observed_file"]["name"],
            "probe-other.bin"
        );
        assert_eq!(report["stopped_at"], "prepare_collision_a");
        assert_eq!(report["verification_phase"], "AFTER_WRITE");
        assert_eq!(provider.inner.calls.load(SeqCst), 9);
        assert_eq!(report["source_files_restored"], false);
        assert_eq!(report["expected_files"]["901"]["name"], "probe-other.bin");
        assert_eq!(
            fx.storage.dirs.lock().unwrap()["101"][0].name,
            "occupied.mp4.bin"
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
        pool.close().await;
    })
    .await;
}
