-- Aggregation deadlines survive restarts; ongoing arrivals cannot postpone forever.
ALTER TABLE task_event_jobs ADD COLUMN pending_since TIMESTAMPTZ NOT NULL DEFAULT NOW();
ALTER TABLE task_event_jobs ADD COLUMN observed_at TIMESTAMPTZ NOT NULL DEFAULT NOW();
-- Preserve the admitted generation independently from later arrivals/retries.
ALTER TABLE task_event_jobs ADD COLUMN run_generation BIGINT;
ALTER TABLE task_event_jobs ADD COLUMN run_directory_id VARCHAR(64);
ALTER TABLE task_event_jobs ADD COLUMN run_requires_review BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE task_event_jobs ADD COLUMN run_known BOOLEAN NOT NULL DEFAULT FALSE;
CREATE INDEX task_event_jobs_batch_idx ON task_event_jobs(task_id, pending_since, id)
    WHERE pending=TRUE;
