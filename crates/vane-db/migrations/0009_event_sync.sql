-- Separate Cookie envelope; OAuth remains the playback/storage credential.
CREATE TABLE account_event_sources (
    account_id UUID PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    cookie_enc BYTEA NOT NULL,
    generation BIGINT NOT NULL DEFAULT 1,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    snapshot JSONB NOT NULL DEFAULT '[]'::jsonb,
    partial_snapshot JSONB NOT NULL DEFAULT '[]'::jsonb,
    coverage_gap BOOLEAN NOT NULL DEFAULT FALSE,
    last_poll_at TIMESTAMPTZ,
    last_success_at TIMESTAMPTZ,
    next_poll_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    issue_code VARCHAR(64),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE TABLE task_event_jobs (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    task_id UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
    file_id VARCHAR(64) NOT NULL,
    hint JSONB NOT NULL,
    generation BIGINT NOT NULL DEFAULT 1,
    pending BOOLEAN NOT NULL DEFAULT TRUE,
    needs_review BOOLEAN NOT NULL DEFAULT FALSE,
    issue_code VARCHAR(64),
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_run_id UUID REFERENCES sync_runs(id) ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE(task_id, file_id)
);
CREATE INDEX task_event_jobs_due_idx ON task_event_jobs(next_attempt_at) WHERE pending=TRUE;
-- cron_expr is retained for reading old deployments but never scheduled again.
-- Preserve old values for visibility; API rejects new full schedules.
-- Retained after terminalization, unlike the transient page checkpoint.
ALTER TABLE sync_runs ADD COLUMN scope_path TEXT;
