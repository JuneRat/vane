//! Recovery-only entry point. Opening a pool does not migrate or bootstrap the app.

use std::{env, path::PathBuf};
use vane_core::crypto::load_existing_master_key;
use vane_db::repos::{accounts, media_servers};

pub(super) async fn run() -> Result<(), &'static str> {
    let database = env::var("VANE_DATABASE_URL").map_err(|_| "VANE_DATABASE_URL is required")?;
    let data_dir = PathBuf::from(env::var_os("VANE_DATA_DIR").ok_or("VANE_DATA_DIR is required")?);
    let spec = env::var("VANE_MASTER_KEY").unwrap_or_default();
    let key = load_existing_master_key(Some(&spec), &data_dir)
        .map_err(|_| "cannot read recovery key material")?;
    let pool = vane_db::connect(&database)
        .await
        .map_err(|_| "cannot connect to the restored database")?;
    let accounts = accounts::list(&pool)
        .await
        .map_err(|_| "cannot read accounts")?;
    let servers = media_servers::list(&pool)
        .await
        .map_err(|_| "cannot read media servers")?;
    let counts = (accounts.len(), servers.len());
    if counts == (0, 0) {
        return Err("no stored credentials available to verify the key");
    }
    for account in accounts {
        account
            .into_domain(&key)
            .map_err(|_| "account credential or record is invalid")?;
    }
    for server in servers {
        server
            .into_domain(&key)
            .map_err(|_| "media server credential or record is invalid")?;
    }
    println!(
        "Credentials verified: {} accounts, {} media servers",
        counts.0, counts.1
    );
    Ok(())
}
