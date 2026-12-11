//! Real candidate dump/restore must retain cleanup evidence independently of jobs.
use super::{Project, success};
use uuid::Uuid;
use vane_library::{Binding, Scope, cleanup::Snapshot};

impl Project<'_> {
    pub(super) fn cleanup_snapshot(&self, database: &str) -> Vec<u8> {
        success(self.compose().args([
            "exec", "-T", "postgres", "psql", "-XqAt", "-v", "ON_ERROR_STOP=1", "-U",
            "fixture", "-d", database, "-c",
            "SELECT jsonb_build_object('observations',(SELECT jsonb_agg(to_jsonb(c) ORDER BY run_id) FROM library_cleanup_observations c),'missing',(SELECT jsonb_agg(to_jsonb(m) ORDER BY media_file_id) FROM library_missing m))",
        ]))
    }
}

pub(super) fn seed(project: &Project) {
    let task = project.rows("sync_tasks")[0].clone();
    let binding: Binding = serde_json::from_value(serde_json::json!({
        "task_id": task["id"], "account_id": task["account_id"],
        "root_id": task["remote_root_id"], "root_path": task["remote_root_path"],
        "generation": task["library_generation"], "revision": "a".repeat(64),
    }))
    .unwrap();
    // Register the existing complete directory observations using their original UUIDs.
    project.sql("INSERT INTO library_cleanup_observations(run_id,snapshot,directory_id,completed_at)
        SELECT o.request_id,jsonb_build_object('binding',q.target->'binding','scope',q.scope_kind,'path',q.target->>'relative_path'),q.target->>'directory_id',o.completed_at
        FROM library_observations o JOIN library_requests q ON q.id=o.request_id WHERE o.state='complete'");
    let complete = Uuid::now_v7();
    let paused = Uuid::now_v7();
    let snapshot = Snapshot::new(binding.clone(), Scope::Subtree, "Movie".into()).unwrap();
    snapshot.validate(Some("9223372036854775800")).unwrap();
    let wire = serde_json::to_string(&snapshot).unwrap();
    let task_id = binding.task_id;
    let generation = binding.generation;
    project.sql(&format!(
        "BEGIN;
        INSERT INTO sync_runs(id,task_id,run_seq,mode,status,scope_kind,scope_path,requested_target_id,started_at,finished_at)
        VALUES('{complete}','{task_id}',9,'FULL','COMPLETED','subtree','Movie','9223372036854775800','2026-01-02T01:00:00Z','2026-01-02T02:00:00Z'),
              ('{paused}','{task_id}',10,'FULL','PAUSED_COOLDOWN','subtree','Movie','9223372036854775800','2026-01-03T01:00:00Z',NULL);
        INSERT INTO library_cleanup_observations(run_id,snapshot,directory_id,completed_at)
        VALUES('{complete}','{wire}'::jsonb,'9223372036854775800','2026-01-02T02:00:00Z'),
              ('{paused}','{wire}'::jsonb,NULL,NULL);
        INSERT INTO library_missing(media_file_id,binding_generation,first_missing_at,last_observation_id,observations)
        SELECT f.id,{generation},'2026-01-01T00:00:00Z',r.id,1
        FROM media_files f JOIN sync_runs r ON r.task_id=f.task_id WHERE r.run_seq=5 AND f.file_id='1';
        INSERT INTO media_files(task_id,account_id,driver_kind,file_id,file_category,remote_rel_path,local_rel_path,size_bytes,status)
        SELECT id,account_id,'115','9223372036854775801','VIDEO','Movie/grace.mkv','Movie/grace.strm',1,'ACTIVE' FROM sync_tasks;
        INSERT INTO library_missing(media_file_id,binding_generation,first_missing_at,last_observation_id,observations)
        SELECT id,{generation},'2026-01-01T00:00:00Z','{complete}',3 FROM media_files WHERE file_id='9223372036854775801';
        UPDATE sync_tasks SET last_run_seq=10;
        COMMIT;"
    ));
}

pub(super) fn verify_fixture(bytes: &[u8]) {
    let saved: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    let observations = saved["observations"].as_array().unwrap();
    assert_eq!(observations.len(), 6);
    let mut directory = 0;
    let mut full = 0;
    let mut incomplete = 0;
    for row in observations {
        let snapshot: Snapshot = serde_json::from_value(row["snapshot"].clone()).unwrap();
        snapshot.validate(row["directory_id"].as_str()).unwrap();
        if snapshot.scope() == Scope::Directory {
            directory += 1;
            assert!(row["completed_at"].is_string());
            assert_eq!(row["directory_id"], "0");
        } else {
            full += 1;
            assert_eq!(snapshot.scope(), Scope::Subtree);
            assert_eq!(snapshot.path(), "Movie");
            if row["completed_at"].is_null() {
                incomplete += 1;
                assert!(row["directory_id"].is_null());
            } else {
                assert_eq!(row["directory_id"], "9223372036854775800");
                assert_eq!(row["completed_at"], "2026-01-02T02:00:00+00:00");
            }
        }
    }
    assert_eq!((directory, full, incomplete), (4, 2, 1));
    let missing = saved["missing"].as_array().unwrap();
    assert_eq!(missing.len(), 2);
    let mut counts = Vec::new();
    for grace in missing {
        assert_eq!(grace["first_missing_at"], "2026-01-01T00:00:00+00:00");
        let observation = observations
            .iter()
            .find(|row| row["run_id"] == grace["last_observation_id"])
            .unwrap();
        assert!(observation["completed_at"].is_string());
        assert_eq!(
            grace["binding_generation"],
            observation["snapshot"]["binding"]["generation"]
        );
        counts.push(grace["observations"].as_u64().unwrap());
    }
    counts.sort_unstable();
    assert_eq!(counts, [1, 3]);
}
