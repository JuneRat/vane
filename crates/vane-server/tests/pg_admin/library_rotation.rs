use super::*;
use vane_db::repos::library_observations as observations;

async fn set_exclusions(fx: &Fixture, task: TaskId, excluded: &[&str]) -> vane_library::Binding {
    let (status, body) = admin_call(
        fx.app.clone(),
        "PATCH",
        &format!("/api/v1/sync-tasks/{task}"),
        Some(TOKEN),
        Some(serde_json::json!({"sync_options":{"exclude_dirs":excluded}})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (binding, _) = repo::binding(
        &fx.app.pool,
        task.as_uuid(),
        vane_server::library::revision_for_test(&fx.app),
    )
    .await
    .unwrap();
    observations::seed(&fx.app.pool, &binding).await.unwrap();
    binding
}

#[tokio::test]
#[ignore]
async fn event_hints_reviews_unverifiable_targets_and_continues_other_directories() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        set_exclusions(&fx,task,&[]).await;
        for directory in ["0", "10"] {
            sqlx::query("UPDATE library_coverage SET event_hint=true,next_due=now() WHERE task_id=$1 AND directory_id=$2").bind(task.as_uuid()).bind(directory).execute(&pool).await.unwrap();
            vane_server::library::rotate_for_test(&fx.app, 32)
                .await
                .unwrap();
            let request = repo::page(&pool, task.as_uuid(), None)
                .await
                .unwrap()
                .pop()
                .unwrap();
            assert_eq!(request.target().directory_id, directory);
            wait_state(&fx.app, request.id(), State::Succeeded).await;
        }
        let original_path = format!("{}/library/Movie/Movie.strm", fx.root());
        let original_bytes = std::fs::read(&original_path).unwrap();
        let before = observations::coverage_page(&pool, task.as_uuid(), None)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.directory_id == "10")
            .unwrap();
        fx.storage.ancestors.lock().unwrap().as_mut().unwrap()
            .retain(|(id, _)| id != "10");
        fx.storage.dirs.lock().unwrap().insert(
            "20".into(),
            vec![sfile("201", "Other.mkv", 700 * 1024 * 1024, "pcother")],
        );
        sqlx::query("UPDATE library_coverage SET event_hint=true,next_due=CASE directory_id WHEN '10' THEN now()-interval '2 days' WHEN '20' THEN now()-interval '1 day' ELSE now()+interval '1 hour' END WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        vane_server::library::rotate_for_test(&fx.app, 32).await.unwrap();
        let blocked = repo::page(&pool, task.as_uuid(), None).await.unwrap().pop().unwrap();
        assert_eq!(blocked.target().directory_id, "10");
        wait_state(&fx.app, blocked.id(), State::NeedsReview).await;
        let retained = PgStore(pool.clone()).get(blocked.id()).await.unwrap().unwrap();
        assert_eq!(retained.issue(), Some(vane_library::Issue::TargetChanged));
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM sync_runs WHERE id=$1")
            .bind(blocked.id()).fetch_one(&pool).await.unwrap(), 0);
        let after = observations::coverage_page(&pool, task.as_uuid(), None)
            .await.unwrap().into_iter().find(|c| c.directory_id == "10").unwrap();
        assert_eq!(after.last_complete_at, before.last_complete_at);
        assert!(after.next_due > time::OffsetDateTime::now_utc());
        assert_eq!(after.issue.as_deref(), Some("target_changed"));
        dispatch_for_test(&fx.app, blocked.id()).await.unwrap();
        assert_eq!(PgStore(pool.clone()).get(blocked.id()).await.unwrap().unwrap().state(), State::NeedsReview);

        vane_server::library::rotate_for_test(&fx.app, 32).await.unwrap();
        let next = repo::page(&pool, task.as_uuid(), None).await.unwrap().pop().unwrap();
        assert_eq!(next.target().directory_id, "20");
        wait_state(&fx.app, next.id(), State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{}/library/Other/Other.strm", fx.root())).exists());
        assert_eq!(std::fs::read(&original_path).unwrap(), original_bytes);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing")
            .fetch_one(&pool).await.unwrap(), 0);

        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_hints_passes_excluded_directories_and_resumes_after_reinclusion() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        set_exclusions(&fx,task,&[]).await;
        for directory in ["0", "10"] {
            sqlx::query("UPDATE library_coverage SET event_hint=true,next_due=now() WHERE task_id=$1 AND directory_id=$2").bind(task.as_uuid()).bind(directory).execute(&pool).await.unwrap();
            vane_server::library::rotate_for_test(&fx.app, 32)
                .await
                .unwrap();
            let request = repo::page(&pool, task.as_uuid(), None)
                .await
                .unwrap()
                .pop()
                .unwrap();
            assert_eq!(request.target().directory_id, directory);
            wait_state(&fx.app, request.id(), State::Succeeded).await;
        }
        let original_path = format!("{}/library/Movie/Movie.strm", fx.root());
        let original_bytes = std::fs::read(&original_path).unwrap();

        set_exclusions(&fx, task, &["Movie"]).await;
        fx.storage.dirs.lock().unwrap().insert(
            "20".into(),
            vec![sfile("201", "Other.mkv", 700 * 1024 * 1024, "pcother")],
        );
        sqlx::query("UPDATE library_coverage SET event_hint=true,next_due=CASE directory_id WHEN '10' THEN now()-interval '2 days' WHEN '20' THEN now()-interval '1 day' ELSE now()+interval '1 hour' END WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        let before = observations::coverage_page(&pool, task.as_uuid(), None)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.directory_id == "10")
            .unwrap();
        fx.storage.listing_calls.lock().unwrap().clear();

        vane_server::library::rotate_for_test(&fx.app, 32)
            .await
            .unwrap();
        let requests = repo::page(&pool, task.as_uuid(), None).await.unwrap();
        assert_eq!(requests.len(), 3, "excluded directory blocked normal discovery");
        let next = requests.last().unwrap();
        assert_eq!(next.target().directory_id, "20");
        wait_state(&fx.app, next.id(), State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{}/library/Other/Other.strm", fx.root())).exists());
        assert_eq!(std::fs::read(&original_path).unwrap(), original_bytes);
        assert!(!fx.storage.listing_calls.lock().unwrap().iter().any(|(id, _, _)| id == "10"));
        let after = observations::coverage_page(&pool, task.as_uuid(), None)
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.directory_id == "10")
            .unwrap();
        assert_eq!(after.request_id, before.request_id);
        assert_eq!(after.last_complete_at, before.last_complete_at);
        assert!(after.last_attempt_at > before.last_attempt_at);
        assert!(after.next_due > time::OffsetDateTime::now_utc());
        assert_eq!(after.issue.as_deref(), Some("directory excluded by current sync options"));
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing").fetch_one(&pool).await.unwrap(), 0);


        set_exclusions(&fx, task, &[]).await;
        fx.storage.dirs.lock().unwrap().get_mut("10").unwrap()
            .push(sfile("102", "New.mkv", 700 * 1024 * 1024, "pcnew"));
        sqlx::query("UPDATE library_coverage SET event_hint=true,next_due=CASE directory_id WHEN '10' THEN now()-interval '1 day' ELSE now()+interval '1 hour' END WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        vane_server::library::rotate_for_test(&fx.app, 32).await.unwrap();
        let resumed = repo::page(&pool, task.as_uuid(), None).await.unwrap().pop().unwrap();
        assert_eq!(resumed.target().directory_id, "10");
        wait_state(&fx.app, resumed.id(), State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{}/library/Movie/New.strm", fx.root())).exists());
        assert_eq!(std::fs::read(&original_path).unwrap(), original_bytes);
        let included = observations::coverage_page(&pool, task.as_uuid(), None)
            .await.unwrap().into_iter().find(|c| c.directory_id == "10").unwrap();
        assert!(included.last_complete_at.is_some());
        assert!(included.issue.is_none());
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_hints_advances_a_bounded_batch_of_excluded_directories() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        sqlx::query("INSERT INTO cloud_dirs(task_id,dir_id,remote_rel_path,last_seen_run_seq) SELECT $1,(1000+n)::text,'Skip'||n,0 FROM generate_series(1,40) AS n UNION ALL SELECT $1,'10','Movie',0")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        set_exclusions(&fx, task, &["Skip*"]).await;
        sqlx::query("UPDATE library_coverage SET event_hint=true,next_due=CASE WHEN directory_id='0' THEN now()+interval '1 hour' WHEN directory_id='10' THEN now() ELSE now()-interval '1 day' END WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        vane_server::library::rotate_for_test(&fx.app, 32).await.unwrap();
        assert!(repo::page(&pool, task.as_uuid(), None).await.unwrap().is_empty());
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_coverage WHERE task_id=$1 AND last_attempt_at IS NOT NULL")
            .bind(task.as_uuid()).fetch_one(&pool).await.unwrap(), 32);
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_observations").fetch_one(&pool).await.unwrap(), 0);

        vane_server::library::rotate_for_test(&fx.app, 32).await.unwrap();
        let request = repo::page(&pool, task.as_uuid(), None).await.unwrap().pop().unwrap();
        assert_eq!(request.target().directory_id, "10");
        wait_state(&fx.app, request.id(), State::Succeeded).await;
        assert!(std::path::Path::new(&format!("{}/library/Movie/Movie.strm", fx.root())).exists());
        assert!(!fx.storage.listing_calls.lock().unwrap().iter().any(|(id, _, _)| id.starts_with("10") && id != "10"));
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing").fetch_one(&pool).await.unwrap(), 0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_hints_rejects_stale_exclusion_decisions_and_preserves_queued_scopes() {
    event_cases::with_event_database(|pool| async move {
        let (fx, task, _, _) = setup(&pool).await;
        sqlx::query("INSERT INTO cloud_dirs(task_id,dir_id,remote_rel_path,last_seen_run_seq) VALUES($1,'10','Movie',0)")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        let binding = set_exclusions(&fx, task, &["Movie"]).await;
        let target = vane_library::Target {
            binding,
            relative_path: "Movie".into(),
            directory_id: "10".into(),
        };
        let mut wrong_path = target.clone();
        wrong_path.relative_path = "OldMovie".into();
        assert!(!observations::defer_excluded(&pool, &wrong_path).await.unwrap());
        let untouched = observations::coverage_page(&pool, task.as_uuid(), None)
            .await.unwrap().into_iter().find(|c| c.directory_id == "10").unwrap();
        assert!(untouched.last_attempt_at.is_none());
        assert!(untouched.issue.is_none());
        assert!(observations::defer_excluded(&pool, &target).await.unwrap());

        sqlx::query("UPDATE cloud_dirs SET remote_rel_path='Moved' WHERE task_id=$1 AND dir_id='10'")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        observations::seed(&pool, &target.binding).await.unwrap();
        assert!(!observations::defer_excluded(&pool, &target).await.unwrap());
        let new_binding = set_exclusions(&fx, task, &["Moved"]).await;
        assert!(matches!(observations::defer_excluded(&pool, &target).await, Err(vane_library::Error::Changed)));
        let current = vane_library::Target {
            binding: new_binding,
            relative_path: "Moved".into(),
            directory_id: "10".into(),
        };
        sqlx::query("UPDATE library_coverage SET event_hint=true,next_due=now() WHERE task_id=$1 AND directory_id='10'").bind(task.as_uuid()).execute(&pool).await.unwrap();
        let queued = observations::enqueue(&pool, current.clone(), vane_library::Origin::Event)
            .await.unwrap().unwrap();
        // Make it due to test the active request guard independently of the retry deadline.
        sqlx::query("UPDATE library_coverage SET event_hint=true,next_due=now()-interval '1 day' WHERE task_id=$1 AND directory_id='10'")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert!(!observations::defer_excluded(&pool, &current).await.unwrap());
        let saved = observations::coverage_page(&pool, task.as_uuid(), None)
            .await.unwrap().into_iter().find(|c| c.directory_id == "10").unwrap();
        assert_eq!(saved.request_id, Some(queued));
        assert!(saved.next_due < time::OffsetDateTime::now_utc());
        assert!(saved.last_complete_at.is_none());
        assert!(fx.storage.listing_calls.lock().unwrap().is_empty());
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_observations").fetch_one(&pool).await.unwrap(), 0);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM library_missing").fetch_one(&pool).await.unwrap(), 0);
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn event_hints_interleaves_tasks_using_their_latest_attempt() {
    event_cases::with_event_database(|pool| async move {
        let (fx, first, _, _) = setup(&pool).await;
        let other_account = fx.insert_account("rotation-other").await;
        let (other, _) = create_task(&fx.app, other_account, format!("{}/other", fx.root()), None).await;
        let first_binding = set_exclusions(&fx, first, &[]).await;
        let (other_binding, _) = repo::binding(&pool, other.as_uuid(), vane_server::library::revision_for_test(&fx.app)).await.unwrap();
        observations::seed(&pool, &other_binding).await.unwrap();
        sqlx::query("INSERT INTO library_coverage(task_id,directory_id,binding_generation,relative_path) VALUES($1,'10',$2,'Movie')")
            .bind(first.as_uuid()).bind(first_binding.generation).execute(&pool).await.unwrap();
        sqlx::query("UPDATE library_coverage SET event_hint=true,last_attempt_at=CASE WHEN task_id=$1 AND directory_id='0' THEN now()-interval '2 days' WHEN task_id=$1 THEN now() ELSE now()-interval '1 hour' END,next_due=now()-interval '1 minute'")
            .bind(first.as_uuid()).execute(&pool).await.unwrap();
        assert_eq!(observations::rotation_tasks(&pool, 1).await.unwrap(), vec![other.as_uuid()]);
        vane_server::library::rotate_for_test(&fx.app, 1).await.unwrap();
        assert!(repo::page(&pool, first.as_uuid(), None).await.unwrap().is_empty());
        let other_request = repo::page(&pool, other.as_uuid(), None).await.unwrap().pop().unwrap();
        wait_state(&fx.app, other_request.id(), State::Succeeded).await;
        vane_server::library::rotate_for_test(&fx.app, 1).await.unwrap();
        let first_request = repo::page(&pool, first.as_uuid(), None).await.unwrap().pop().unwrap();
        assert_eq!(first_request.target().directory_id, "0");
        wait_state(&fx.app, first_request.id(), State::Succeeded).await;
        fx.app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
