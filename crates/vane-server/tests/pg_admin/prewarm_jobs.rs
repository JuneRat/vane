use super::*;
use vane_core::enums::QuotaClass;
use vane_jobs::WorkSource;

#[tokio::test]
#[ignore]
async fn prewarm_jobs_preserve_disabled_targets_and_defer_cooling_accounts() {
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await;
        let (base,_)=setup(&fx).await;
        let inactive=MockServer::start().await;
        bind(&fx.app,base,&inactive,"JELLYFIN").await;
        let disabled=media_servers::bindings_for_task(&pool,base).await.unwrap()[0].media_server_id;
        let mut tasks=Vec::new();
        for i in 0..18 {
            let task=TaskId::generate();
            sqlx::query("INSERT INTO sync_tasks(id,name,account_id,remote_root_id,remote_root_path,local_root) SELECT $1,$2,account_id,$3,'/',$4 FROM sync_tasks WHERE id=$5")
                .bind(task.as_uuid()).bind(format!("prewarm-inactive-{task}")).bind((9500+i).to_string()).bind(format!("{}/inactive-{i}",fx.root())).bind(base.as_uuid()).execute(&pool).await.unwrap();
            prewarm::configure(&pool,task,&vane_media::prewarm::PrewarmPolicy::default(),true,None).await.unwrap();
            let file=uuid::Uuid::now_v7();
            sqlx::query("INSERT INTO media_files(id,task_id,account_id,driver_kind,file_id,play_key,file_category,remote_rel_path,local_rel_path,size_bytes,status,row_version,last_seen_at) SELECT $1,$2,account_id,driver_kind,file_id,play_key,file_category,remote_rel_path,local_rel_path,size_bytes,status,row_version,last_seen_at FROM media_files WHERE task_id=$3 AND file_category='VIDEO' LIMIT 1")
                .bind(file).bind(task.as_uuid()).bind(base.as_uuid()).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO prewarm_targets(task_id,media_file_id,media_server_id,ready_at,created_at) VALUES ($1,$2,$3,NOW()-interval '1 hour',NOW()-interval '2 hours')")
                .bind(task.as_uuid()).bind(file).bind(disabled).execute(&pool).await.unwrap();
            tasks.push((task,file));
        }
        sqlx::query("UPDATE media_servers SET enabled=FALSE WHERE id=$1").bind(disabled).execute(&pool).await.unwrap();
        let store=vane_db::PgPrewarmStore::new(pool.clone(),fx.app.key.clone());
        assert!(store.candidates(16,&[]).await.unwrap().is_empty());
        assert!(store.mode(&store.load(tasks[0].0).await.unwrap().unwrap()).await.unwrap().is_none());
        assert!(store.next_target(tasks[0].0).await.unwrap().is_none());
        assert_eq!(prewarm::target_count(&pool,tasks[0].0).await.unwrap(),1);
        let active=MockServer::start().await;
        let (task,file)=tasks[17];
        bind(&fx.app,task,&active,"JELLYFIN").await;
        prewarm::enqueue_new(&pool,task,file).await.unwrap();
        sqlx::query("UPDATE prewarm_targets SET ready_at=NOW()-interval '1 minute' WHERE task_id=$1 AND media_server_id<>$2")
            .bind(task.as_uuid()).bind(disabled).execute(&pool).await.unwrap();
        assert_eq!(store.candidates(16,&[]).await.unwrap(),vec![task],"disabled front keys cannot hide eligible work beyond the limit");
        let target=store.next_target(task).await.unwrap().unwrap();
        assert_ne!(target.server().as_uuid(),disabled,"an older disabled target cannot hide another instance of the same task");
        assert_eq!(prewarm::target_count(&pool,task).await.unwrap(),2);
        let account=sync_tasks::get(&pool,task).await.unwrap().unwrap().account_id();
        fx.app.governor.try_acquire(account,vane_library_adapter::Channel::Downurl,QuotaClass::Playback).unwrap();
        worker::targeted_step(&fx.app,task).await.unwrap();
        let run=store.load(task).await.unwrap().unwrap();
        assert!(store.mode(&run).await.unwrap().is_none(),"resource waiting establishes durable pacing before selection");
        assert!(prewarm::get(&pool,task).await.unwrap().unwrap().auto_next_at.unwrap()>time::OffsetDateTime::now_utc());
        assert_eq!(prewarm::target_count(&pool,task).await.unwrap(),2);
        let attempts:Vec<i32>=sqlx::query_scalar("SELECT attempts FROM prewarm_targets WHERE task_id=$1")
            .bind(task.as_uuid()).fetch_all(&pool).await.unwrap();
        assert_eq!(attempts,vec![0,0],"resource waiting does not consume failure attempts");
        assert!(active.received_requests().await.unwrap().is_empty());
        // A refresh wait must not move a disabled instance's deadline.
        sqlx::query("UPDATE prewarm_targets SET ready_at=NULL,next_attempt_at=NOW()-interval '1 hour' WHERE task_id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert!(store.defer_refresh(&run).await.unwrap());
        let disabled_due:bool=sqlx::query_scalar("SELECT next_attempt_at<NOW() FROM prewarm_targets WHERE task_id=$1 AND media_server_id=$2")
            .bind(task.as_uuid()).bind(disabled).fetch_one(&pool).await.unwrap();
        assert!(disabled_due);
        assert_eq!(prewarm::target_count(&pool,task).await.unwrap(),2);
        sqlx::query("UPDATE media_servers SET enabled=TRUE WHERE id=$1").bind(disabled).execute(&pool).await.unwrap();
        assert_eq!(store.candidates(16,&[]).await.unwrap().len(),16);
        assert!(store.next_target(tasks[0].0).await.unwrap().is_some(),"retained intent becomes eligible when the instance returns");
        assert!(inactive.received_requests().await.unwrap().is_empty());
        for (task,_) in tasks {sync_tasks::delete(&pool,task).await.unwrap();}
        sync_tasks::delete(&pool,base).await.unwrap();
    }).await;
}

#[tokio::test]
#[ignore]
async fn prewarm_jobs_progress_other_tasks_recheck_pending_and_restore_cancelled_probe() {
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await;
        let (base,uri)=setup(&fx).await;
        let app=&fx.app;
        let up=MockServer::start().await;
        bind(app,base,&up,"JELLYFIN").await;
        let (code,body)=admin_call(app.clone(),"PUT",&uri,Some(TOKEN),Some(json!({"enabled":true,"max_items":1,"interval_secs":10}))).await;
        assert_eq!(code,200,"{body}");
        let server=media_servers::bindings_for_task(&pool,base).await.unwrap()[0].media_server_id;
        let ready=Arc::new(AtomicBool::new(false));
        let flag=ready.clone(); let root=fx.root();
        Mock::given(method("GET")).and(path("/Items")).respond_with(move |_:&wiremock::Request| {
            ResponseTemplate::new(200).set_body_json(json!({"Items":[item(&root,flag.load(Ordering::SeqCst))]}))
        }).mount(&up).await;
        let flag=ready.clone();
        Mock::given(method("POST")).and(path("/Items/item1/PlaybackInfo")).respond_with(move |_:&wiremock::Request| {
            flag.store(true,Ordering::SeqCst);
            ResponseTemplate::new(200).set_body_json(json!({})).set_delay(Duration::from_secs(10))
        }).expect(1).mount(&up).await;
        sqlx::query("UPDATE task_prewarm SET next_run_at=NOW()-interval '1 hour',state=$2 WHERE task_id=$1")
            .bind(base.as_uuid()).bind(json!({"status":"RUNNING","server_id":server,"offset":2,"started_at":time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap()})).execute(&pool).await.unwrap();
        let mut tasks=Vec::new(); let mut mocks=Vec::new();
        for i in 0..3 {
            let task=TaskId::generate();
            sqlx::query("INSERT INTO sync_tasks(id,name,account_id,remote_root_id,remote_root_path,local_root) SELECT $1,$2,account_id,$3,'/',$4 FROM sync_tasks WHERE id=$5")
                .bind(task.as_uuid()).bind(format!("prewarm-jobs-{task}")).bind((9000+i).to_string()).bind(format!("{}/jobs-{i}",fx.root())).bind(base.as_uuid()).execute(&pool).await.unwrap();
            let mock=MockServer::start().await;
            bind(app,task,&mock,"JELLYFIN").await;
            Mock::given(method("GET")).and(path("/Items")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items":[]})))
                .expect(if i==2 {0} else {1}).mount(&mock).await;
            prewarm::configure(&pool,task,&vane_media::prewarm::PrewarmPolicy::new(true,"0 0 18 * * *".into(),10,1).unwrap(),false,
                Some(time::OffsetDateTime::now_utc()-time::Duration::minutes(30-i))).await.unwrap();
            tasks.push(task); mocks.push(mock);
        }
        let source=worker::dispatcher(app).unwrap();
        source.tick(16).await.unwrap();
        assert!(until(|| async {ready.load(Ordering::SeqCst) && source.counts()==(1,2) && app.locks.snapshots()[0].admitted==1 && prewarm::get(&pool,tasks[0]).await.unwrap().unwrap().state["status"]=="COMPLETED"},Duration::from_secs(3)).await);
        assert_eq!(source.counts(),(1,2),"slow probe keeps one slot; pending keys retain no sessions");
        assert_eq!(app.locks.snapshots()[0].admitted,1);
        source.tick(16).await.unwrap();
        assert!(until(|| async {source.counts()==(1,1) && prewarm::get(&pool,tasks[1]).await.unwrap().unwrap().state["status"]=="COMPLETED"},Duration::from_secs(3)).await);
        assert_eq!(source.counts(),(1,1));
        let (code,body)=admin_call(app.clone(),"PATCH",&format!("/api/v1/sync-tasks/{}",tasks[2]),Some(TOKEN),Some(json!({"enabled":false}))).await;
        assert_eq!(code,200,"{body}");
        source.tick(16).await.unwrap();
        assert!(until(|| async {source.counts()==(1,0)},Duration::from_secs(3)).await);
        assert!(mocks[2].received_requests().await.unwrap().is_empty());
        let before=prewarm::get(&pool,base).await.unwrap().unwrap();
        assert_eq!(before.state["status"],"RUNNING");
        assert_eq!(before.state["offset"],2);
        assert!(before.next_run_at.unwrap()>time::OffsetDateTime::now_utc()+time::Duration::seconds(50));
        source.shutdown().await;
        assert_eq!(source.counts(),(0,0));
        assert!(until(|| async {app.locks.snapshots()[0].admitted==0},Duration::from_secs(3)).await);
        let lock=app.locks.try_acquire(LockDomain::Prewarm,base.as_uuid()).await.unwrap().unwrap();
        lock.unlock().await.unwrap();
        // Restart cannot bypass the saved deadline. Discovery then observes
        // the already-completed remote effect without resending PlaybackInfo.
        let restored=worker::dispatcher(app).unwrap();
        restored.tick(16).await.unwrap();
        assert_eq!(restored.counts(),(0,0));
        assert_eq!(up.received_requests().await.unwrap().len(),2);
        due(&pool,base).await;
        restored.tick(16).await.unwrap();
        assert!(until(|| async {prewarm::get(&pool,base).await.unwrap().unwrap().state["status"]=="PARTIAL"},Duration::from_secs(3)).await);
        restored.shutdown().await;
        let requests=up.received_requests().await.unwrap();
        assert_eq!(requests.iter().filter(|r|r.method=="POST").count(),1);
        assert_eq!(requests.iter().filter(|r|r.method=="GET").count(),2);
        assert_eq!(prewarm::get(&pool,base).await.unwrap().unwrap().state["offset"],3);
        for task in tasks { sync_tasks::delete(&pool,task).await.unwrap(); }
        sync_tasks::delete(&pool,base).await.unwrap();
    }).await;
}

#[tokio::test]
#[ignore]
async fn prewarm_service_rejects_probe_when_checkpoint_storage_fails() {
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await;
        let (task,uri)=setup(&fx).await;
        let up=MockServer::start().await;
        bind(&fx.app,task,&up,"JELLYFIN").await;
        settings(&fx.app,&uri,100).await;
        let root=fx.root();
        Mock::given(method("GET")).and(path("/Items")).respond_with(ResponseTemplate::new(200).set_body_json(json!({"Items":[item(&root,false)]}))).expect(1).mount(&up).await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(200)).expect(0).mount(&up).await;
        sqlx::query("CREATE FUNCTION reject_probe_checkpoint() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.state->>'message'='正在探测音视频轨' THEN RAISE EXCEPTION 'injected checkpoint failure'; END IF; RETURN NEW; END $$")
            .execute(&pool).await.unwrap();
        sqlx::query("CREATE TRIGGER reject_probe_checkpoint BEFORE UPDATE ON task_prewarm FOR EACH ROW EXECUTE FUNCTION reject_probe_checkpoint()")
            .execute(&pool).await.unwrap();
        due(&pool,task).await;
        worker::step(&fx.app,task).await.unwrap();
        let record=prewarm::get(&pool,task).await.unwrap().unwrap();
        assert_eq!(record.state["status"],"WAITING");
        assert_eq!(record.state["retries"],1);
        assert!(record.next_run_at.unwrap()>time::OffsetDateTime::now_utc()+time::Duration::seconds(290));
        assert_eq!(up.received_requests().await.unwrap().len(),1);
        sqlx::query("DROP TRIGGER reject_probe_checkpoint ON task_prewarm").execute(&pool).await.unwrap();
        sync_tasks::delete(&pool,task).await.unwrap();
    }).await;
}
