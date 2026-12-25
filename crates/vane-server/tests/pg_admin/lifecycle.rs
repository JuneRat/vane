//! Removal admission, rollback and root reuse in disposable databases.
use super::*;
use serde_json::json;
use uuid::Uuid;
use vane_db::repos::{
    library_observations as observations, library_requests as requests, organizer,
};
use vane_library::{State, Store, Target};

async fn task_fixture(pool: &PgPool) -> (Fixture, TaskId, Target) {
    let fx = fixture(pool).await;
    let account = create_account(&fx.app, "lifecycle").await;
    let (task, _) = create_task(&fx.app, account, format!("{}/library", fx.root()), None).await;
    let (binding, _) = requests::binding(pool, task.as_uuid(), "0".repeat(64))
        .await
        .unwrap();
    (
        fx,
        task,
        Target {
            binding,
            relative_path: "Movie".into(),
            directory_id: "10".into(),
        },
    )
}
async fn client(pool: &PgPool, task: TaskId) -> Uuid {
    let id = Uuid::now_v7();
    requests::create_client(pool, id, task.as_uuid(), "fixture", &"a".repeat(64))
        .await
        .unwrap();
    id
}
#[tokio::test]
#[ignore]
async fn removal_blocks_live_work_and_releases_root_without_touching_files() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,target)=task_fixture(&pool).await;
        let caller=client(&pool,task).await;
        let url=format!("/api/v1/sync-tasks/{task}");
        let delete=||admin_call(fx.app.clone(),"DELETE",&url,Some(TOKEN),None);
        let guard=PgAdvisoryLockGuard::acquire(&pool,LockDomain::SyncTask,task.as_uuid()).await.unwrap();
        assert_eq!(delete().await.0,409);
        guard.unlock().await.unwrap();
        assert_eq!(admin_call(fx.app.clone(),"DELETE",&url,None,None).await.0,401);
        let store=requests::PgStore(pool.clone());
        store.accept(caller,"original",&target).await.unwrap();
        assert_eq!(delete().await.0,409);
        sqlx::query("UPDATE library_requests SET status='cancelled' WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        let file=format!("{}/library/sample.strm",fx.root());
        std::fs::create_dir_all(format!("{}/library",fx.root())).unwrap();
        std::fs::write(&file,b"untouched").unwrap();
        let modified=std::fs::metadata(&file).unwrap().modified().unwrap();
        sqlx::query("CREATE FUNCTION reject_delete() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'rollback'; END $$").execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER reject_delete BEFORE DELETE ON sync_tasks FOR EACH ROW EXECUTE FUNCTION reject_delete()").execute(&pool).await.unwrap();
        assert_ne!(delete().await.0,204);
        assert!(sync_tasks::get(&pool,task).await.unwrap().is_some());
        assert!(sqlx::query_scalar::<_,bool>("SELECT enabled FROM library_clients WHERE id=$1").bind(caller).fetch_one(&pool).await.unwrap());
        sqlx::query("DROP TRIGGER reject_delete ON sync_tasks").execute(&pool).await.unwrap();
        let result=delete().await;assert_eq!(result.0,204,"{result:?}");
        assert_eq!(delete().await.0,404);
        assert!(store.accept(caller,"next",&target).await.is_err());
        assert_eq!(std::fs::read(&file).unwrap(),b"untouched");
        assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(),modified);
        assert!(sync_tasks::local_roots(&pool).await.unwrap().is_empty());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn removal_and_admission_cannot_both_succeed() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, target) = task_fixture(&pool).await;
        let caller = client(&pool, task).await;
        let url = format!("/api/v1/sync-tasks/{task}");
        let store = requests::PgStore(pool.clone());
        let (deleted, accepted) = tokio::join!(
            admin_call(fx.app.clone(), "DELETE", &url, Some(TOKEN), None),
            store.accept(caller, "race", &target)
        );
        assert!(
            matches!((deleted.0, accepted.is_ok()), (204, false) | (409, true)),
            "{deleted:?}"
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
#[tokio::test]
#[ignore]
async fn paused_and_retired_rules_keep_old_plans_and_roots_without_reactivation() {
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        organizer_cases::chains(&fx);
        let account = create_account(&fx.app, "rule-lifecycle").await;
        let id = organizer_cases::create(&fx, account).await;
        let before = organizer::get(&pool, id)
            .await
            .unwrap()
            .unwrap()
            .rule()
            .unwrap()
            .binding()
            .unwrap();
        let path = format!("/api/v1/organizer/rules/{id}");
        for enabled in [false, true] {
            // Lifecycle switches remain available when root reads are unavailable.
            *fx.storage.ancestors.lock().unwrap() = Some(vec![]);
            let (status, body) = admin_call(
                fx.app.clone(),
                "PATCH",
                &path,
                Some(TOKEN),
                Some(json!({"enabled":enabled})),
            )
            .await;
            assert_eq!(status, 200, "{body}");
            let rule = organizer::get(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .rule()
                .unwrap();
            assert_eq!(rule.binding().unwrap(), before);
            assert_eq!(rule.runnable(), enabled);
            if !enabled {
                assert_eq!(
                    admin_call(
                        fx.app.clone(),
                        "POST",
                        &format!("{path}/plan"),
                        Some(TOKEN),
                        None
                    )
                    .await
                    .0,
                    409
                );
            }
        }
        organizer_cases::chains(&fx);
        let (status, plan) = admin_call(
            fx.app.clone(),
            "POST",
            &format!("{path}/plan"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(status, 200, "{plan}");
        assert_eq!(plan["draft"], true);
        let rule = organizer::get(&pool, id)
            .await
            .unwrap()
            .unwrap()
            .rule()
            .unwrap();
        let evidence = vane_organizer::OrganizerEngine::new(rule.params().config.clone())
            .unwrap()
            .plan(vec![], vec![], Some(rule.binding().unwrap()))
            .unwrap();
        let preview = organizer::save_plan(&pool, id, &evidence).await.unwrap();
        for _ in 0..2 {
            assert_eq!(
                admin_call(fx.app.clone(), "DELETE", &path, Some(TOKEN), None)
                    .await
                    .0,
                204
            );
        }
        assert!(organizer::get_plan(&pool, preview).await.unwrap().is_some());
        let retired = organizer::get(&pool, id)
            .await
            .unwrap()
            .unwrap()
            .rule()
            .unwrap();
        assert!(!retired.runnable());
        assert_eq!(retired.binding().unwrap(), before);
        assert!(organizer::list(&pool).await.unwrap().is_empty());
        assert_eq!(organizer::retired_page(&pool, None).await.unwrap().len(), 1);
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "PATCH",
                &path,
                Some(TOKEN),
                Some(json!({"enabled":true}))
            )
            .await
            .0,
            409
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!("{path}/plan"),
                Some(TOKEN),
                None
            )
            .await
            .0,
            409
        );
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(
            organizer::roots(&mut conn, account.as_uuid())
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(
            sqlx::query("UPDATE organizer_rules SET retired_at=NULL WHERE id=$1")
                .bind(id)
                .execute(&pool)
                .await
                .is_err()
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

async fn complete_observation(pool: &PgPool, target: Target, objects: i32) -> Uuid {
    sqlx::query("INSERT INTO library_coverage(task_id,directory_id,binding_generation,relative_path) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING").bind(target.binding.task_id).bind(&target.directory_id).bind(target.binding.generation).bind(&target.relative_path).execute(pool).await.unwrap();
    let id = observations::enqueue(pool, target, vane_library::Origin::Scheduled)
        .await
        .unwrap()
        .unwrap();
    let store = requests::PgStore(pool.clone());
    let request = store.get(id).await.unwrap().unwrap();
    sync_runs::start_directory_request(pool, &request)
        .await
        .unwrap();
    requests::bind_run(pool, &request).await.unwrap();
    observations::begin(pool, id).await.unwrap();
    sqlx::query("INSERT INTO library_observation_objects(request_id,file_id,facts) SELECT $1,i::text,'{}'::jsonb FROM generate_series(1,$2) i").bind(id).bind(objects).execute(pool).await.unwrap();
    sqlx::query("UPDATE library_observations SET total=$2,next_offset=$2,pages=($2+199)/200,exhausted=true,state='complete',completed_at=now()-interval '40 days' WHERE request_id=$1").bind(id).bind(objects).execute(pool).await.unwrap();
    sync_runs::finish(
        pool,
        vane_core::ids::SyncRunId::from_uuid(id),
        SyncRunStatus::Completed,
        None,
        &json!({}),
        None,
    )
    .await
    .unwrap();
    store.update(id, State::Succeeded, None).await.unwrap();
    id
}
#[tokio::test]
#[ignore]
async fn observation_retention_is_bounded_protects_current_coverage_and_recovers_partial_archive() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, target) = task_fixture(&pool).await;
        observations::seed(&pool, &target.binding).await.unwrap();
        let id = complete_observation(&pool, target, 3001).await;
        assert_eq!(
            observations::prune_details(&pool, 1, 0).await.unwrap(),
            0,
            "current coverage protected"
        );
        sqlx::query("UPDATE library_coverage SET request_id=NULL WHERE task_id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(observations::prune_details(&pool, 0, 0).await.unwrap(), 0);
        assert!(observations::prune_details(&pool, 36501, 0).await.is_err());
        for removed in [1000, 1000, 1000, 1] {
            assert_eq!(
                observations::prune_details(&pool, 1, 0).await.unwrap(),
                removed
            );
            assert_eq!(observations::verify_restore(&pool).await.unwrap(), 1);
            assert!(
                requests::PgStore(pool.clone())
                    .get(id)
                    .await
                    .unwrap()
                    .unwrap()
                    .state()
                    .terminal()
            );
        }
        assert_eq!(observations::prune_details(&pool, 1, 0).await.unwrap(), 0);
        assert!(
            observations::get(&pool, id)
                .await
                .unwrap()
                .unwrap()
                .details_archived_at
                .is_some()
        );
        assert!(
            sqlx::query("UPDATE library_coverage SET request_id=$2 WHERE task_id=$1")
                .bind(task.as_uuid())
                .bind(id)
                .execute(&pool)
                .await
                .is_err()
        );
        assert_eq!(
            sync_runs::prune_history(&pool, 1, 0).await.unwrap(),
            0,
            "fixed identity retained"
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
#[tokio::test]
#[ignore]
async fn observation_archive_failure_rolls_back_marker_and_needs_review_stays_protected() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,target)=task_fixture(&pool).await;
        observations::seed(&pool,&target.binding).await.unwrap();
        let id=complete_observation(&pool,target,2).await;
        sqlx::query("UPDATE library_coverage SET request_id=NULL WHERE task_id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();
        sqlx::raw_sql("CREATE FUNCTION refuse_archive() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'fixture'; END $$; CREATE TRIGGER refuse_archive BEFORE DELETE ON library_observation_objects FOR EACH ROW EXECUTE FUNCTION refuse_archive();").execute(&pool).await.unwrap();
        assert!(observations::prune_details(&pool,1,0).await.is_err());assert!(observations::get(&pool,id).await.unwrap().unwrap().details_archived_at.is_none());
        assert_eq!(observations::verify_restore(&pool).await.unwrap(),1);
        sqlx::query("DROP TRIGGER refuse_archive ON library_observation_objects").execute(&pool).await.unwrap();
        sqlx::query("UPDATE library_requests SET status='needs_review' WHERE id=$1").bind(id).execute(&pool).await.unwrap();
        assert_eq!(observations::prune_details(&pool,1,0).await.unwrap(),0);
        sqlx::query("UPDATE library_requests SET status='succeeded' WHERE id=$1").bind(id).execute(&pool).await.unwrap();
        assert_eq!(observations::prune_details(&pool,1,0).await.unwrap(),2);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn physical_aliases_and_unverified_owners_block_registration_until_removal() {
    use std::{fs, os::unix::fs::symlink};
    event_cases::with_event_database(|pool| async move {
        let fx = fixture(&pool).await;
        vane_server::library::suspend_for_test(&fx.app).await;
        let account = fx.insert_account("local-alias").await;
        let root = fx.root();
        let original = format!("{root}/real/library");
        let alias = format!("{root}/alias/library");
        fs::create_dir_all(&original).unwrap();
        fs::create_dir_all(format!("{root}/fresh")).unwrap();
        symlink(format!("{root}/real"), format!("{root}/alias")).unwrap();
        let create = |path: String, remote: &'static str| {
            let app = fx.app.clone();
            async move {
                admin_call(
                    app,
                    "POST",
                    "/api/v1/sync-tasks",
                    Some(TOKEN),
                    Some(json!({
                        "name":remote,"account_id":account.as_uuid(),"remote_root_id":remote,
                        "remote_root_path":format!("/{remote}"),"local_root":path
                    })),
                )
                .await
            }
        };
        let (a, b) = tokio::join!(
            create(original.clone(), "100"),
            create(alias.clone(), "101")
        );
        let (winner, other) = if a.0 == 201 { (a, b) } else { (b, a) };
        assert_eq!(winner.0, 201, "{winner:?}");
        assert_eq!(other.0, 409, "{other:?}");
        let id = winner.1["id"].as_str().unwrap();
        let url = format!("/api/v1/sync-tasks/{id}");
        let selected = winner.1["local_root"].as_str().unwrap();
        let alternate = if selected == original {
            alias.clone()
        } else {
            original.clone()
        };
        assert_eq!(create(alternate.clone(), "102").await.0, 409);
        fs::rename(&original, format!("{root}/retained")).unwrap();
        assert_eq!(create(format!("{root}/fresh"), "103").await.0, 409);
        fs::create_dir(&original).unwrap();
        for patch in [
            json!({"remote_root_path":"/changed"}),
            json!({"local_root":format!("{selected}/")}),
        ] {
            assert_eq!(
                admin_call(fx.app.clone(), "PATCH", &url, Some(TOKEN), Some(patch))
                    .await
                    .0,
                409
            );
        }
        fs::rename(&original, format!("{root}/replacement")).unwrap();
        fs::rename(format!("{root}/retained"), &original).unwrap();
        assert_eq!(
            admin_call(fx.app.clone(), "DELETE", &url, Some(TOKEN), None)
                .await
                .0,
            204
        );
        assert_eq!(create(alternate, "104").await.0, 201);
        assert_eq!(create(format!("{root}/fresh"), "105").await.0, 201);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn stop_and_remove_settles_an_abandoned_run() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _) = task_fixture(&pool).await;
        sync_runs::start(&pool, task, SyncRunMode::Full, 0, 0)
            .await
            .unwrap();
        let url = format!("/api/v1/sync-tasks/{task}");
        assert_eq!(
            admin_call(fx.app.clone(), "DELETE", &url, Some(TOKEN), None)
                .await
                .0,
            409
        );
        let result = admin_call(
            fx.app.clone(),
            "DELETE",
            &format!("{url}?stop=true"),
            Some(TOKEN),
            None,
        )
        .await;
        assert_eq!(result.0, 204, "{result:?}");
        assert!(sync_tasks::get(&pool, task).await.unwrap().is_none());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
