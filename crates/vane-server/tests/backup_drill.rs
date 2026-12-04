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

    fn resolver_snapshot(&self, database: &str) -> Vec<u8> {
        success(self.compose().args(["exec", "-T", "postgres", "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-U", "fixture", "-d", database,
            "-c", "SELECT jsonb_agg(jsonb_build_object('resolver_host',resolver_host,'resolver_allow_cidrs',resolver_allow_cidrs) ORDER BY id) FROM media_servers"]))
    }

    fn events_snapshot(&self, database: &str) -> Vec<u8> {
        success(self.compose().args(["exec", "-T", "postgres", "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-U", "fixture", "-d", database,
            "-c", "SELECT jsonb_build_object('sources',(SELECT jsonb_agg(to_jsonb(s) ORDER BY account_id) FROM account_event_sources s),'jobs',(SELECT jsonb_agg(to_jsonb(j) ORDER BY id) FROM task_event_jobs j))"]))
    }

    fn verify_prewarm_backup(&self, bundle: &Path) {
        let resolver = self.resolver_snapshot("source");
        let fields: serde_json::Value = serde_json::from_slice(&resolver).unwrap();
        assert_eq!(fields[0]["resolver_host"], "resolver.fixture");
        assert_eq!(
            fields[0]["resolver_allow_cidrs"].as_array().unwrap().len(),
            2
        );
        let expected = self.prewarm_snapshot("source");
        let events = self.events_snapshot("source");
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
    }
}

impl Drop for Project<'_> {
    fn drop(&mut self) {
        let _ = self.compose().args(["down", "--volumes"]).status();
    }
}

fn seed(project: &Project, key: &MasterKey) {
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
    let sql = format!("
        INSERT INTO accounts(id,name,driver_kind,status,credentials_enc,refresh_token_expires_at)
        VALUES ('{account}','a','115','DISABLED',decode('{token}','hex'),now());
        INSERT INTO media_servers(id,name,server_kind,upstream_url,api_key_enc,route_host,resolver_host,resolver_allow_cidrs,enabled)
        VALUES ('{server}','s','JELLYFIN','http://fixture',decode('{api_key}','hex'),'fixture','resolver.fixture','[\"10.2.0.10/32\",\"2001:db8::/64\"]'::jsonb,false);
        INSERT INTO sync_tasks(name,account_id,remote_root_id,remote_root_path,local_root,enabled)
        VALUES ('task','{account}','0','/','/fixture',false);
        INSERT INTO account_event_sources(account_id,cookie_enc,enabled,snapshot)
        VALUES ('{account}',decode('{cookie}','hex'),false,'[{{\"file_id\":\"1\"}}]'::jsonb);
        INSERT INTO task_event_jobs(task_id,file_id,hint,pending,needs_review,issue_code)
        SELECT id,'1','{{\"file_id\":\"1\",\"parent_id\":\"0\",\"is_dir\":false}}'::jsonb,false,true,'EVENT_LOCATION_UNKNOWN'
        FROM sync_tasks;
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
        seed(&project, &key);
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
        let run = || {
            let mut cmd = project.command(script);
            cmd.arg("drill").arg(&bundle).args(["--image", &image]);
            cmd
        };
        let report = String::from_utf8(success(&mut run())).unwrap();
        assert!(
            report.contains("1 accounts, 1 media servers")
                && report.contains("1 event sources")
                && report.contains("1 event jobs")
                && report.contains("1 prewarm records")
                && report.contains("1 tasks")
                && report.contains("'PENDING': 1"),
            "{report}"
        );
        project.verify_prewarm_backup(&bundle);
        if spec == "drill passphrase" {
            for table in ["account_event_sources", "task_event_jobs", "task_prewarm"] {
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
