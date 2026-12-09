//! Restricted runtime login, one-shot migration command, and old-schema upgrade.
#![allow(clippy::unwrap_used, clippy::expect_used)]
mod common;
use common::*;
use sqlx::{ConnectOptions, migrate::Migrate};
use std::{
    io::Write,
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use vane_cloud::account::Account;
use vane_core::{crypto::MasterKey, enums::DriverKind};
use vane_db::{
    pool::{MIGRATOR, connect, migrate},
    repos::accounts,
};

const PASSWORD: &str = "runtime-fixture:#/?%@+$'\\ space";

fn migrate_cli(url: &str, admin_password: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_vane"))
        .arg("migrate")
        .env_clear()
        .env("VANE_DATABASE_URL", url)
        .env("PGPASSWORD", admin_password)
        .env("VANE_PG_RUNTIME_PASSWORD", PASSWORD)
        .output()
        .unwrap()
}

#[tokio::test]
#[ignore = "requires an isolated PostgreSQL container with password authentication"]
async fn runtime_identity_migrates_new_and_old_databases_without_superuser_access() {
    let (Ok(url), Ok(container), Ok(password)) = (
        std::env::var("VANE_TEST_DATABASE_URL"),
        std::env::var("VANE_TEST_ROLE_CONTAINER"),
        std::env::var("PGPASSWORD"),
    ) else {
        eprintln!("set isolated database URL, role container, and synthetic admin PGPASSWORD");
        return;
    };
    let admin = connect(&url).await.unwrap();
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname='vane_runtime')"
        )
        .fetch_one(&admin)
        .await
        .unwrap(),
        "dedicated clean test cluster required"
    );
    let mut cleanup = Vec::new();
    let mut cases = Vec::new();
    for old in [false, true] {
        let name = format!("vane_roles_{}", uuid::Uuid::now_v7().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await
            .unwrap();
        cleanup.push(name.clone());
        cases.push((name, old));
    }
    let options = admin.connect_options().as_ref().clone();
    let result = tokio::spawn(async move {
        for (name, old) in cases {
            check_database(name, old, &options, &password, &container).await;
        }
    })
    .await;
    for name in cleanup {
        sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
            .execute(&admin)
            .await
            .unwrap();
    }
    sqlx::query("DROP ROLE IF EXISTS vane_runtime")
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error.into_panic());
    }
}

async fn check_database(
    name: String,
    old: bool,
    options: &sqlx::postgres::PgConnectOptions,
    password: &str,
    container: &str,
) {
    let pool = sqlx::PgPool::connect_with(options.clone().database(&name))
        .await
        .unwrap();

    let key = Arc::new(MasterKey::from_high_entropy([7; 32]));

    let saved = Account::register(
        "preserved",
        DriverKind::Open115,
        creds("ACCESS", "REFRESH", 3600),
    )
    .unwrap();

    if old {
        let mut connection = pool.acquire().await.unwrap();
        connection.ensure_migrations_table().await.unwrap();

        let migrations: Vec<_> = MIGRATOR.iter().collect();

        for migration in &migrations[..migrations.len() - 1] {
            connection.apply(migration).await.unwrap();
        }
        drop(connection);
        accounts::insert(&pool, &saved, &key).await.unwrap();
    }
    let admin_url = format!(
        "postgres://postgres@127.0.0.1:{}/{name}",
        options.get_port()
    );

    if !old {
        sqlx::query("CREATE ROLE vane_runtime LOGIN SUPERUSER")
            .execute(&pool)
            .await
            .unwrap();
        assert!(!migrate_cli(&admin_url, password).status.success());
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT rolsuper FROM pg_roles WHERE rolname='vane_runtime'"
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        );
        sqlx::query("DROP ROLE vane_runtime")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE ROLE vane_runtime LOGIN")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("GRANT CREATE ON SCHEMA public TO vane_runtime")
            .execute(&pool)
            .await
            .unwrap();
        assert!(!migrate_cli(&admin_url, password).status.success());
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT has_schema_privilege('vane_runtime','public','CREATE')"
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        );
        sqlx::query("REVOKE CREATE ON SCHEMA public FROM vane_runtime")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DROP ROLE vane_runtime")
            .execute(&pool)
            .await
            .unwrap();
        // Equal passwords are refused before attempting a connection.
        let equal = migrate_cli(&admin_url, PASSWORD);
        assert!(!equal.status.success());
        assert!(String::from_utf8_lossy(&equal.stderr).contains("must be different"));
    }
    let output = migrate_cli(&admin_url, password);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    for stream in [&output.stdout, &output.stderr] {
        assert!(
            !stream
                .windows(PASSWORD.len())
                .any(|w| w == PASSWORD.as_bytes())
        );
    }
    let runtime_options = options
        .clone()
        .database(&name)
        .username("vane_runtime")
        .password(PASSWORD);

    assert!(
        sqlx::PgPool::connect_with(runtime_options.clone().password("wrong-fixture-password"))
            .await
            .is_err()
    );

    let runtime = sqlx::PgPool::connect_with(runtime_options).await.unwrap();

    let flags: (bool, bool, bool, bool, bool) = sqlx::query_as(
        "SELECT rolsuper,rolcreatedb,rolcreaterole,rolreplication,rolbypassrls FROM pg_roles WHERE rolname=current_user",
    ).fetch_one(&runtime).await.unwrap();
    assert_eq!(flags, (false, false, false, false, false));

    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT has_schema_privilege(current_user,'public','CREATE')"
        )
        .fetch_one(&runtime)
        .await
        .unwrap()
    );

    for forbidden in [
        "CREATE TABLE public.forbidden(id int)",
        "ALTER TABLE accounts ADD COLUMN forbidden int",
        "UPDATE _sqlx_migrations SET success=false WHERE false",
        "SELECT pg_read_file('/etc/passwd')",
    ] {
        assert!(
            sqlx::query(forbidden).execute(&runtime).await.is_err(),
            "runtime was allowed: {forbidden}"
        );
    }
    migrate(&runtime).await.unwrap();
    check_history(&runtime, &pool).await;

    if !old {
        accounts::insert(&runtime, &saved, &key).await.unwrap();
    }
    assert_eq!(
        accounts::get(&runtime, saved.id())
            .await
            .unwrap()
            .unwrap()
            .name,
        "preserved"
    );

    sqlx::query("UPDATE accounts SET name='runtime-updated' WHERE id=$1")
        .bind(saved.id().as_uuid())
        .execute(&runtime)
        .await
        .unwrap();

    let locks = vane_db::PgLockManager::new(&runtime);

    let guard = locks
        .try_acquire(
            vane_db::LockDomain::AccountTokenRefresh,
            saved.id().as_uuid(),
        )
        .await
        .unwrap()
        .unwrap();
    guard.unlock().await.unwrap();
    locks.close().await;

    let resource_version = uuid::Uuid::now_v7();
    let resource_value = r#"{"auth_qps":0.5,"organizer_unfinished":7}"#.to_owned();
    let revision_before: i64 =
        sqlx::query_scalar("SELECT revision FROM route_config_state WHERE singleton=TRUE")
            .fetch_one(&runtime)
            .await
            .unwrap();
    assert!(
        vane_db::repos::settings::set_policy(
            &runtime,
            vane_core::operator::PolicyKind::Resources,
            None,
            Some((resource_version, resource_value)),
        )
        .await
        .unwrap()
    );
    let revision_after: i64 =
        sqlx::query_scalar("SELECT revision FROM route_config_state WHERE singleton=TRUE")
            .fetch_one(&runtime)
            .await
            .unwrap();
    assert!(revision_after > revision_before);

    let root = tempfile::tempdir().unwrap();

    let env = test_env(
        root.path(),
        runtime.connect_options().to_url_lossy().as_str(),
    );

    env.set("VANE_MASTER_KEY", &format!("hex:{}", "07".repeat(32)));

    let mock = wiremock::MockServer::start().await;

    let driver = Arc::new(
        vane_drivers::open115::Open115Driver::with_bases(
            vane_drivers::open115::Open115Bases::all(&mock.uri()),
            1000,
        )
        .unwrap(),
    );

    let app = bootstrap_app(env, driver, MockDriver::shared()).await;

    assert_eq!(app.pool.connect_options().get_username(), "vane_runtime");
    assert_eq!(app.cfg().resources.params().auth_qps, 0.5);
    assert_eq!(app.cfg().resources.params().organizer_unfinished, 7);

    app.governor
        .on_rate_limited(saved.id(), vane_sync::Domain::Playback);

    app.shutdown(Duration::from_secs(2)).await;
    drop(app);

    // The restricted login can persist a manual request and its exact run;
    // a real dump/restore must preserve the mode, root identity and override.
    use vane_db::repos::{library_requests, sync_runs, sync_tasks};
    use vane_library::{ManualMode, ManualOptions, ManualStore, Store, Target};
    let task = vane_library::entity::SyncTask::create(
        "manual-restore",
        saved.id(),
        vane_core::ids::FileId::new("0").unwrap(),
        "/",
        root.path().join("library").to_str().unwrap(),
        &[],
        240,
    )
    .unwrap();
    sync_tasks::insert(&runtime, &task).await.unwrap();
    let (binding, _) = library_requests::binding(&runtime, task.id().as_uuid(), "a".repeat(64))
        .await
        .unwrap();
    let manual_options = ManualOptions {
        mode: ManualMode::Full,
        force: true,
    };
    let request = library_requests::PgStore(runtime.clone())
        .accept_manual(
            "restore-manual",
            &Target {
                binding,
                relative_path: String::new(),
                directory_id: "0".into(),
            },
            manual_options,
        )
        .await
        .unwrap();
    let run = sync_runs::start_scan_request(&runtime, &request, &serde_json::json!({"target":""}))
        .await
        .unwrap();
    library_requests::bind_run(&runtime, &request)
        .await
        .unwrap();
    use vane_library::schedule::Store as CronStore;
    sqlx::query("UPDATE sync_tasks SET incremental_cron_expr='* * * * * *' WHERE id=$1")
        .bind(task.id().as_uuid())
        .execute(&runtime)
        .await
        .unwrap();
    let store = library_requests::PgStore(runtime.clone());
    store
        .poll(task.id().as_uuid(), &"a".repeat(64), 1_800_000_000)
        .await
        .unwrap();
    let cron = store
        .poll(task.id().as_uuid(), &"a".repeat(64), 1_800_000_010)
        .await
        .unwrap()
        .unwrap();
    let cron_run =
        sync_runs::start_scan_request(&runtime, &cron, &serde_json::json!({"next_offset":0}))
            .await
            .unwrap();
    library_requests::bind_run(&runtime, &cron).await.unwrap();
    use vane_db::repos::events;
    use vane_library::events::{Batch, Member, Store as EventStore};
    events::save_cookie(
        &runtime,
        saved.id(),
        &key.seal(
            b"UID=42_A1; CID=c; SEID=s; KID=k",
            &vane_core::crypto::RowAad::EventCookie(saved.id()),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    events::commit_snapshot(
        &runtime,
        saved.id(),
        1,
        &serde_json::json!([]),
        &[(
            "101".into(),
            serde_json::json!({"file_id":"101","parent_id":"0","is_dir":false}),
        )],
    )
    .await
    .unwrap();
    let job = events::jobs(&runtime, task.id()).await.unwrap().remove(0);
    let batch = Batch::new(
        1,
        vec![
            Member::new(
                job.id,
                job.generation,
                job.file_id,
                "0".into(),
                false,
                false,
                false,
            )
            .unwrap(),
        ],
    )
    .unwrap();
    let event = store
        .accept_events(&cron.target().binding, &batch)
        .await
        .unwrap();
    let event_run = sync_runs::start_event_request(&runtime, &event)
        .await
        .unwrap();
    library_requests::bind_run(&runtime, &event).await.unwrap();
    assert_eq!(library_requests::verify_restore(&runtime).await.unwrap(), 3);

    let quota = accounts::quota_state(&runtime, saved.id())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(quota.window_snapshot["breakers"]["playback"]["factor"], 0.5);

    // The maintenance identity backs up and restores the actual DB;
    // re-provision afterwards, then the runtime login still reads it.
    let dump = Command::new("docker")
        .args([
            "exec", container, "pg_dump", "-U", "postgres", "-Fc", "-d", &name,
        ])
        .stderr(Stdio::null())
        .output()
        .unwrap();
    assert!(dump.status.success());

    runtime.close().await;
    pool.close().await;

    let mut restore = Command::new("docker")
        .args([
            "exec",
            "-i",
            container,
            "pg_restore",
            "--clean",
            "--if-exists",
            "--single-transaction",
            "--no-owner",
            "--no-acl",
            "-U",
            "postgres",
            "-d",
            &name,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    restore
        .stdin
        .take()
        .unwrap()
        .write_all(&dump.stdout)
        .unwrap();
    assert!(restore.wait().unwrap().success());

    assert!(migrate_cli(&admin_url, password).status.success());

    let runtime = sqlx::PgPool::connect_with(
        options
            .clone()
            .database(&name)
            .username("vane_runtime")
            .password(PASSWORD),
    )
    .await
    .unwrap();

    migrate(&runtime).await.unwrap();
    let store = library_requests::PgStore(runtime.clone());
    let restored_request = store.get(request.id()).await.unwrap().unwrap();
    assert_eq!(restored_request.manual(), Some(manual_options));
    assert_eq!(restored_request.target(), request.target());
    assert_eq!(
        store
            .find_manual(task.id().as_uuid(), "restore-manual")
            .await
            .unwrap()
            .unwrap()
            .id(),
        request.id()
    );
    assert_eq!(
        sync_runs::get(&runtime, run.id)
            .await
            .unwrap()
            .unwrap()
            .mode,
        "FULL"
    );
    let restored_event = store.get(event.id()).await.unwrap().unwrap();
    assert_eq!(restored_event.events(), event.events());
    assert_eq!(
        sync_runs::get(&runtime, event_run.id)
            .await
            .unwrap()
            .unwrap()
            .bfs_checkpoint,
        Some(batch.checkpoint())
    );
    assert_eq!(
        events::job(&runtime, task.id(), job.id)
            .await
            .unwrap()
            .unwrap()
            .last_run_id,
        Some(event.id())
    );
    sqlx::query("UPDATE library_requests SET event_batch=jsonb_set(event_batch,'{source_generation}','0') WHERE id=$1").bind(event.id()).execute(&runtime).await.unwrap();
    assert!(library_requests::verify_restore(&runtime).await.is_err());
    sqlx::query("UPDATE library_requests SET event_batch=$2 WHERE id=$1")
        .bind(event.id())
        .bind(serde_json::to_value(&batch).unwrap())
        .execute(&runtime)
        .await
        .unwrap();
    let restored_cron = store.get(cron.id()).await.unwrap().unwrap();
    assert_eq!(restored_cron.cron(), cron.cron());
    assert_eq!(restored_cron.target(), cron.target());
    assert_eq!(
        sync_runs::get(&runtime, cron_run.id)
            .await
            .unwrap()
            .unwrap()
            .mode,
        "INCREMENTAL"
    );
    assert!(
        store
            .poll(task.id().as_uuid(), &"a".repeat(64), 1_800_000_020)
            .await
            .unwrap()
            .is_none()
    );
    let due: i64 = sqlx::query_scalar("SELECT next_due FROM library_cron_cursors WHERE task_id=$1")
        .bind(task.id().as_uuid())
        .fetch_one(&runtime)
        .await
        .unwrap();
    assert_eq!(due, 1_800_000_011);
    assert_eq!(library_requests::verify_restore(&runtime).await.unwrap(), 3);
    sqlx::query("UPDATE library_cron_cursors SET next_due=next_due+1 WHERE task_id=$1")
        .bind(task.id().as_uuid())
        .execute(&runtime)
        .await
        .unwrap();
    assert!(library_requests::verify_restore(&runtime).await.is_err());
    sqlx::query("UPDATE library_cron_cursors SET next_due=$2 WHERE task_id=$1")
        .bind(task.id().as_uuid())
        .bind(due)
        .execute(&runtime)
        .await
        .unwrap();
    sqlx::query("UPDATE library_requests SET cron_trigger=jsonb_set(cron_trigger,'{due_at}','0') WHERE id=$1").bind(cron.id()).execute(&runtime).await.unwrap();
    assert!(library_requests::verify_restore(&runtime).await.is_err());
    sqlx::query("UPDATE library_requests SET cron_trigger=$2 WHERE id=$1")
        .bind(cron.id())
        .bind(serde_json::to_value(cron.cron()).unwrap())
        .execute(&runtime)
        .await
        .unwrap();
    assert_eq!(library_requests::verify_restore(&runtime).await.unwrap(), 3);
    sqlx::query("UPDATE library_requests SET manual_options=jsonb_set(manual_options,'{force}','\"bad\"') WHERE id=$1")
        .bind(request.id()).execute(&runtime).await.unwrap();
    assert!(library_requests::verify_restore(&runtime).await.is_err());
    sqlx::query("UPDATE library_requests SET manual_options=$2 WHERE id=$1")
        .bind(request.id())
        .bind(serde_json::to_value(manual_options).unwrap())
        .execute(&runtime)
        .await
        .unwrap();
    library_requests::cancel(&runtime, request.id())
        .await
        .unwrap();
    sync_runs::finish_cancelled(&runtime, run.id).await.unwrap();
    store
        .update(request.id(), vane_library::State::Cancelled, None)
        .await
        .unwrap();
    library_requests::cancel(&runtime, event.id())
        .await
        .unwrap();
    sync_runs::finish_cancelled(&runtime, event_run.id)
        .await
        .unwrap();
    store
        .update(event.id(), vane_library::State::Cancelled, None)
        .await
        .unwrap();
    library_requests::cancel(&runtime, cron.id()).await.unwrap();
    sync_runs::finish_cancelled(&runtime, cron_run.id)
        .await
        .unwrap();
    store
        .update(cron.id(), vane_library::State::Cancelled, None)
        .await
        .unwrap();
    let restored = vane_db::repos::settings::policies_in_tx(&mut runtime.acquire().await.unwrap())
        .await
        .unwrap();
    let restored = vane_server::operator::Overrides::decode(restored, &key).unwrap();
    assert_eq!(
        restored
            .entry(vane_core::operator::PolicyKind::Resources)
            .unwrap()
            .id,
        resource_version
    );
    assert!(
        vane_db::repos::settings::set_policy(
            &runtime,
            vane_core::operator::PolicyKind::Resources,
            Some(resource_version),
            None,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        accounts::get(&runtime, saved.id())
            .await
            .unwrap()
            .unwrap()
            .name,
        "runtime-updated"
    );
    // Recovery preparation starts with only a database URL, and the runtime
    // grants include the latch, audit and the final admission table locks.
    let prepared = Command::new(env!("CARGO_BIN_EXE_vane"))
        .arg("prepare-recovery")
        .env_clear()
        .env(
            "VANE_DATABASE_URL",
            runtime.connect_options().to_url_lossy().as_str(),
        )
        .output()
        .unwrap();
    assert!(prepared.status.success());
    use vane_db::repos::recovery;
    let state = recovery::status(&runtime).await.unwrap().unwrap();
    assert!(state.held);
    let restore_id = uuid::Uuid::now_v7();
    for _ in 0..2 {
        let prepared = Command::new(env!("CARGO_BIN_EXE_vane"))
            .args(["prepare-recovery", "--restore-id", &restore_id.to_string()])
            .env_clear()
            .env(
                "VANE_DATABASE_URL",
                runtime.connect_options().to_url_lossy().as_str(),
            )
            .output()
            .unwrap();
        assert!(prepared.status.success());
    }
    assert!(
        recovery::prepare_for_restore(&runtime, state.epoch)
            .await
            .is_err()
    );
    let state = recovery::status(&runtime).await.unwrap().unwrap();
    assert_eq!(state.epoch, restore_id);
    recovery::verify_restore(&runtime).await.unwrap();
    let lease = recovery::RuntimeLease::acquire(&runtime).await.unwrap();
    assert!(recovery::prepare(&runtime).await.is_err());
    assert!(
        recovery::prepare_for_restore(&runtime, uuid::Uuid::now_v7())
            .await
            .is_err()
    );
    let snapshot = recovery::snapshot(&mut runtime.acquire().await.unwrap())
        .await
        .unwrap();
    let hash = "a".repeat(64);
    recovery::admit(
        &runtime,
        state.epoch,
        &snapshot,
        &hash,
        &serde_json::json!({"version":1,"hash":hash}),
    )
    .await
    .unwrap();
    assert!(recovery::allowed(&runtime).await.unwrap());
    recovery::verify_restore(&runtime).await.unwrap();
    lease.close().await.unwrap();
    runtime.close().await;

    println!(
        "{} database: migration CLI, separate password, denied DDL/file access, runtime bootstrap/DML/locks/quota flush, dump/restore, re-provision and recovery admission passed",
        if old { "existing schema" } else { "new" }
    );
}

async fn check_history(runtime: &sqlx::PgPool, admin: &sqlx::PgPool) {
    let version = MIGRATOR.iter().last().unwrap().version;
    for mutation in [
        "UPDATE _sqlx_migrations SET success=false WHERE version=$1",
        "UPDATE _sqlx_migrations SET checksum='bad'::bytea WHERE version=$1",
        "DELETE FROM _sqlx_migrations WHERE version=$1",
    ] {
        let row: (String, bool, Vec<u8>, i64) = sqlx::query_as(
            "SELECT description, success, checksum, execution_time FROM _sqlx_migrations WHERE version=$1",
        ).bind(version).fetch_one(admin).await.unwrap();
        // Commit the invalid history so the runtime's independent session sees it.
        sqlx::query(mutation)
            .bind(version)
            .execute(admin)
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(5), migrate(runtime))
                .await
                .expect("failed migration must release its session lock")
                .is_err()
        );
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version=$1")
            .bind(version)
            .execute(admin)
            .await
            .unwrap();
        sqlx::query("INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES($1,$2,$3,$4,$5)")
            .bind(version).bind(row.0).bind(row.1).bind(row.2).bind(row.3)
            .execute(admin).await.unwrap();
    }
    migrate(runtime).await.unwrap();
}
