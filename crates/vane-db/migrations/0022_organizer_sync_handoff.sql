-- Completion preferences and delivery work commit with the final journal CAS.
CREATE TABLE organizer_sync_completions (
    execution_id UUID PRIMARY KEY REFERENCES organizer_executions(id) ON DELETE RESTRICT,
    state_hash TEXT NOT NULL CHECK (state_hash ~ '^[a-f0-9]{64}$'),
    state_json JSONB NOT NULL CHECK (jsonb_typeof(state_json) = 'object'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- Old completions have no captured preferences and are not retroactively dispatched.
CREATE TABLE organizer_sync_requests (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    execution_id UUID NOT NULL REFERENCES organizer_sync_completions(execution_id) ON DELETE RESTRICT,
    directory_step INTEGER NOT NULL CHECK (directory_step >= 0),
    status TEXT NOT NULL CHECK (status IN ('PENDING','ACCEPTED','SKIPPED','NO_MATCH','NEEDS_REVIEW')),
    task_id UUID REFERENCES sync_tasks(id) ON DELETE RESTRICT,
    task_root_id TEXT,
    task_root_path TEXT,
    relative_path TEXT,
    binding_hash TEXT NOT NULL CHECK (binding_hash ~ '^[a-f0-9]{64}$'),
    sync_run_id UUID UNIQUE REFERENCES sync_runs(id) ON DELETE RESTRICT,
    issue_code TEXT,
    retry_after TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE(execution_id, directory_step),
    CHECK ((task_id IS NULL AND task_root_id IS NULL AND task_root_path IS NULL AND relative_path IS NULL)
        OR (task_id IS NOT NULL AND task_root_id IS NOT NULL AND task_root_path IS NOT NULL AND relative_path IS NOT NULL)),
    CHECK ((status = 'ACCEPTED' AND sync_run_id = id AND sync_run_id IS NOT NULL)
        OR (status = 'NEEDS_REVIEW' AND (sync_run_id IS NULL OR sync_run_id = id))
        OR (status NOT IN ('ACCEPTED','NEEDS_REVIEW') AND sync_run_id IS NULL)),
    CHECK (sync_run_id IS NULL OR task_id IS NOT NULL),
    CHECK (status NOT IN ('PENDING','ACCEPTED') OR task_id IS NOT NULL)
);
CREATE INDEX organizer_sync_requests_due_idx ON organizer_sync_requests(retry_after,id) WHERE status IN ('PENDING','ACCEPTED');

-- Preserve the required object identity independently of the transient BFS cursor.
ALTER TABLE sync_runs ADD COLUMN requested_target_id TEXT;
ALTER TABLE sync_runs ADD CONSTRAINT sync_runs_requested_target_check
    CHECK (requested_target_id IS NULL OR
        (mode = 'PATH_TRIGGER' AND scope_path IS NOT NULL AND scope_path <> ''
            AND requested_target_id ~ '^[1-9][0-9]{0,18}$'));
