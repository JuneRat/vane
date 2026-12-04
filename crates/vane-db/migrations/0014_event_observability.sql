-- Independent reminder leases; credentials and snapshots remain unchanged.
ALTER TABLE account_event_sources
    ADD COLUMN auth_alert_after TIMESTAMPTZ,
    ADD COLUMN coverage_alert_after TIMESTAMPTZ,
    ADD COLUMN coverage_checked_at TIMESTAMPTZ NOT NULL DEFAULT NOW();

UPDATE account_event_sources
SET coverage_checked_at = COALESCE(last_success_at, created_at);

ALTER TABLE sync_tasks ADD COLUMN event_review_alert_after TIMESTAMPTZ;
CREATE INDEX task_event_jobs_review_idx ON task_event_jobs(task_id) WHERE needs_review;
