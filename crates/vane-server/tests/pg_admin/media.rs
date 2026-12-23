use super::*;
use vane_core::{entity::UpstreamUrl, secret::SecretString};
use vane_media::{MediaServer, ServerKind, refresh::MediaRegistry};

#[path = "media_refresh.rs"]
mod refresh_cases;

pub(super) async fn dispatch_refresh(app: &Arc<vane_server::App>, task: TaskId) {
    let mut tx = app.pool.begin().await.unwrap();
    vane_db::repos::media_refresh::enqueue_on(&mut tx, task, uuid::Uuid::now_v7())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    sqlx::query(
        "UPDATE media_refresh_intents SET due_at=NOW()-interval '1 second' WHERE task_id=$1",
    )
    .bind(task.as_uuid())
    .execute(&app.pool)
    .await
    .unwrap();
    let ids: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM media_refresh_intents WHERE task_id=$1")
            .bind(task.as_uuid())
            .fetch_all(&app.pool)
            .await
            .unwrap();
    for id in ids {
        vane_server::media::step(app, vane_media::refresh::work::RefreshId::new(id).unwrap())
            .await
            .unwrap();
    }
    assert!(until(|| async {
        sqlx::query_scalar::<_,bool>("SELECT NOT EXISTS(SELECT 1 FROM media_refresh_intents WHERE task_id=$1 AND generation IS DISTINCT FROM settled_generation)")
            .bind(task.as_uuid()).fetch_one(&app.pool).await.unwrap()
    },Duration::from_secs(5)).await);
}

#[tokio::test]
#[ignore]
async fn media_registry_pages_past_disabled_bindings_and_rechecks_current_configuration() {
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await;
        let account=create_account(&fx.app,&format!("media-{}",fx.tag)).await;
        let (task,_)=create_task(&fx.app,account,format!("{}/lib",fx.root()),None).await;
        let mut servers=Vec::new();
        for i in 0..205 {
            let server=MediaServer::register(&format!("server-{i}"),ServerKind::Emby,
                UpstreamUrl::new("http://offline.invalid").unwrap(),SecretString::new("media-secret"),
                Some(&format!("media-{i}.test")),None,vec![]).unwrap();
            media_servers::insert(&pool,&server,&fx.app.key).await.unwrap();
            servers.push(server);
        }
        servers.sort_by_key(|server|server.id().as_uuid());
        let bindings:Vec<_>=servers.iter().map(|server|(server.id(),Some("42"))).collect();
        media_servers::set_task_bindings(&pool,task,&bindings).await.unwrap();
        for server in &servers[..100] {
            sqlx::query("UPDATE media_servers SET enabled=FALSE WHERE id=$1").bind(server.id().as_uuid()).execute(&pool).await.unwrap();
        }
        let registry=vane_db::PgMediaRegistry::new(pool.clone(),fx.app.key.clone());
        let first=registry.bindings(task,None).await.unwrap();
        assert!(first.items().is_empty());
        assert_eq!(first.next(),Some(servers[99].id()));
        let second=registry.bindings(task,first.next()).await.unwrap();
        assert_eq!(second.items().len(),100);
        assert_eq!(second.next(),Some(servers[199].id()));
        let last=registry.bindings(task,second.next()).await.unwrap();
        assert_eq!(last.items().len(),5);
        assert_eq!(last.next(),None);
        let binding=&second.items()[0];
        assert_eq!(binding.server(),&servers[100]);
        assert!(registry.current(task,binding).await.unwrap());
        sqlx::query("UPDATE task_media_servers SET library_id='other' WHERE task_id=$1 AND media_server_id=$2")
            .bind(task.as_uuid()).bind(binding.server().id().as_uuid()).execute(&pool).await.unwrap();
        assert!(!registry.current(task,binding).await.unwrap());
        sqlx::query("UPDATE task_media_servers SET library_id='42' WHERE task_id=$1 AND media_server_id=$2")
            .bind(task.as_uuid()).bind(binding.server().id().as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("UPDATE media_servers SET name='changed' WHERE id=$1")
            .bind(binding.server().id().as_uuid()).execute(&pool).await.unwrap();
        assert!(!registry.current(task,binding).await.unwrap());
        sqlx::query("UPDATE sync_tasks SET enabled=FALSE WHERE id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        assert!(registry.bindings(task,None).await.unwrap().items().is_empty());
        sqlx::query("UPDATE sync_tasks SET enabled=TRUE WHERE id=$1")
            .bind(task.as_uuid()).execute(&pool).await.unwrap();
        delete_fixture_row(&pool,task).await.unwrap();
        assert!(!registry.current(task,binding).await.unwrap());
        assert!(registry.bindings(task,None).await.unwrap().items().is_empty());
    }).await;
}
