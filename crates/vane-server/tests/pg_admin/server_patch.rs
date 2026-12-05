use super::*;

#[tokio::test]
#[ignore]
async fn concurrent_server_patch_preserves_committed_fields_and_observes_deletion() {
    event_cases::with_event_database(|pool| async move {
        let fx=fixture(&pool).await; let app=&fx.app;
        for scenario in ["rename-disable", "key-route", "delete"] {
            let (status,body)=admin_call(app.clone(),"POST","/api/v1/media-servers",Some(TOKEN),Some(serde_json::json!({
                "name":scenario,"server_kind":"EMBY","upstream_url":"http://media.fixture:8096","api_key":"old-fixture-key","route_host":format!("{scenario}.fixture")
            }))).await;
            assert_eq!(status,201,"{body}");
            let id: uuid::Uuid=body["id"].as_str().unwrap().parse().unwrap();
            let mid=vane_core::ids::MediaServerId::from_uuid(id);
            let revision: i64=sqlx::query_scalar("SELECT revision FROM route_config_state").fetch_one(&pool).await.unwrap();
            let mut first=pool.begin().await.unwrap();
            let pid:i32=sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *first).await.unwrap();
            match scenario {
                "rename-disable"=>{sqlx::query("UPDATE media_servers SET enabled=false WHERE id=$1").bind(id).execute(&mut *first).await.unwrap();},
                "key-route"=>{
                    let encrypted=vane_db::rows::MediaServerRow::seal_api_key(&app.key,mid,&vane_core::secret::SecretString::new("new-fixture-key")).unwrap();
                    sqlx::query("UPDATE media_servers SET api_key_enc=$2 WHERE id=$1").bind(id).bind(encrypted).execute(&mut *first).await.unwrap();
                },
                "delete"=>{sqlx::query("DELETE FROM media_servers WHERE id=$1").bind(id).execute(&mut *first).await.unwrap();},
                _=>unreachable!(),
            }
            let patch=if scenario=="key-route"{serde_json::json!({"route_host":"changed.fixture"})}else{serde_json::json!({"name":format!("renamed-{scenario}")})};
            let second={let app=app.clone();tokio::spawn(async move{admin_call(app,"PATCH",&format!("/api/v1/media-servers/{id}"),Some(TOKEN),Some(patch)).await})};
            assert!(until(||async{sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE $1=ANY(pg_blocking_pids(pid)))").bind(pid).fetch_one(&pool).await.unwrap()},Duration::from_secs(5)).await);
            first.commit().await.unwrap();
            let (status,body)=tokio::time::timeout(Duration::from_secs(5),second).await.unwrap().unwrap();
            let current=media_servers::get(&pool,mid).await.unwrap();
            if scenario=="delete" {
                assert_eq!(status,404,"{body}"); assert!(current.is_none());
            } else {
                assert_eq!(status,200,"{body}");
                let current=current.unwrap().into_domain(&app.key).unwrap();
                if scenario=="rename-disable" {assert!(!current.enabled());assert_eq!(current.name(),"renamed-rename-disable");assert_eq!(body["enabled"],false);} else {
                    assert_eq!(current.api_key().expose(),"new-fixture-key");assert_eq!(current.route_host(),Some("changed.fixture"));
                }
            }
            let after:i64=sqlx::query_scalar("SELECT revision FROM route_config_state").fetch_one(&pool).await.unwrap();
            assert_eq!(after,revision+if scenario=="delete"{1}else{2},"only committed writes advance the revision");
            if scenario!="delete" {assert_eq!(app.proxy.snapshot().config_revision,after as u64);}
        }
        app.shutdown(Duration::from_secs(1)).await;
    }).await;
}
