use super::*;
use vane_db::repos::{library_subtrees, media_files};
use vane_drivers::ObjectPresence;
use vane_library::enums::FileStatus;

async fn initial(fx: &Fixture, token: &str) -> Uuid {
    fx.storage.dirs.lock().unwrap().insert(
        "10".into(),
        vec![directory("11", "Season"), hashed("101", "Movie.mkv")],
    );
    fx.storage
        .dirs
        .lock()
        .unwrap()
        .insert("11".into(), vec![hashed("102", "Episode.mkv")]);
    fx.storage
        .ancestors
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .push((
            "11".into(),
            vec![
                ("0".into(), String::new()),
                ("10".into(), "Movie".into()),
                ("11".into(), "Season".into()),
            ],
        ));
    let id = submit(fx, token, "initial-subtree", "Movie").await;
    wait_state(&fx.app, id, State::Succeeded).await;
    let task: Uuid = sqlx::query_scalar("SELECT task_id FROM library_requests WHERE id=$1")
        .bind(id)
        .fetch_one(&fx.app.pool)
        .await
        .unwrap();
    let parent = reconcile(fx, TaskId::from_uuid(task), "0", "").await;
    wait_state(&fx.app, parent, State::Succeeded).await;
    id
}
async fn disappear(fx: &Fixture, task: TaskId) -> Uuid {
    set_listing(&fx.storage, vec![directory("20", "Other")]);
    let id = reconcile(fx, task, "0", "").await;
    wait_state(&fx.app, id, State::Succeeded).await;
    id
}
async fn states(pool: &PgPool, task: TaskId) -> Vec<FileStatus> {
    let mut result = Vec::new();
    for id in ["101", "102"] {
        result.push(
            media_files::get_by_file_id(pool, task, id)
                .await
                .unwrap()
                .unwrap()
                .status(),
        );
    }
    result
}
fn missing(fx: &Fixture, count: usize) {
    fx.storage
        .presence_results
        .lock()
        .unwrap()
        .extend((0..count).map(|_| ObjectPresence::Missing));
}

#[tokio::test]
#[ignore]
async fn vanished_subtree_unknown_keeps_each_managed_file_and_distinct_snapshot() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,token,_)=setup(&pool).await;initial(&fx,&token).await;
        let id=disappear(&fx,task).await;
        assert_eq!(states(&pool,task).await,vec![FileStatus::Active,FileStatus::Active]);
        let (count,state):(i64,String)=sqlx::query_as("SELECT count(m.*),r.state FROM library_subtree_reviews r JOIN library_subtree_members m ON m.review_id=r.id WHERE r.request_id=$1 GROUP BY r.state").bind(id).fetch_one(&pool).await.unwrap();
        assert_eq!(count,4);assert_eq!(state,"deferred");
        assert_eq!(*fx.storage.presence_calls.lock().unwrap(),vec!["10","101","102","11"]);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_missing").fetch_one(&pool).await.unwrap(),0);
        assert_eq!(library_subtrees::verify_restore(&pool).await.unwrap(),1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_requires_every_id_distinct_observations_and_time_grace() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        initial(&fx, &token).await;
        missing(&fx, 4);
        let first = disappear(&fx, task).await;
        assert_eq!(
            states(&pool, task).await,
            vec![FileStatus::Active, FileStatus::Active]
        );
        let rows = sqlx::query_scalar::<_, i32>(
            "SELECT observations FROM library_missing ORDER BY media_file_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(rows, vec![1, 1]);
        age_missing(&pool, task).await;
        // Four snapshot probes and a fresh root/file lookup for each effect.
        missing(&fx, 8);
        let second = disappear(&fx, task).await;
        assert_ne!(first, second);
        assert_eq!(
            states(&pool, task).await,
            vec![FileStatus::Deleted, FileStatus::Deleted]
        );
        assert!(!std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        assert!(
            !std::path::Path::new(&format!("{}/library/Movie/Season/Episode.strm", fx.root()))
                .exists()
        );
        assert_eq!(library_subtrees::verify_restore(&pool).await.unwrap(), 2);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_current_positive_resets_grace_and_never_deletes_siblings() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,token,_)=setup(&pool).await;initial(&fx,&token).await;missing(&fx,4);disappear(&fx,task).await;age_missing(&pool,task).await;
        fx.storage.presence_results.lock().unwrap().extend([ObjectPresence::Missing,ObjectPresence::Present(vane_core::ids::FileId::new("101").unwrap()),ObjectPresence::Missing,ObjectPresence::Missing]);
        disappear(&fx,task).await;
        assert_eq!(states(&pool,task).await,vec![FileStatus::Active,FileStatus::Active]);
        let count:i64=sqlx::query_scalar("SELECT count(*) FROM library_missing m JOIN media_files f ON f.id=m.media_file_id WHERE f.file_id='101'").fetch_one(&pool).await.unwrap();assert_eq!(count,0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
    for stored_fact in [true, false] {
        event_cases::with_event_database(move |pool| async move {
            use vane_library::subtree::{Fact, Store as _};
            let (fx, task, token, _) = setup(&pool).await;
            large_initial(&fx, &token).await;
            missing(&fx, 7);
            disappear(&fx, task).await;
            age_missing(&pool, task).await;
            set_listing(&fx.storage, vec![directory("20", "Other")]);
            missing(&fx, 7);
            let id = reconcile(&fx, task, "0", "").await;
            pause(&fx, id).await;
            let seq: i64 = sqlx::query_scalar("SELECT run_seq FROM sync_runs WHERE id=$1")
                .bind(id).fetch_one(&pool).await.unwrap();
            let store = library_subtrees::Store { pool: pool.clone(), request: id, seq: seq as u64 };
            let probe = store.next().await.unwrap().unwrap();
            let file = vane_core::ids::MediaFileId::from_uuid(probe.member.media_id().unwrap());
            let snapshot_version = probe.member.version().unwrap();
            let before = media_files::get(&pool, file).await.unwrap().unwrap();
            assert_eq!(before.row_version(), snapshot_version);
            assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing WHERE media_file_id=$1")
                .bind(file.as_uuid()).fetch_one(&pool).await.unwrap(), 1);
            // A concurrent registration edit must keep its fields/version,
            // while a positive fact for this original ID resets old grace.
            sqlx::query("UPDATE media_files SET row_version=row_version+1 WHERE id=$1")
                .bind(file.as_uuid()).execute(&pool).await.unwrap();
            let edited = media_files::get(&pool, file).await.unwrap().unwrap();
            if stored_fact {
                store.record(&probe, Fact::Present).await.unwrap();
                assert_eq!(sqlx::query_scalar::<_, String>("SELECT fact FROM library_subtree_members WHERE review_id=$1 AND object_id=$2")
                    .bind(probe.review_id).bind(probe.member.id()).fetch_one(&pool).await.unwrap(), "present");
            } else {
                vane_db::repos::library_observations::record_presence(&pool, file, snapshot_version, seq as u64)
                    .await.unwrap();
            }
            assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing WHERE media_file_id=$1")
                .bind(file.as_uuid()).fetch_one(&pool).await.unwrap(), 0,
                "positive original-ID facts must clear grace even when the row CAS no longer matches");
            let after = media_files::get(&pool, file).await.unwrap().unwrap();
            assert_eq!(after.row_version(), edited.row_version());
            assert_eq!(after.last_seen_run_seq(), edited.last_seen_run_seq());
            assert_eq!(after.status(), FileStatus::Active);
            fx.app.shutdown(Duration::from_secs(1)).await;
        }).await;
    }
    println!(
        "positive grace race: stored and direct positives clear grace without overwriting changed rows"
    );
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_restore_rejects_member_escape_and_false_complete() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,token,_)=setup(&pool).await;initial(&fx,&token).await;let id=disappear(&fx,task).await;
        sqlx::query("UPDATE library_subtree_reviews SET state='complete' WHERE request_id=$1").bind(id).execute(&pool).await.unwrap();assert!(library_subtrees::verify_restore(&pool).await.is_err());
        sqlx::query("UPDATE library_subtree_reviews SET state='deferred' WHERE request_id=$1").bind(id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE library_subtree_members SET member=jsonb_set(member,'{relative_path}','\"outside/file.mkv\"') WHERE object_id='101'").execute(&pool).await.unwrap();assert!(library_subtrees::verify_restore(&pool).await.is_err());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

async fn pause(fx: &Fixture, id: Uuid) {
    dispatch_for_test(&fx.app, id).await.unwrap();
    assert!(
        until(
            || async {
                sync_runs::get(&fx.app.pool, SyncRunId::from_uuid(id))
                    .await
                    .unwrap()
                    .is_some_and(|r| r.status == "PAUSED_COOLDOWN")
            },
            Duration::from_secs(15)
        )
        .await
    );
}
async fn large_initial(fx: &Fixture, token: &str) {
    // initial() replaces Movie's listing; add the extra files after it and
    // run an independent upsert to persist them before nominating a review.
    initial(fx, token).await;
    for id in ["103", "104", "105"] {
        fx.storage
            .dirs
            .lock()
            .unwrap()
            .get_mut("10")
            .unwrap()
            .push(hashed(id, &format!("Extra-{id}.mkv")));
    }
    let id = submit(fx, token, "large-subtree", "Movie").await;
    wait_state(&fx.app, id, State::Succeeded).await;
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_restart_resumes_original_members_without_replaying_saved_probes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        large_initial(&fx, &token).await;
        set_listing(&fx.storage, vec![directory("20", "Other")]);
        missing(&fx, 7);
        let id = reconcile(&fx, task, "0", "").await;
        pause(&fx, id).await;
        assert_eq!(
            PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Running
        );
        assert_eq!(
            *fx.storage.presence_calls.lock().unwrap(),
            vec!["10", "101", "102", "103"]
        );
        assert_eq!(library_subtrees::verify_restore(&pool).await.unwrap(), 1);
        let Fixture {
            app: old,
            storage,
            env,
            _dir: dir,
            ..
        } = fx;
        let open115 = old.open115.clone();
        old.shutdown(Duration::from_secs(1)).await;
        drop(old);
        let restarted =
            bootstrap_app_with_services(env, open115, storage.clone(), None, None).await;
        wait_state(&restarted, id, State::Succeeded).await;
        assert_eq!(
            *storage.presence_calls.lock().unwrap(),
            vec!["10", "101", "102", "103", "104", "105", "11"]
        );
        let (saved, complete): (i64, bool) =
            sqlx::query_as("SELECT count(*),bool_and(fact='missing') FROM library_subtree_members")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((saved, complete), (7, true));
        assert!(dir.path().join("library/Movie/Movie.strm").exists());
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM library_missing WHERE observations=1"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            5
        );
        assert_eq!(library_subtrees::verify_restore(&pool).await.unwrap(), 1);
        restarted.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_cancelled_slice_never_queries_remaining_members() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        large_initial(&fx, &token).await;
        set_listing(&fx.storage, vec![directory("20", "Other")]);
        missing(&fx, 7);
        let id = reconcile(&fx, task, "0", "").await;
        pause(&fx, id).await;
        assert_eq!(
            PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Running
        );
        repo::cancel(&pool, id).await.unwrap();
        wait_state(&fx.app, id, State::Cancelled).await;
        assert_eq!(fx.storage.presence_calls.lock().unwrap().len(), 4);
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM library_subtree_members WHERE fact IS NULL"
            )
            .fetch_one(&pool)
            .await
            .unwrap(),
            3
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(library_subtrees::verify_restore(&pool).await.unwrap(), 1);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_final_root_uncertainty_preserves_the_entire_group() {
    for positive in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, task, token, _) = setup(&pool).await;
            initial(&fx, &token).await;
            missing(&fx, 4);
            disappear(&fx, task).await;
            age_missing(&pool, task).await;
            missing(&fx, 4);
            fx.storage
                .presence_results
                .lock()
                .unwrap()
                .push_back(if positive {
                    ObjectPresence::Present(vane_core::ids::FileId::new("10").unwrap())
                } else {
                    ObjectPresence::Unknown
                });
            let id = disappear(&fx, task).await;
            assert_eq!(
                states(&pool, task).await,
                vec![FileStatus::Active, FileStatus::Active]
            );
            assert_eq!(fx.storage.presence_calls.lock().unwrap().len(), 9);
            assert_eq!(
                sqlx::query_scalar::<_, String>(
                    "SELECT state FROM library_subtree_reviews WHERE request_id=$1"
                )
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap(),
                "deferred"
            );
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_changed_member_version_invalidates_the_fixed_snapshot() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        large_initial(&fx, &token).await;
        set_listing(&fx.storage, vec![directory("20", "Other")]);
        missing(&fx, 7);
        let id = reconcile(&fx, task, "0", "").await;
        pause(&fx, id).await;
        assert_eq!(
            PgStore(pool.clone())
                .get(id)
                .await
                .unwrap()
                .unwrap()
                .state(),
            State::Running
        );
        sqlx::query(
            "UPDATE media_files SET row_version=row_version+1 WHERE task_id=$1 AND file_id='101'",
        )
        .bind(task.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
        wait_state(&fx.app, id, State::Succeeded).await;
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            states(&pool, task).await,
            vec![FileStatus::Active, FileStatus::Active]
        );
        assert_eq!(fx.storage.presence_calls.lock().unwrap().len(), 7);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_over_budget_freezes_all_members_before_effect_probes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        large_initial(&fx, &token).await;
        for id in ["106", "107"] {
            fx.storage
                .dirs
                .lock()
                .unwrap()
                .get_mut("10")
                .unwrap()
                .push(hashed(id, &format!("Extra-{id}.mkv")));
        }
        let upsert = submit(&fx, &token, "budget-subtree", "Movie").await;
        wait_state(&fx.app, upsert, State::Succeeded).await;
        missing(&fx, 9);
        disappear(&fx, task).await;
        age_missing(&pool, task).await;
        set_listing(&fx.storage, vec![directory("20", "Other")]);
        missing(&fx, 9);
        let id = reconcile(&fx, task, "0", "").await;
        wait_state(&fx.app, id, State::NeedsReview).await;
        assert_eq!(
            vane_db::repos::pending_deletes::list_pending(&pool, task)
                .await
                .unwrap()
                .len(),
            7
        );
        assert_eq!(fx.storage.presence_calls.lock().unwrap().len(), 18);
        assert!(
            media_files::list_live(&pool, task)
                .await
                .unwrap()
                .iter()
                .all(|f| f.status() == FileStatus::DeleteFrozen)
        );
        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_preserves_admin_protection_and_foreign_local_bytes() {
    for protect in [false, true] {
        event_cases::with_event_database(move |pool| async move {
            let (fx, task, token, _) = setup(&pool).await;
            initial(&fx, &token).await;
            missing(&fx, 4);
            disappear(&fx, task).await;
            age_missing(&pool, task).await;
            let path = format!("{}/library/Movie/Movie.strm", fx.root());
            if protect {
                let row = media_files::get_by_file_id(&pool, task, "101")
                    .await
                    .unwrap()
                    .unwrap();
                media_files::set_delete_protected(&pool, row.id(), row.row_version(), true)
                    .await
                    .unwrap();
            } else {
                std::fs::write(&path, "foreign bytes").unwrap();
            }
            missing(&fx, 8);
            set_listing(&fx.storage, vec![directory("20", "Other")]);
            let id = reconcile(&fx, task, "0", "").await;
            wait_state(
                &fx.app,
                id,
                if protect {
                    State::Succeeded
                } else {
                    State::Failed
                },
            )
            .await;
            let row = media_files::get_by_file_id(&pool, task, "101")
                .await
                .unwrap()
                .unwrap();
            assert_ne!(row.status(), FileStatus::Deleted);
            if protect {
                assert!(row.delete_protected());
                assert!(std::path::Path::new(&path).exists());
            } else {
                assert_eq!(std::fs::read_to_string(&path).unwrap(), "foreign bytes");
            }
            fx.app.shutdown(Duration::from_secs(1)).await;
        })
        .await;
    }
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_archive_waits_for_terminal_unreferenced_run_and_checks_remaining_data() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,token,_)=setup(&pool).await;initial(&fx,&token).await;
        let id=disappear(&fx,task).await;
        sqlx::query("UPDATE library_observations SET completed_at=now()-interval '40 days' WHERE request_id=$1").bind(id).execute(&pool).await.unwrap();
        assert_eq!(library_subtrees::prune(&pool,1,0).await.unwrap(),0);
        sqlx::query("UPDATE library_coverage SET request_id=NULL WHERE request_id=$1").bind(id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE sync_runs SET finished_at=NULL WHERE id=$1").bind(id).execute(&pool).await.unwrap();
        assert_eq!(library_subtrees::prune(&pool,1,0).await.unwrap(),0);
        sqlx::query("UPDATE sync_runs SET finished_at=now() WHERE id=$1").bind(id).execute(&pool).await.unwrap();
        assert_eq!(library_subtrees::prune(&pool,1,0).await.unwrap(),4);
        assert_eq!(library_subtrees::verify_restore(&pool).await.unwrap(),1);
        let review:Uuid=sqlx::query_scalar("SELECT id FROM library_subtree_reviews WHERE request_id=$1").bind(id).fetch_one(&pool).await.unwrap();
        let escaped=vane_library::subtree::Member::new("101".into(),"10".into(),"outside/Movie.mkv".into(),vane_library::subtree::Kind::File,Some(Uuid::now_v7()),Some(1)).unwrap();
        sqlx::query("INSERT INTO library_subtree_members(review_id,object_id,member) VALUES($1,'101',$2)").bind(review).bind(serde_json::to_value(escaped).unwrap()).execute(&pool).await.unwrap();
        assert!(library_subtrees::verify_restore(&pool).await.is_err());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn vanished_subtree_publication_fence_rejects_changed_admission_after_probe() {
    use vane_library::subtree::{Fact, Store as _};
    for mutation in ["cancel", "account", "binding", "recovery"] {
        event_cases::with_event_database(move |pool|async move {
            let (fx,task,token,_)=setup(&pool).await;large_initial(&fx,&token).await;
            set_listing(&fx.storage,vec![directory("20","Other")]);missing(&fx,7);
            let id=reconcile(&fx,task,"0","").await;pause(&fx,id).await;
            let seq:i64=sqlx::query_scalar("SELECT run_seq FROM sync_runs WHERE id=$1").bind(id).fetch_one(&pool).await.unwrap();
            let store=library_subtrees::Store{pool:pool.clone(),request:id,seq:seq as u64};
            let probe=store.next().await.unwrap().unwrap();
            match mutation {
                "cancel"=>{repo::cancel(&pool,id).await.unwrap();}
                "account"=>{sqlx::query("UPDATE accounts SET status='DISABLED' WHERE id=(SELECT account_id FROM sync_tasks WHERE id=$1)").bind(task.as_uuid()).execute(&pool).await.unwrap();}
                "binding"=>{sqlx::query("UPDATE sync_tasks SET remote_root_path='/changed' WHERE id=$1").bind(task.as_uuid()).execute(&pool).await.unwrap();}
                _=>{sqlx::query("INSERT INTO recovery_admission(singleton,epoch,held) VALUES(true,$1,true)").bind(Uuid::now_v7()).execute(&pool).await.unwrap();}
            }
            assert_eq!(store.record(&probe,Fact::Present).await,Err(vane_library::Error::Changed));
            assert!(store.finish().await.is_err());
            assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_subtree_members WHERE fact IS NULL").fetch_one(&pool).await.unwrap(),3);
            assert_eq!(states(&pool,task).await,vec![FileStatus::Active,FileStatus::Active]);
            fx.app.shutdown(Duration::from_secs(1)).await;
        }).await;
    }
}
#[tokio::test]
#[ignore]
async fn vanished_subtree_recovery_rechecks_header_and_resets_only_derived_eligibility() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,token,_)=setup(&pool).await;initial(&fx,&token).await;missing(&fx,4);let id=disappear(&fx,task).await;
        let facts:serde_json::Value=sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(m) ORDER BY object_id) FROM library_subtree_members m").fetch_one(&pool).await.unwrap();
        let account:Uuid=sqlx::query_scalar("SELECT account_id FROM sync_tasks WHERE id=$1").bind(task.as_uuid()).fetch_one(&pool).await.unwrap();
        let account=vane_core::ids::AccountId::from_uuid(account);
        let version=vane_db::repos::accounts::get(&pool,account).await.unwrap().unwrap().token_version;
        assert!(vane_db::repos::account_auth::bind_identity(&pool,account,version,"12345").await.unwrap());
        *fx.storage.probe_identity.lock().unwrap()=Some("12345".into());
        let Fixture{app:old,storage,env,_dir:dir,..}=fx;let open115=old.open115.clone();old.shutdown(Duration::from_secs(1)).await;drop(old);
        assert!(until(||async{vane_db::repos::recovery::prepare(&pool).await.is_ok()},Duration::from_secs(3)).await);
        let app=bootstrap_app_with_services(env,open115,storage,None,None).await;suspend_for_test(&app).await;
        let (status,view)=admin_call(app.clone(),"POST","/api/v1/recovery/review",Some(TOKEN),None).await;assert_eq!(status,200);assert_eq!(view["ready"],true,"{view}");
        sqlx::query("UPDATE library_subtree_reviews SET issue='changed_header' WHERE request_id=$1").bind(id).execute(&pool).await.unwrap();
        let confirmation=serde_json::json!({"epoch":view["epoch"],"evidence_hash":view["evidence_hash"],"acknowledge_current_state":true});
        assert_eq!(admin_call(app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(confirmation)).await.0,409);
        let (_,view)=admin_call(app.clone(),"POST","/api/v1/recovery/review",Some(TOKEN),None).await;
        let confirmation=serde_json::json!({"epoch":view["epoch"],"evidence_hash":view["evidence_hash"],"acknowledge_current_state":true});
        assert_eq!(admin_call(app.clone(),"POST","/api/v1/recovery/admit",Some(TOKEN),Some(confirmation)).await.0,204);
        assert_eq!(sqlx::query_scalar::<_,String>("SELECT state FROM library_subtree_reviews WHERE request_id=$1").bind(id).fetch_one(&pool).await.unwrap(),"gap");
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_missing").fetch_one(&pool).await.unwrap(),0);
        assert_eq!(sqlx::query_scalar::<_,serde_json::Value>("SELECT jsonb_agg(to_jsonb(m) ORDER BY object_id) FROM library_subtree_members m").fetch_one(&pool).await.unwrap(),facts);
        assert_eq!(library_subtrees::verify_restore(&pool).await.unwrap(),1);
        let evidence:serde_json::Value=sqlx::query_scalar("SELECT evidence FROM recovery_admission_audit WHERE action='admitted'").fetch_one(&pool).await.unwrap();assert_eq!(evidence["reset_subtree_reviews"],1);
        assert!(dir.path().join("library/Movie/Movie.strm").exists());
        app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn vanished_subtree_cancellation_during_effect_probe_leaves_every_file() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        initial(&fx, &token).await;
        missing(&fx, 4);
        disappear(&fx, task).await;
        age_missing(&pool, task).await;
        missing(&fx, 8);
        *fx.storage.presence_delay.lock().unwrap() = Duration::from_millis(500);
        set_listing(&fx.storage, vec![directory("20", "Other")]);
        let id = reconcile(&fx, task, "0", "").await;
        dispatch_for_test(&fx.app, id).await.unwrap();
        assert!(
            until(
                || async { fx.storage.presence_calls.lock().unwrap().len() == 9 },
                Duration::from_secs(15)
            )
            .await
        );
        repo::cancel(&pool, id).await.unwrap();
        wait_state(&fx.app, id, State::Cancelled).await;
        assert_eq!(
            states(&pool, task).await,
            vec![FileStatus::Active, FileStatus::Active]
        );
        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        assert_eq!(fx.storage.presence_calls.lock().unwrap().len(), 9);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
