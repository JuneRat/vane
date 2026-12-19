//! Offline pause latch arming. Does not start an App, read credentials or touch files.
pub async fn run() -> Result<(), &'static str> {
    let database =
        std::env::var("VANE_DATABASE_URL").map_err(|_| "VANE_DATABASE_URL is required")?;
    let pool = vane_db::connect(&database)
        .await
        .map_err(|_| "cannot connect to restored database")?;
    let result = vane_db::repos::recovery::prepare(&pool).await;
    pool.close().await;
    match result {
        Ok(_) => {
            println!(
                "Recovery pause armed. Start Vane, inspect tasks/accounts, then resume background scheduling in the Web console or via `vane admin recovery admit`."
            );
            Ok(())
        }
        Err(_) => Err(
            "recovery preparation failed; stop every core/all process and verify the database schema",
        ),
    }
}
