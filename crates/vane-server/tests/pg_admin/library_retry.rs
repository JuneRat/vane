use super::*;

async fn cancelled_manual(fx: &Fixture, task: TaskId, key: &str) -> Uuid {
    let id = manual(fx, task, key, Some("Movie"), false).await;
    repo::cancel(&fx.app.pool, id).await.unwrap();
    dispatch_for_test(&fx.app, id).await.unwrap();
    assert_eq!(
        PgStore(fx.app.pool.clone())
            .get(id)
            .await
            .unwrap()
            .unwrap()
            .state(),
        State::Cancelled
    );
    id
}
async fn retry(fx: &Fixture, task: TaskId, id: Uuid, key: &str) -> (u16, serde_json::Value) {
    admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/sync-tasks/{task}/library-requests/{id}/retry"),
        Some(TOKEN),
        Some(serde_json::json!({"key":key})),
    )
    .await
}
#[tokio::test]
#[ignore]
async fn retry_keeps_exact_target_replays_new_key_and_rejects_cross_request_reuse() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, token, _) = setup(&pool).await;
        let old = cancelled_manual(&fx, task, "old").await;
        let a = retry(&fx, task, old, "explicit-new").await;
        assert_eq!(a.0, 202, "{}", a.1);
        let id: Uuid = a.1["request_id"].as_str().unwrap().parse().unwrap();
        assert_ne!(id, old);
        let store = PgStore(pool.clone());
        let original = store.get(old).await.unwrap().unwrap();
        let next = store.get(id).await.unwrap().unwrap();
        assert_eq!(next.target(), original.target());
        assert_eq!(next.manual(), original.manual());
        assert_eq!(
            retry(&fx, task, old, "explicit-new").await.1["request_id"],
            id.to_string()
        );
        let another = cancelled_manual(&fx, task, "other").await;
        assert_eq!(retry(&fx, task, another, "explicit-new").await.0, 409);
        let uri = format!("/api/v1/sync-tasks/{task}/library-requests/{old}/retry");
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &uri,
                Some(&token),
                Some(serde_json::json!({"key":"unauthorized"}))
            )
            .await
            .0,
            401
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &format!(
                    "/api/v1/sync-tasks/{}/library-requests/{old}/retry",
                    Uuid::now_v7()
                ),
                Some(TOKEN),
                Some(serde_json::json!({"key":"cross-task"}))
            )
            .await
            .0,
            404
        );
        assert_eq!(
            admin_call(
                fx.app.clone(),
                "POST",
                &uri,
                Some(TOKEN),
                Some(serde_json::json!({"key":"extra","path":"Other"}))
            )
            .await
            .0,
            422
        );
        wait_state(&fx.app, id, State::Succeeded).await;
        assert_eq!(
            store.get(old).await.unwrap().unwrap().state(),
            State::Cancelled
        );
        assert!(repo::verify_restore(&pool).await.unwrap() > 0);
        sqlx::query("UPDATE sync_tasks SET fsync_files=NOT fsync_files WHERE id=$1")
            .bind(task.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            retry(&fx, task, old, "explicit-new").await.1["request_id"],
            id.to_string()
        );
        assert_eq!(retry(&fx, task, old, "changed-binding").await.0, 409);
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
#[tokio::test]
#[ignore]
async fn retry_refuses_same_name_replacement_and_unsettled_original() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let old = manual(&fx, task, "old", Some("Movie"), false).await;
        assert_eq!(retry(&fx, task, old, "still-waiting").await.0, 400);
        let q = PgStore(pool.clone()).get(old).await.unwrap().unwrap();
        let vane_library_adapter::PathRequestAdmission::Reserved(run) =
            fx.app.engine.try_reserve_library_request(&q).await.unwrap()
        else {
            panic!("reservation")
        };
        repo::cancel(&pool, old).await.unwrap();
        assert_eq!(retry(&fx, task, old, "still-owned").await.0, 400);
        run.release().await.unwrap();
        dispatch_for_test(&fx.app, old).await.unwrap();
        *fx.storage.ancestors.lock().unwrap() = Some(vec![(
            "10".into(),
            vec![("0".into(), String::new()), ("10".into(), "Moved".into())],
        )]);
        set_listing(&fx.storage, vec![directory("30", "Movie")]);
        fx.storage.dirs.lock().unwrap().insert("30".into(), vec![]);
        assert_eq!(retry(&fx, task, old, "replacement").await.0, 409);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_request_retries")
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            repo::page(&pool, task.as_uuid(), None).await.unwrap().len(),
            1
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn retry_concurrency_is_atomic_and_revocation_blocks_new_admission() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,token,client)=setup(&pool).await;
        let old=submit(&fx,&token,"old","Movie").await;
        repo::cancel(&pool,old).await.unwrap();
        dispatch_for_test(&fx.app,old).await.unwrap();
        let (a,b)=tokio::join!(retry(&fx,task,old,"concurrent"),retry(&fx,task,old,"concurrent"));
        assert_eq!(a.0,202,"{}",a.1);assert_eq!(b.0,202,"{}",b.1);
        assert_eq!(a.1["request_id"],b.1["request_id"]);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_request_retries").fetch_one(&pool).await.unwrap(),1);
        // Fail the second insert; no untracked request may survive.
        sqlx::query("ALTER TABLE library_request_retries ADD CONSTRAINT test_atomic CHECK(idempotency_key <> 'reject-atomic')").execute(&pool).await.unwrap();
        assert_eq!(retry(&fx,task,old,"reject-atomic").await.0,503);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM library_requests WHERE idempotency_key='reject-atomic'").fetch_one(&pool).await.unwrap(),0);
        assert!(repo::revoke(&pool,client).await.unwrap());
        assert_eq!(retry(&fx,task,old,"revoked").await.0,409);
        assert_eq!(retry(&fx,task,old,"concurrent").await.1["request_id"],a.1["request_id"]);
        assert!(repo::verify_restore(&pool).await.unwrap()>0);
        sqlx::query("UPDATE library_request_retries SET idempotency_key='corrupt-key'").execute(&pool).await.unwrap();
        assert!(repo::verify_restore(&pool).await.is_err());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn request_pages_are_task_scoped_and_lossless_in_both_directions() {
    event_cases::with_event_database(|pool|async move {
        let (fx,task,_,_)=setup(&pool).await;
        let old=cancelled_manual(&fx,task,"page-original").await;
        for i in 0..205 {
            sqlx::query("INSERT INTO library_requests(id,task_id,idempotency_key,target,source,manual_options,status) SELECT $1,task_id,$2,target,source,manual_options,'cancelled' FROM library_requests WHERE id=$3")
                .bind(Uuid::now_v7()).bind(format!("page-{i}")).bind(old).execute(&pool).await.unwrap();
        }
        let mut cursor=None;let mut seen=std::collections::BTreeSet::new();let mut sizes=vec![];
        loop {
            let page=repo::recent_page(&pool,task.as_uuid(),cursor).await.unwrap();
            if page.is_empty(){break;}
            sizes.push(page.len());
            for request in &page { assert!(seen.insert(request.id()));assert_eq!(request.target().binding.task_id,task.as_uuid()); }
            cursor=page.last().map(|r|r.id());
        }
        assert_eq!(sizes,vec![100,100,6]);assert_eq!(seen.len(),206);
        assert!(repo::recent_page(&pool,Uuid::now_v7(),None).await.unwrap().is_empty());
        let first=repo::page(&pool,task.as_uuid(),None).await.unwrap();
        assert_eq!(first.first().unwrap().id(),*seen.first().unwrap());
        let (status,page)=admin_call(fx.app.clone(),"GET",&format!("/api/v1/sync-tasks/{task}/library-requests?newest_first=true"),Some(TOKEN),None).await;
        assert_eq!(status,200);assert_eq!(page["items"].as_array().unwrap().len(),100);assert!(page["next_cursor"].is_string());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn retry_acknowledgement_replays_while_restore_blocks_new_work() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        let old = cancelled_manual(&fx, task, "old").await;
        let accepted = retry(&fx, task, old, "before-restore").await;
        assert_eq!(accepted.0, 202);
        let Fixture {
            app,
            env,
            storage,
            tag,
            _dir,
            _wire,
        } = fx;
        let driver = app.open115.clone();
        app.shutdown(Duration::from_secs(2)).await;
        drop(app);
        crate::recovery_cases::prepare_after_stop(&pool, None).await;
        let app = bootstrap_app(env.clone(), driver, storage.clone()).await;
        suspend_for_test(&app).await;
        let fx = Fixture {
            app,
            env,
            storage,
            tag,
            _dir,
            _wire,
        };
        assert_eq!(
            retry(&fx, task, old, "before-restore").await.1["request_id"],
            accepted.1["request_id"]
        );
        assert_eq!(retry(&fx, task, old, "after-restore").await.0, 409);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_request_retries")
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
        fx.app.shutdown(Duration::from_secs(1)).await;
    })
    .await;
}
