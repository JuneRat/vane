//! One-shot database maintenance. No media mounts, master key, scheduler or
//! network providers are initialized by this command.
use std::process::ExitCode;
use vane_core::secret::SecretString;

pub async fn run() -> ExitCode {
    let Ok(url) = std::env::var("VANE_DATABASE_URL") else {
        eprintln!("migration requires VANE_DATABASE_URL and the initialization identity");
        return ExitCode::FAILURE;
    };
    if let (Ok(initializer), Ok(runtime)) = (
        std::env::var("PGPASSWORD"),
        std::env::var("VANE_PG_RUNTIME_PASSWORD"),
    ) && initializer == runtime
    {
        eprintln!("runtime and initialization passwords must be different");
        return ExitCode::FAILURE;
    }
    let existing = std::env::var("VANE_PG_EXISTING_ROLE").ok();
    if existing.is_some() && std::env::var_os("VANE_PG_RUNTIME_PASSWORD").is_some() {
        eprintln!("select either an existing runtime role or automatic provisioning");
        return ExitCode::FAILURE;
    }
    let result = async {
        let pool = vane_db::connect(&url).await?;
        let result = async {
            vane_db::pool::assert_server_capabilities(&pool).await?;
            if let Some(role) = existing {
                vane_db::pool::migrate_external(&pool, &role).await?;
            } else {
                vane_db::migrate(&pool).await?;
                if let Ok(password) = std::env::var("VANE_PG_RUNTIME_PASSWORD") {
                    vane_db::pool::provision_runtime(&pool, &SecretString::new(password)).await?;
                }
            }
            Ok::<_, vane_db::DbError>(())
        }
        .await;
        pool.close().await;
        result
    }
    .await;
    match result {
        Ok(()) => {
            println!("database migrations and requested runtime grants completed");
            ExitCode::SUCCESS
        }
        Err(_) => {
            eprintln!(
                "database migration or runtime provisioning failed; verify initialization credentials, schema history, and runtime role ownership/privileges"
            );
            ExitCode::FAILURE
        }
    }
}
