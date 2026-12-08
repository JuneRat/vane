-- Existing requests and run identities remain unchanged. Manual requests persist
-- their scan strategy and explicit one-shot disabled-task override.
ALTER TABLE library_requests ADD COLUMN manual_options JSONB;
ALTER TABLE library_requests DROP CONSTRAINT library_requests_source_check;
ALTER TABLE library_requests ADD CONSTRAINT library_requests_source_check
    CHECK (source IN ('webhook','organizer','scheduled','event','manual'));
ALTER TABLE library_requests DROP CONSTRAINT library_request_origin;
ALTER TABLE library_requests ADD CONSTRAINT library_request_origin CHECK (
    (source='webhook' AND caller_id IS NOT NULL AND organizer_request_id IS NULL) OR
    (source='organizer' AND caller_id IS NULL AND organizer_request_id IS NOT NULL AND organizer_request_id=id) OR
    (source IN ('scheduled','event','manual') AND caller_id IS NULL AND organizer_request_id IS NULL)
);
ALTER TABLE library_requests DROP CONSTRAINT library_request_policy;
ALTER TABLE library_requests ADD CONSTRAINT library_request_policy CHECK (
    (source IN ('webhook','organizer','manual') AND scope_kind='subtree' AND actions='upsert') OR
    (source IN ('scheduled','event') AND scope_kind='directory')
);
ALTER TABLE library_requests ADD CONSTRAINT library_request_manual_options CHECK (
    (source='manual' AND manual_options IS NOT NULL AND jsonb_typeof(manual_options)='object') OR
    (source<>'manual' AND manual_options IS NULL)
);
CREATE UNIQUE INDEX library_requests_manual_key_idx ON library_requests(task_id,idempotency_key)
    WHERE source='manual';

ALTER TABLE sync_runs DROP CONSTRAINT sync_runs_requested_target_check;
ALTER TABLE sync_runs ADD CONSTRAINT sync_runs_requested_target_check CHECK (
    requested_target_id IS NULL OR
    (scope_path IS NOT NULL AND (
        (mode='PATH_TRIGGER' AND (
            (scope_kind='subtree' AND scope_path<>'' AND requested_target_id ~ '^[1-9][0-9]{0,18}$') OR
            (scope_kind='directory' AND requested_target_id ~ '^(0|[1-9][0-9]{0,18})$'))) OR
        (mode IN ('FULL','INCREMENTAL') AND scope_kind='subtree'
            AND requested_target_id ~ '^(0|[1-9][0-9]{0,18})$'
            AND (mode<>'INCREMENTAL' OR scope_path=''))
    ))
);
