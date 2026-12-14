ALTER TABLE sync_tasks DROP CONSTRAINT sync_tasks_account_id_remote_root_id_key,
    ADD COLUMN source_task_id uuid,
    ADD CONSTRAINT sync_tasks_source_identity UNIQUE(id,account_id,remote_root_id,remote_root_path),
    ADD CONSTRAINT sync_tasks_source_fk FOREIGN KEY(source_task_id,account_id,remote_root_id,remote_root_path)
        REFERENCES sync_tasks(id,account_id,remote_root_id,remote_root_path),
    ADD CONSTRAINT sync_tasks_output_check CHECK (source_task_id IS NULL OR (id<>source_task_id AND incremental_cron_expr IS NULL));
CREATE UNIQUE INDEX sync_tasks_source_root ON sync_tasks(account_id,remote_root_id) WHERE source_task_id IS NULL;
CREATE INDEX sync_tasks_output_source ON sync_tasks(source_task_id) WHERE source_task_id IS NOT NULL;
ALTER TABLE sync_runs ADD COLUMN source_run_id uuid;
CREATE UNIQUE INDEX sync_runs_output_once ON sync_runs(task_id,source_run_id) WHERE source_run_id IS NOT NULL;

CREATE TABLE output_play_keys (
    alias text PRIMARY KEY DEFAULT ('vane_' || replace(gen_random_uuid()::text,'-','')),
    task_id uuid NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
    file_id text NOT NULL,
    provider_key text NOT NULL CHECK (provider_key ~ '^[A-Za-z0-9_-]{1,128}$'),
    UNIQUE(task_id,file_id,provider_key)
);
