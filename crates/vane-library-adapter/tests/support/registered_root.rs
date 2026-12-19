//! Disk fixtures go through the same explicit root registration as the API.
pub async fn insert_registered(
    pool: &sqlx::PgPool,
    task: &vane_library::entity::SyncTask,
    source: Option<uuid::Uuid>,
) {
    let identity = vane_library_adapter::RootDir::open(task.local_root().as_str())
        .unwrap()
        .observed_identity()
        .unwrap();
    vane_db::repos::sync_tasks::insert_output_with_identity(
        &mut pool.acquire().await.unwrap(),
        task,
        source,
        identity,
    )
    .await
    .unwrap();
}
