//! Exercise the deployed SQLx PGPASSWORD path in child processes so tests do
//! not mutate shared process environment. Only an isolated test database is used.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use sqlx::ConnectOptions;

#[tokio::test]
#[ignore]
async fn raw_password_environment_connects_without_uri_interpolation() {
    let Ok(database_url) = std::env::var("VANE_TEST_DATABASE_URL") else {
        return;
    };
    let admin = vane_db::connect(&database_url).await.unwrap();
    let user = format!("vane_password_{}", uuid::Uuid::now_v7().simple());
    let password = "synthetic:#/?%@+$'\\ space";
    // Identifier is generated hex; quote the synthetic literal independently.
    sqlx::query(&format!(
        "CREATE ROLE {user} LOGIN PASSWORD '{}'",
        password.replace('\'', "''")
    ))
    .execute(&admin)
    .await
    .unwrap();
    let mut url = admin.connect_options().to_url_lossy();
    url.set_username(&user).unwrap();
    url.set_password(None).unwrap();
    let executable = std::env::current_exe().unwrap();
    let outcomes: Vec<_> = [
        (password, false),
        ("wrong synthetic password", true),
        (password, false),
    ]
    .into_iter()
    .map(|(secret, should_fail)| {
        std::process::Command::new(&executable)
            .args(["--ignored", "--exact", "password_environment_child"])
            .env(
                "VANE_PASSWORD_TEST_CHILD",
                if should_fail { "reject" } else { "connect" },
            )
            .env("VANE_TEST_DATABASE_URL", url.as_str())
            .env("VANE_PASSWORD_TEST_USER", &user)
            .env("PGPASSWORD", secret)
            .output()
    })
    .collect();
    sqlx::query(&format!("DROP ROLE {user}"))
        .execute(&admin)
        .await
        .unwrap();
    for outcome in outcomes {
        let output = outcome.unwrap();
        assert!(
            output.status.success(),
            "isolated SQLx password child failed"
        );
        for bytes in [&output.stdout, &output.stderr] {
            assert!(!String::from_utf8_lossy(bytes).contains(password));
        }
    }
}

#[tokio::test]
#[ignore]
async fn password_environment_child() {
    let Ok(mode) = std::env::var("VANE_PASSWORD_TEST_CHILD") else {
        return;
    };
    let url = std::env::var("VANE_TEST_DATABASE_URL").unwrap();
    let result = vane_db::connect(&url).await;
    if mode == "reject" {
        assert!(
            result.is_err(),
            "negative control must reject the wrong password"
        );
    } else {
        let pool = result.unwrap();
        let user: String = sqlx::query_scalar("SELECT current_user")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(user, std::env::var("VANE_PASSWORD_TEST_USER").unwrap());
        pool.close().await;
    }
}
