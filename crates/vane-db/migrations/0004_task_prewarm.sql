-- Independent from sync runs: prewarming never advances sync/delete state.
CREATE TABLE task_prewarm (
    task_id UUID PRIMARY KEY REFERENCES sync_tasks(id) ON DELETE CASCADE,
    enabled BOOLEAN NOT NULL DEFAULT FALSE,
    cron_expr VARCHAR(64) NOT NULL DEFAULT '0 0 18 * * *',
    interval_secs INTEGER NOT NULL DEFAULT 60 CHECK (interval_secs BETWEEN 10 AND 3600),
    max_items INTEGER NOT NULL DEFAULT 100 CHECK (max_items BETWEEN 1 AND 1000),
    generation UUID NOT NULL DEFAULT uuidv7(),
    next_run_at TIMESTAMPTZ,
    state JSONB NOT NULL DEFAULT '{}'::jsonb,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX task_prewarm_due_idx ON task_prewarm (next_run_at, task_id) WHERE enabled;
