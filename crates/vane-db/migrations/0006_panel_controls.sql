-- Durable operator controls, independent from recurring scheduling.
ALTER TABLE sync_runs ADD COLUMN cancel_requested BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE task_prewarm ADD COLUMN manual_requested BOOLEAN NOT NULL DEFAULT FALSE;
DROP INDEX task_prewarm_due_idx;
CREATE INDEX task_prewarm_due_idx ON task_prewarm (next_run_at, task_id)
    WHERE enabled OR manual_requested;
