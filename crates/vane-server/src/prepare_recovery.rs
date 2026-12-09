//! Offline latch arming. Does not start an App, read credentials or touch files.
pub async fn run(restore_id: Option<uuid::Uuid>) -> Result<(), &'static str> {
    let database =
        std::env::var("VANE_DATABASE_URL").map_err(|_| "VANE_DATABASE_URL is required")?;
    let pool = vane_db::connect(&database)
        .await
        .map_err(|_| "cannot connect to restored database")?;
    let result = match restore_id {
        Some(id) => vane_db::repos::recovery::prepare_for_restore(&pool, id).await,
        None => vane_db::repos::recovery::prepare(&pool).await,
    };
    pool.close().await;
    match result {
        Ok(state) => {
            println!(
                "Recovery held: {}. Start core, inspect and settle old work, then use admin recovery review/admit.",
                state.epoch
            );
            Ok(())
        }
        Err(_) => Err(
            "recovery preparation failed; stop every core/all process, verify schema and saved restore identity",
        ),
    }
}
