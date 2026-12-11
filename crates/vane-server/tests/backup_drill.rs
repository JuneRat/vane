//! Set VANE_TEST_BACKUP_IMAGE to a locally built image to run this offline Compose drill.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    path::Path,
    process::{Command, Stdio},
};

use tempfile::tempdir;
use uuid::Uuid;
use vane_core::{
    crypto::{Argon2Params, MasterKey, RowAad, parse_high_entropy},
    ids::{AccountId, MediaServerId},
};

#[path = "backup_drill/cleanup.rs"]
mod cleanup;
#[path = "backup_drill/organizer.rs"]
mod organizer;

fn success(cmd: &mut Command) -> Vec<u8> {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

struct Project<'a> {
    dir: &'a Path,
    name: String,
    spec: &'a str,
}

impl Project<'_> {
    fn sql(&self, sql: &str) -> Vec<u8> {
        // SQL is test-owned, and command output stays out of logs on success.
        success(self.compose().args([
            "exec",
            "-T",
            "postgres",
            "psql",
            "-XqAt",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            "fixture",
            "-d",
            "source",
            "-c",
            sql,
        ]))
    }

    fn rows(&self, table: &str) -> serde_json::Value {
        serde_json::from_slice(&self.sql(&format!(
            "SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text),'[]'::jsonb) FROM {table} t"
        )))
        .unwrap()
    }

    fn command(&self, tool: &str) -> Command {
        let mut cmd = Command::new(tool);
        cmd.current_dir(self.dir)
            .env("COMPOSE_PROJECT_NAME", &self.name)
            .env(
                "COMPOSE_FILE",
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../deploy/tests/compose.yml"
                ),
            )
            .env("VANE_MASTER_KEY", self.spec);
        cmd
    }

    fn compose(&self) -> Command {
        let mut cmd = self.command("docker");
        cmd.arg("compose");
        cmd
    }

    fn key_bytes(&self, name: &str) -> Vec<u8> {
        success(self.compose().args(["exec", "-T", "vane", "cat", name]))
    }

    fn prewarm_snapshot(&self, database: &str) -> Vec<u8> {
        success(self.compose().args([
            "exec",
            "-T",
            "postgres",
            "psql",
            "-XqAt",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            "fixture",
            "-d",
            database,
            "-c",
            "SELECT jsonb_agg(to_jsonb(p) ORDER BY task_id) FROM task_prewarm p",
        ]))
    }

    fn library_snapshot(&self, database: &str) -> Vec<u8> {
        success(self.compose().args(["exec","-T","postgres","psql","-XqAt","-v","ON_ERROR_STOP=1","-U","fixture","-d",database,"-c",
            "SELECT jsonb_build_object('requests',(SELECT jsonb_agg(to_jsonb(q) ORDER BY id) FROM library_requests q),'retries',(SELECT jsonb_agg(to_jsonb(r) ORDER BY request_id) FROM library_request_retries r),'runs',(SELECT jsonb_agg(to_jsonb(x) ORDER BY id) FROM sync_runs x),'staging',(SELECT jsonb_agg(to_jsonb(i) ORDER BY sync_run_id,file_id) FROM sync_run_items i),'files',(SELECT jsonb_agg(to_jsonb(f) ORDER BY id) FROM media_files f))"]))
    }

    fn subtrees_snapshot(&self, database: &str) -> Vec<u8> {
        success(self.compose().args(["exec","-T","postgres","psql","-XqAt","-v","ON_ERROR_STOP=1","-U","fixture","-d",database,"-c",
            "SELECT jsonb_build_object('reviews',(SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM library_subtree_reviews r),'members',(SELECT jsonb_agg(to_jsonb(m) ORDER BY review_id,object_id) FROM library_subtree_members m),'observations',(SELECT jsonb_agg(to_jsonb(o) ORDER BY request_id) FROM library_observations o))"]))
    }

    fn resolver_snapshot(&self, database: &str) -> Vec<u8> {
        success(self.compose().args(["exec", "-T", "postgres", "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-U", "fixture", "-d", database,
            "-c", "SELECT jsonb_agg(jsonb_build_object('resolver_host',resolver_host,'resolver_allow_cidrs',resolver_allow_cidrs) ORDER BY id) FROM media_servers"]))
    }

    fn events_snapshot(&self, database: &str) -> Vec<u8> {
        success(self.compose().args(["exec", "-T", "postgres", "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-U", "fixture", "-d", database,
            "-c", "SELECT jsonb_build_object('sources',(SELECT jsonb_agg(to_jsonb(s) ORDER BY account_id) FROM account_event_sources s),'jobs',(SELECT jsonb_agg(to_jsonb(j) ORDER BY id) FROM task_event_jobs j))"]))
    }

    fn settings_identity_routes_snapshot(&self, database: &str) -> Vec<u8> {
        success(self.compose().args(["exec", "-T", "postgres", "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-U", "fixture", "-d", database,
            "-c", "SELECT jsonb_build_object('settings',(SELECT jsonb_agg(to_jsonb(s) ORDER BY key) FROM application_settings s),'identities',(SELECT jsonb_agg(to_jsonb(i) ORDER BY account_id) FROM account_115_identities i),'routes',(SELECT revision FROM route_config_state WHERE singleton))"]))
    }

    fn verify_prewarm_backup(&self, bundle: &Path) {
        let library = self.library_snapshot("source");
        let subtrees = self.subtrees_snapshot("source");
        let cleanup = self.cleanup_snapshot("source");
        cleanup::verify_fixture(&cleanup);
        let resolver = self.resolver_snapshot("source");
        let fields: serde_json::Value = serde_json::from_slice(&resolver).unwrap();
        assert_eq!(fields[0]["resolver_host"], "resolver.fixture");
        assert_eq!(
            fields[0]["resolver_allow_cidrs"].as_array().unwrap().len(),
            2
        );
        let expected = self.prewarm_snapshot("source");
        let events = self.events_snapshot("source");
        let settings_identity_routes = self.settings_identity_routes_snapshot("source");
        let current: serde_json::Value = serde_json::from_slice(&settings_identity_routes).unwrap();
        let settings = current["settings"].as_array().unwrap();
        assert_eq!(settings.len(), 5);
        let app_id = settings
            .iter()
            .find(|setting| setting["key"] == "open115_app_id")
            .expect("the backup fixture includes the App ID and all four policies");
        assert_eq!(app_id["value"], "18446744073709551615");
        assert_eq!(current["identities"][0]["user_id"], "18446744073709551615");
        assert!(current["identities"][0]["last_auth_session_id"].is_string());
        assert!(current["routes"].as_i64().unwrap() > 1);
        let event_records: serde_json::Value = serde_json::from_slice(&events).unwrap();
        assert_eq!(event_records["sources"][0]["enabled"], false);
        assert_eq!(event_records["jobs"][0]["needs_review"], true);
        let records: serde_json::Value = serde_json::from_slice(&expected).unwrap();
        assert_eq!(records.as_array().unwrap().len(), 1);
        assert_eq!(records[0]["enabled"], true);
        assert_eq!(records[0]["state"]["offset"], 7);
        success(self.compose().args([
            "exec",
            "-T",
            "postgres",
            "createdb",
            "-U",
            "fixture",
            "prewarm_restore",
        ]));
        success(
            self.compose()
                .args([
                    "exec",
                    "-T",
                    "postgres",
                    "pg_restore",
                    "--single-transaction",
                    "--no-owner",
                    "--no-acl",
                    "-U",
                    "fixture",
                    "-d",
                    "prewarm_restore",
                ])
                .stdin(Stdio::from(
                    std::fs::File::open(bundle.join("vane.dump")).unwrap(),
                )),
        );
        assert_eq!(
            self.library_snapshot("prewarm_restore"),
            library,
            "fixed targets and retry provenance survive restore"
        );
        assert_eq!(
            self.subtrees_snapshot("prewarm_restore"),
            subtrees,
            "original known-member scopes and pending facts survive restore"
        );
        println!(
            "subtree restore: open/complete/deferred/archived scopes and original member facts preserved"
        );
        assert_eq!(
            self.cleanup_snapshot("prewarm_restore"),
            cleanup,
            "cleanup bindings, directory identities, timestamps and grace references survive restore"
        );
        println!(
            "cleanup restore: complete directory/FULL and paused FULL evidence with original grace references preserved"
        );
        assert_eq!(
            self.resolver_snapshot("prewarm_restore"),
            resolver,
            "resolver isolation columns survive restore"
        );
        assert_eq!(
            self.prewarm_snapshot("prewarm_restore"),
            expected,
            "restoring must preserve prewarm policy, generation, cursor and deadline"
        );
        assert_eq!(
            self.events_snapshot("prewarm_restore"),
            events,
            "restoring must preserve disabled Cookie envelopes and event reconciliation jobs"
        );
        assert_eq!(
            self.settings_identity_routes_snapshot("prewarm_restore"),
            settings_identity_routes,
            "settings, verified identity, auth session and route revision survive restore"
        );
    }
}

impl Drop for Project<'_> {
    fn drop(&mut self) {
        let _ = self.compose().args(["down", "--volumes"]).status();
    }
}

fn seed(project: &Project, key: &MasterKey, with_events: bool) {
    let account = AccountId::generate();
    let server = MediaServerId::generate();
    let seal = |bytes: &[u8], row| {
        key.seal(bytes, &row)
            .unwrap()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let token = seal(br#"{"access_token":"drill-access","refresh_token":"drill-refresh","expires_at":"2030-01-01T00:00:00Z","refresh_token_expires_at":"2031-01-01T00:00:00Z"}"#, RowAad::Account(account));
    let api_key = seal(b"drill-api-key", RowAad::MediaServer(server));
    let cookie = seal(
        b"UID=123_A1; CID=drill-cid; SEID=drill-seid; KID=drill-kid",
        RowAad::EventCookie(account),
    );
    let event_sql = if with_events {
        format!("
        INSERT INTO account_event_sources(account_id,cookie_enc,enabled,snapshot)
        VALUES ('{account}',decode('{cookie}','hex'),false,'[{{\"file_id\":\"1\"}}]'::jsonb);
        INSERT INTO task_event_jobs(task_id,file_id,hint,pending,needs_review,issue_code)
        SELECT id,'1','{{\"file_id\":\"1\",\"parent_id\":\"0\",\"is_dir\":false}}'::jsonb,false,true,'EVENT_LOCATION_UNKNOWN'
        FROM sync_tasks;")
    } else {
        String::new()
    };
    let sql = format!("
        INSERT INTO accounts(id,name,driver_kind,status,credentials_enc,refresh_token_expires_at)
        VALUES ('{account}','a','115','DISABLED',decode('{token}','hex'),now());
        INSERT INTO media_servers(id,name,server_kind,upstream_url,api_key_enc,route_host,resolver_host,resolver_allow_cidrs,enabled)
        VALUES ('{server}','s','JELLYFIN','http://fixture',decode('{api_key}','hex'),'fixture','resolver.fixture','[\"10.2.0.10/32\",\"2001:db8::/64\"]'::jsonb,false);
        INSERT INTO sync_tasks(name,account_id,remote_root_id,remote_root_path,local_root,enabled)
        VALUES ('task','{account}','0','/','/fixture',false);
        {event_sql}
        INSERT INTO task_prewarm(task_id,enabled,cron_expr,interval_secs,max_items,next_run_at,state)
        SELECT id,true,'0 0 18 * * *',120,25,now()-interval '1 minute',
            jsonb_build_object('status','WAITING','server_id','{server}','offset',7,
                'checked',9,'warmed',2,'skipped',7,'failed',0,'retries',1)
        FROM sync_tasks;
        INSERT INTO sync_runs(task_id,run_seq,mode,status) SELECT id,1,'FULL','COMPLETED' FROM sync_tasks;
        INSERT INTO media_files(task_id,account_id,driver_kind,file_id,file_category,remote_rel_path,size_bytes,status)
        SELECT id,account_id,'115','1','VIDEO','fixture',1,'DELETE_FROZEN' FROM sync_tasks;
        INSERT INTO pending_deletes(task_id,sync_run_id,sync_run_seq,media_file_id,expected_row_version,
            file_id,file_category,local_root_snapshot,local_rel_path,resolution)
        SELECT f.task_id,r.id,1,f.id,1,'1','VIDEO','/fixture','fixture.strm','PENDING'
        FROM media_files f JOIN sync_runs r ON f.task_id=r.task_id;");
    success(project.compose().args([
        "exec",
        "-T",
        "postgres",
        "psql",
        "-v",
        "ON_ERROR_STOP=1",
        "-U",
        "fixture",
        "-d",
        "source",
        "-c",
        &sql,
    ]));
}

fn seed_settings_and_identity(project: &Project) {
    project.sql("INSERT INTO application_settings(key,value) VALUES ('open115_app_id','18446744073709551615');
        INSERT INTO account_115_identities(account_id,user_id,last_auth_session_id)
        SELECT id,'18446744073709551615','019b2d34-0000-7000-8000-000000000001' FROM accounts");
}

fn seed_policies(project: &Project, key: &MasterKey) {
    let id = Uuid::now_v7();
    let policy = vane_core::operator::NotificationPolicy::new(
        false,
        vane_core::alert::AlertFormat::Telegram,
        Some(vane_core::secret::SecretString::new(
            "https://notify.example/PRIVATE",
        )),
        Some(vane_core::secret::SecretString::new("private-recipient")),
    )
    .unwrap();
    let encrypted = vane_server::operator::encode_notification(id, &policy, key).unwrap();
    assert!(!encrypted.contains("PRIVATE"));
    project.sql(&format!("INSERT INTO application_settings(id,key,value) VALUES ('{id}','notifications','{encrypted}'),
        (uuidv7(),'playback_rules','[{{\"action\":\"origin\",\"clients\":[\"legacy\"]}}]'),
        (uuidv7(),'direct_link_rewrites','[{{\"from_host\":\"cdn.example\",\"to_base\":\"https://relay.example/115\"}}]'),
        (uuidv7(),'retention','{{\"days\":7,\"count\":20}}')"));
}

#[test]
#[ignore = "requires Docker Compose and VANE_TEST_BACKUP_IMAGE"]
fn three_key_modes_restore_real_records_without_running_jobs() {
    let Ok(image) = std::env::var("VANE_TEST_BACKUP_IMAGE") else {
        return;
    };
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/backup.py");
    let hex = format!("hex:{}", "42".repeat(32));
    for spec in ["", hex.as_str(), "drill passphrase"] {
        let dir = tempdir().unwrap();
        let project = Project {
            dir: dir.path(),
            name: format!("vane-test-{}", Uuid::now_v7().simple()),
            spec,
        };
        success(
            project
                .compose()
                .args(["up", "-d", "--wait", "--wait-timeout", "90"]),
        );
        let key = if spec.is_empty() {
            MasterKey::from_high_entropy(project.key_bytes("/data/master.key").try_into().unwrap())
        } else if let Some(bytes) = parse_high_entropy(spec).unwrap() {
            MasterKey::from_high_entropy(bytes)
        } else {
            MasterKey::from_passphrase(
                spec,
                &project.key_bytes("/data/master.salt").try_into().unwrap(),
                Argon2Params::default(),
            )
            .unwrap()
        };
        seed(&project, &key, true);
        seed_settings_and_identity(&project);
        seed_policies(&project, &key);
        seed_library_requests(&project, true);
        seed_subtree_reviews(&project);
        cleanup::seed(&project);
        let backup =
            String::from_utf8(success(project.command(script).args(["create", "backups"])))
                .unwrap();
        let bundle = dir.path().join(backup.trim());
        let manifest_path = bundle.join("manifest.json");
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        for table in ["account_event_sources", "task_event_jobs", "task_prewarm"] {
            assert_eq!(manifest["inventory"][table], 1, "{table}");
        }
        assert_eq!(
            manifest["inventory"]["application_settings"]["open115_app_id"],
            "18446744073709551615"
        );
        assert!(
            manifest["inventory"]["application_settings"]["notifications"]
                .as_str()
                .unwrap()
                .starts_with("sealed:1:")
        );
        assert!(
            !manifest.to_string().contains("PRIVATE")
                && !manifest.to_string().contains("private-recipient")
        );
        let run = || {
            let mut cmd = project.command(script);
            cmd.arg("drill").arg(&bundle).args(["--image", &image]);
            cmd
        };
        assert_eq!(manifest["inventory"]["account_115_identities"], 1);
        assert_eq!(manifest["inventory"]["library_retries"], 1);
        assert_eq!(manifest["inventory"]["cleanup_observations"], 6);
        assert_eq!(manifest["inventory"]["observations"]["library_missing"], 2);
        let report = String::from_utf8(success(&mut run())).unwrap();
        assert!(
            report.contains("1 accounts, 1 media servers")
                && report.contains("1 event sources")
                && report.contains("1 notification settings")
                && report.contains("1 event jobs")
                && report.contains("1 prewarm records")
                && report.contains("1 tasks")
                && report.contains("'PENDING': 1"),
            "{report}"
        );
        project.verify_prewarm_backup(&bundle);
        if spec == "drill passphrase" {
            for table in [
                "account_event_sources",
                "task_event_jobs",
                "task_prewarm",
                "cleanup_observations",
            ] {
                let mut altered = manifest.clone();
                altered["inventory"][table] = serde_json::json!(0);
                std::fs::write(&manifest_path, serde_json::to_vec(&altered).unwrap()).unwrap();
                let mismatch = run().output().unwrap();
                assert!(!mismatch.status.success(), "{table}");
                assert!(String::from_utf8_lossy(&mismatch.stderr).contains("record counts differ"));
            }
            std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
            let wrong = run()
                .env("VANE_MASTER_KEY", "wrong test passphrase")
                .output()
                .unwrap();
            assert!(!wrong.status.success());
            let error = String::from_utf8_lossy(&wrong.stderr);
            assert!(error.contains("account credential or record is invalid"));
            assert!(!error.contains("drill-refresh") && !error.contains("wrong test passphrase"));
            std::fs::write(bundle.join("vane.dump"), b"damaged test archive").unwrap();
            let damaged = run().output().unwrap();
            assert!(!damaged.status.success());
            assert!(String::from_utf8_lossy(&damaged.stderr).contains("checksum mismatch"));
        }
    }
}

fn apply_legacy_schema(project: &Project, through: i64) {
    // SQLx's ledger format and SHA-384 checksums come from the embedded
    // migrator. The candidate binary, not this helper, applies newer versions.
    project.sql(
        "CREATE TABLE _sqlx_migrations (
        version BIGINT PRIMARY KEY, description TEXT NOT NULL,
        installed_on TIMESTAMPTZ NOT NULL DEFAULT NOW(), success BOOLEAN NOT NULL,
        checksum BYTEA NOT NULL, execution_time BIGINT NOT NULL)",
    );
    for migration in vane_db::MIGRATOR.iter().filter(|m| m.version <= through) {
        let checksum: String = migration
            .checksum
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        project.sql(&format!(
            "BEGIN; {} INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time)
             VALUES({},'{}',TRUE,decode('{}','hex'),0); COMMIT;",
            migration.sql, migration.version, migration.description.replace('\'', "''"), checksum
        ));
    }
}

fn assert_old_columns_preserved(
    before: &serde_json::Value,
    after: &serde_json::Value,
    table: &str,
) {
    let before = before.as_array().unwrap();
    let after = after.as_array().unwrap();
    assert_eq!(before.len(), after.len(), "{table} row count changed");
    for (old, new) in before.iter().zip(after) {
        for (column, value) in old.as_object().unwrap() {
            if table == "account_event_sources"
                && matches!(column.as_str(), "coverage_gap" | "updated_at")
            {
                continue; // Separately checked: the scheduler discovers the old gap.
            }
            assert!(
                new.get(column) == Some(value),
                "{table}.{column} changed during upgrade"
            );
        }
    }
}

#[test]
#[ignore = "requires Docker Compose and VANE_TEST_BACKUP_IMAGE"]
fn candidate_upgrades_legacy_schemas_and_preserves_records_across_restart() {
    let Ok(image) = std::env::var("VANE_TEST_BACKUP_IMAGE") else {
        return;
    };
    let version = success(Command::new("docker").args([
        "run",
        "--rm",
        "--network",
        "none",
        "--no-healthcheck",
        &image,
        "version",
    ]));
    let version = String::from_utf8(version).unwrap();
    assert!(version.starts_with(concat!("vane ", env!("CARGO_PKG_VERSION"), " (")));
    let revision = std::env::var("VANE_TEST_BUILD_REVISION").ok();
    if let Some(revision) = &revision {
        assert!(
            version.trim_end().ends_with(&format!("({revision})")),
            "unexpected candidate revision"
        );
    }
    for through in [5, 13, 16, 18, 22, 33] {
        let dir = tempdir().unwrap();
        let spec = format!("hex:{}", "42".repeat(32));
        let key = MasterKey::from_high_entropy([0x42; 32]);
        let project = Project {
            dir: dir.path(),
            name: format!("vane-upgrade-{}", Uuid::now_v7().simple()),
            spec: &spec,
        };
        success(
            project
                .compose()
                .args(["up", "-d", "--wait", "--wait-timeout", "90", "postgres"]),
        );
        apply_legacy_schema(&project, through);
        seed(&project, &key, through >= 9);
        if through >= 16 {
            seed_settings_and_identity(&project);
        }
        if through >= 9 {
            project.sql("UPDATE account_event_sources SET created_at=NOW()-INTERVAL '48 hours',
                last_success_at=NOW()-INTERVAL '25 hours';
                INSERT INTO prewarm_targets(task_id,media_file_id,media_server_id)
                SELECT f.task_id,f.id,s.id FROM media_files f CROSS JOIN media_servers s;
                UPDATE task_prewarm SET auto_new=TRUE;
                INSERT INTO sync_runs(task_id,run_seq,mode,status,stats)
                SELECT id,2,'EVENT','COMPLETED','{\"directory_requests\":3,\"event_merged\":2}' FROM sync_tasks");
        }
        if through >= 14 {
            project.sql("UPDATE account_event_sources SET coverage_checked_at=last_success_at");
        }
        project.sql("UPDATE sync_tasks SET last_run_seq=3");
        let mut tables = vec![
            "accounts",
            "media_servers",
            "sync_tasks",
            "media_files",
            "pending_deletes",
            "task_prewarm",
            "sync_runs",
        ];
        if through >= 9 {
            tables.extend([
                "account_event_sources",
                "task_event_jobs",
                "prewarm_targets",
                "task_event_totals",
            ]);
        }
        if through >= 16 {
            tables.extend(["application_settings", "account_115_identities"]);
        }
        if through >= 33 {
            seed_library_requests(&project, false);
            tables.extend(["library_requests", "library_clients", "sync_run_items"]);
        }
        let before: Vec<_> = tables
            .iter()
            .map(|table| (*table, project.rows(table)))
            .collect();
        project.sql(
            "INSERT INTO sync_runs(task_id,run_seq,mode,status)
            SELECT id,3,'FULL','RUNNING' FROM sync_tasks",
        );
        success(
            project
                .compose()
                .args(["up", "-d", "--wait", "--wait-timeout", "90"]),
        );
        if through >= 9 {
            // Health precedes the first 30-second scheduler pass. Observe the
            // real background worker; do not set the derived flag in SQL.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(75);
            while project.rows("account_event_sources")[0]["coverage_gap"] != true {
                assert!(
                    std::time::Instant::now() < deadline,
                    "event gap detection did not run"
                );
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
        // A route update must advance the durable revision; restarting must
        // preserve the resulting value instead of reinitializing it.
        let initial_revision = project.rows("route_config_state")[0]["revision"]
            .as_i64()
            .unwrap();
        project.sql("UPDATE media_servers SET enabled=enabled");
        let route_revision = project.rows("route_config_state")[0]["revision"]
            .as_i64()
            .unwrap();
        assert_eq!(route_revision, initial_revision + 1);
        for pass in 0..2 {
            if pass == 1 {
                success(project.compose().args(["restart", "vane"]));
                success(
                    project
                        .compose()
                        .args(["up", "-d", "--wait", "--wait-timeout", "90"]),
                );
            }
            let overview: serde_json::Value = serde_json::from_slice(&success(
                project
                    .compose()
                    .args(["exec", "-T", "vane", "vane", "admin", "overview"]),
            ))
            .unwrap();
            assert_eq!(overview["health"]["version"], env!("CARGO_PKG_VERSION"));
            if let Some(revision) = &revision {
                assert_eq!(
                    overview["health"]["revision"].as_str(),
                    Some(revision.as_str())
                );
            }
            assert_eq!(
                project.rows("route_config_state")[0]["revision"],
                route_revision
            );
            let migrations = project.rows("_sqlx_migrations");
            let migrations = migrations.as_array().unwrap();
            assert_eq!(migrations.len(), vane_db::MIGRATOR.iter().count());
            for migration in vane_db::MIGRATOR.iter() {
                let row = migrations
                    .iter()
                    .find(|r| r["version"] == migration.version)
                    .unwrap();
                assert_eq!(row["success"], true);
                let checksum: String = migration
                    .checksum
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                assert_eq!(row["checksum"], format!("\\x{checksum}"));
            }
            for (table, expected) in &before {
                let mut actual = project.rows(table);
                if *table == "sync_runs" {
                    let rows = actual.as_array_mut().unwrap();
                    let crashed = rows.iter().find(|r| r["run_seq"] == 3).unwrap();
                    assert_eq!(crashed["status"], "ABORTED_ERROR");
                    assert!(crashed["finished_at"].is_string());
                    rows.retain(|r| r["run_seq"] != 3);
                }
                assert_old_columns_preserved(expected, &actual, table);
            }
            if through >= 9 {
                let sources = project.rows("account_event_sources");
                assert_eq!(
                    sources[0]["coverage_checked_at"],
                    sources[0]["last_success_at"]
                );
                assert_eq!(sources[0]["coverage_gap"], true);
                assert_eq!(sources[0]["enabled"], false);
                assert!(sources[0]["auth_alert_after"].is_null());
                assert!(sources[0]["coverage_alert_after"].is_null());
            }
            let report = String::from_utf8(success(project.compose().args([
                "exec",
                "-T",
                "vane",
                "vane",
                "verify-restore",
            ])))
            .unwrap();
            assert!(
                report.contains("1 accounts, 1 media servers"),
                "credential verification did not run"
            );
            assert!(report.contains(&format!("{} event sources", usize::from(through >= 9))));
        }
        println!("candidate migration {through:04} -> latest and restart: passed");
    }
}

fn seed_library_requests(project: &Project, with_retry: bool) {
    seed_unsettled_local_facts(project);
    let task = project.rows("sync_tasks")[0].clone();
    let target = serde_json::json!({"binding":{"task_id":task["id"],"account_id":task["account_id"],"root_id":task["remote_root_id"],"root_path":task["remote_root_path"],"generation":task["library_generation"],"revision":"a".repeat(64)},"directory_id":"9223372036854775800","relative_path":"Movie"});
    let original = Uuid::now_v7();
    let next = Uuid::now_v7();
    let task = task["id"].as_str().unwrap();
    let target = target.to_string().replace('\'', "''");
    project.sql(&format!("INSERT INTO library_requests(id,task_id,idempotency_key,target,source,manual_options,status,cancel_requested) VALUES('{original}','{task}','backup-original','{target}'::jsonb,'manual','{{\"mode\":\"FULL\",\"force\":false}}','cancelled',true)"));
    if with_retry {
        project.sql(&format!("BEGIN; INSERT INTO library_requests(id,task_id,idempotency_key,target,source,manual_options,status,cancel_requested) SELECT '{next}',task_id,'backup-retry',target,source,manual_options,'cancelled',true FROM library_requests WHERE id='{original}'; INSERT INTO library_request_retries(request_id,original_request_id,task_id,idempotency_key) VALUES('{next}','{original}','{task}','backup-retry'); COMMIT;"));
    }
}

fn seed_subtree_reviews(project: &Project) {
    use vane_library::subtree::{Kind, Member, Plan};
    let task = project.rows("sync_tasks")[0].clone();
    let target:vane_library::Target=serde_json::from_value(serde_json::json!({"binding":{"task_id":task["id"],"account_id":task["account_id"],"root_id":"0","root_path":"/","generation":task["library_generation"],"revision":"a".repeat(64)},"directory_id":"0","relative_path":""})).unwrap();
    for (index, state) in ["open", "complete", "deferred", "archived"]
        .iter()
        .enumerate()
    {
        let request = Uuid::now_v7();
        let review = Uuid::now_v7();
        let task = target.binding.task_id;
        let root = (10 + index * 10).to_string();
        let file = (101 + index).to_string();
        let path = format!("Movie{index}");
        let plan = Plan::new(
            target.clone(),
            root.clone(),
            path.clone(),
            vec![
                Member::new(
                    root.clone(),
                    "0".into(),
                    path.clone(),
                    Kind::Directory,
                    None,
                    None,
                )
                .unwrap(),
                Member::new(
                    file,
                    root.clone(),
                    format!("{path}/Movie.mkv"),
                    Kind::File,
                    Some(Uuid::now_v7()),
                    Some(1),
                )
                .unwrap(),
            ],
        )
        .unwrap();
        let wire = serde_json::to_string(&target).unwrap();
        let (run_state, request_state, finished) = if *state == "open" {
            ("PAUSED_COOLDOWN", "running", "NULL")
        } else {
            ("COMPLETED", "succeeded", "now()")
        };
        project.sql(&format!("BEGIN; INSERT INTO sync_runs(id,task_id,run_seq,mode,status,scope_kind,scope_path,requested_target_id,bfs_checkpoint,finished_at) VALUES('{request}','{task}',{},'PATH_TRIGGER','{run_state}','directory','','0','{{\"target\":\"\",\"directory_observation\":true}}'::jsonb,{finished}); INSERT INTO library_requests(id,task_id,idempotency_key,target,source,scope_kind,actions,status,run_id,retry_after) VALUES('{request}','{task}','subtree-{index}','{wire}'::jsonb,'scheduled','directory','reconcile','{request_state}','{request}','2099-01-01'); INSERT INTO library_observations(request_id,pages,next_offset,total,exhausted,state,completed_at,subtrees_registered) VALUES('{request}',1,0,0,true,'complete',now(),true); INSERT INTO library_subtree_reviews(id,request_id,target,directory_id,relative_path,member_count,state,completed_at) VALUES('{review}','{request}','{wire}'::jsonb,'{root}','{path}',2,'{state}',{}); COMMIT;",index+5,if *state=="open"{"NULL"}else{"now()"}));
        if *state != "archived" {
            for (i, member) in plan.members().iter().enumerate() {
                let fact = if *state == "open" && i == 1 {
                    "NULL"
                } else if *state == "deferred" && i == 1 {
                    "'unknown'"
                } else {
                    "'missing'"
                };
                let observed = if fact == "NULL" { "NULL" } else { "now()" };
                project.sql(&format!("INSERT INTO library_subtree_members(review_id,object_id,member,fact,observed_at) VALUES('{review}','{}','{}'::jsonb,{fact},{observed})",member.id(),serde_json::to_string(member).unwrap()));
            }
        }
    }
    project.sql("UPDATE sync_tasks SET last_run_seq=8");
}

fn seed_unsettled_local_facts(project: &Project) {
    project.sql(r#"
        UPDATE sync_tasks SET last_run_seq=4;
        INSERT INTO sync_runs(task_id,run_seq,mode,status,bfs_checkpoint)
        SELECT id,4,'INCREMENTAL','PAUSED_COOLDOWN','{"next_offset":7}'::jsonb FROM sync_tasks;
        INSERT INTO sync_run_items(sync_run_id,file_id,file_category,remote_rel_path,size_bytes,sha1)
        SELECT id,'99','IMAGE','Movie/staged.jpg',1,repeat('a',40) FROM sync_runs WHERE run_seq=4;
        INSERT INTO media_files(task_id,account_id,driver_kind,file_id,file_category,remote_rel_path,local_rel_path,pending_target_path,size_bytes,sha1,status,delete_protected)
        SELECT id,account_id,'115','2','IMAGE','Movie/writing.jpg','Movie/writing.jpg',NULL,1,repeat('a',40),'WRITING',true FROM sync_tasks;
        INSERT INTO media_files(task_id,account_id,driver_kind,file_id,file_category,remote_rel_path,local_rel_path,pending_target_path,size_bytes,sha1,status,delete_protected)
        SELECT id,account_id,'115','3','IMAGE','Movie/moving.jpg','Movie/old.jpg','Movie/moving.jpg',1,repeat('b',40),'MOVING',true FROM sync_tasks;
    "#);
}
