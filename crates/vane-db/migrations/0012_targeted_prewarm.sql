ALTER TABLE task_prewarm ADD COLUMN auto_new BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE task_prewarm ADD COLUMN auto_next_at TIMESTAMPTZ;

-- Durable intent is recorded with the newly imported file. Each bound server
-- independently confirms a refresh before a probe can be submitted.
CREATE TABLE prewarm_targets (
    task_id UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
    media_file_id UUID NOT NULL REFERENCES media_files(id) ON DELETE CASCADE,
    media_server_id UUID NOT NULL REFERENCES media_servers(id) ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    ready_at TIMESTAMPTZ,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    discovery_offset INTEGER NOT NULL DEFAULT 0 CHECK (discovery_offset >= 0),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    PRIMARY KEY (media_file_id, media_server_id)
);
CREATE INDEX prewarm_targets_due_idx ON prewarm_targets (next_attempt_at, task_id);
