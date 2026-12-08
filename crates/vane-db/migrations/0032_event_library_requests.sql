-- Existing event runs and claims stay intact; only new admissions use requests.
ALTER TABLE library_requests ADD COLUMN event_batch JSONB;
ALTER TABLE library_requests DROP CONSTRAINT library_requests_source_check;
ALTER TABLE library_requests ADD CONSTRAINT library_requests_source_check
    CHECK (source IN ('webhook','organizer','scheduled','event','manual','cron','event_batch'));
ALTER TABLE library_requests DROP CONSTRAINT library_requests_scope_kind_check;
ALTER TABLE library_requests ADD CONSTRAINT library_requests_scope_kind_check
    CHECK (scope_kind IN ('subtree','directory','selection'));
ALTER TABLE library_requests DROP CONSTRAINT library_request_origin;
ALTER TABLE library_requests ADD CONSTRAINT library_request_origin CHECK (
    (source='webhook' AND caller_id IS NOT NULL AND organizer_request_id IS NULL) OR
    (source='organizer' AND caller_id IS NULL AND organizer_request_id IS NOT NULL AND organizer_request_id=id) OR
    (source IN ('scheduled','event','manual','cron','event_batch') AND caller_id IS NULL AND organizer_request_id IS NULL)
);
ALTER TABLE library_requests DROP CONSTRAINT library_request_policy;
ALTER TABLE library_requests ADD CONSTRAINT library_request_policy CHECK (
    (source IN ('webhook','organizer','manual','cron') AND scope_kind='subtree' AND actions='upsert') OR
    (source IN ('scheduled','event') AND scope_kind='directory') OR
    (source='event_batch' AND scope_kind='selection' AND actions='upsert')
);
ALTER TABLE library_requests ADD CONSTRAINT library_request_event_batch CHECK (
    (source='event_batch' AND event_batch IS NOT NULL AND jsonb_typeof(event_batch)='object'
        AND target->>'relative_path'='' AND target->>'directory_id'=target->'binding'->>'root_id') OR
    (source<>'event_batch' AND event_batch IS NULL)
);
CREATE UNIQUE INDEX library_requests_event_key_idx ON library_requests(task_id,idempotency_key)
    WHERE source='event_batch';
CREATE UNIQUE INDEX library_requests_event_pending_idx ON library_requests(task_id)
    WHERE source='event_batch' AND status NOT IN ('succeeded','failed','cancelled');
-- run_generation already fences newer arrivals. It is now claimable before a run exists.
ALTER TABLE task_event_jobs ADD COLUMN library_request_id UUID REFERENCES library_requests(id) ON DELETE RESTRICT;
CREATE INDEX task_event_jobs_library_idx ON task_event_jobs(library_request_id)
    WHERE library_request_id IS NOT NULL;

ALTER TABLE sync_runs DROP CONSTRAINT sync_runs_scope_kind_check;
ALTER TABLE sync_runs ADD CONSTRAINT sync_runs_scope_kind_check CHECK (scope_kind IN ('subtree','directory','selection'));
ALTER TABLE sync_runs DROP CONSTRAINT sync_runs_requested_target_check;
ALTER TABLE sync_runs ADD CONSTRAINT sync_runs_requested_target_check CHECK (
    requested_target_id IS NULL OR (scope_path IS NOT NULL AND (
        (mode='PATH_TRIGGER' AND (
            (scope_kind='subtree' AND scope_path<>'' AND requested_target_id ~ '^[1-9][0-9]{0,18}$') OR
            (scope_kind='directory' AND requested_target_id ~ '^(0|[1-9][0-9]{0,18})$'))) OR
        (mode IN ('FULL','INCREMENTAL') AND scope_kind='subtree'
            AND requested_target_id ~ '^(0|[1-9][0-9]{0,18})$' AND (mode<>'INCREMENTAL' OR scope_path='')) OR
        (mode='EVENT' AND scope_kind='selection' AND scope_path=''
            AND requested_target_id ~ '^(0|[1-9][0-9]{0,18})$')
    ))
);
ALTER TABLE sync_runs ADD CONSTRAINT sync_runs_selection_scope CHECK (
    scope_kind<>'selection' OR (mode='EVENT' AND requested_target_id IS NOT NULL AND scope_path='')
);
