-- Independent source, scope and action policy. Existing requests retain R1/R2 semantics.
ALTER TABLE library_requests ADD COLUMN source TEXT NOT NULL DEFAULT 'webhook'
    CHECK (source IN ('webhook','organizer','scheduled','event'));
UPDATE library_requests SET source='organizer' WHERE organizer_request_id IS NOT NULL;
ALTER TABLE library_requests ADD COLUMN scope_kind TEXT NOT NULL DEFAULT 'subtree'
    CHECK (scope_kind IN ('subtree','directory'));
ALTER TABLE library_requests ADD COLUMN actions TEXT NOT NULL DEFAULT 'upsert'
    CHECK (actions IN ('upsert','reconcile'));
ALTER TABLE library_requests DROP CONSTRAINT library_request_origin;
ALTER TABLE library_requests ADD CONSTRAINT library_request_origin CHECK (
    (source='webhook' AND caller_id IS NOT NULL AND organizer_request_id IS NULL) OR
    (source='organizer' AND caller_id IS NULL AND organizer_request_id IS NOT NULL AND organizer_request_id=id) OR
    (source IN ('scheduled','event') AND caller_id IS NULL AND organizer_request_id IS NULL)
);
ALTER TABLE library_requests ADD CONSTRAINT library_request_policy CHECK (
    (source IN ('webhook','organizer') AND scope_kind='subtree' AND actions='upsert') OR
    (source IN ('scheduled','event') AND scope_kind='directory')
);
ALTER TABLE library_requests ADD CONSTRAINT library_request_cleanup_scope
    CHECK (actions<>'reconcile' OR scope_kind='directory');
CREATE UNIQUE INDEX library_requests_directory_active_idx ON library_requests
    (task_id,(target->>'directory_id')) WHERE source IN ('scheduled','event')
    AND status IN ('waiting','running');

CREATE TABLE library_observations (
    request_id UUID PRIMARY KEY REFERENCES library_requests(id) ON DELETE RESTRICT,
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    pages INTEGER NOT NULL DEFAULT 0 CHECK (pages BETWEEN 0 AND 251),
    next_offset BIGINT NOT NULL DEFAULT 0 CHECK (next_offset BETWEEN 0 AND 50000),
    total BIGINT CHECK (total BETWEEN 0 AND 50000),
    exhausted BOOLEAN NOT NULL DEFAULT false,
    state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open','complete','gap')),
    gap_reason TEXT,
    CHECK ((state='gap') = (gap_reason IS NOT NULL)),
    CHECK ((state='complete') = (completed_at IS NOT NULL)),
    CHECK (NOT exhausted OR (pages>0 AND total IS NOT NULL AND total=next_offset)),
    CHECK (state<>'complete' OR exhausted)
);
CREATE TABLE library_observation_objects (
    request_id UUID NOT NULL REFERENCES library_observations(request_id) ON DELETE RESTRICT,
    file_id TEXT NOT NULL CHECK (file_id ~ '^[1-9][0-9]*$'),
    facts JSONB NOT NULL CHECK (jsonb_typeof(facts)='object'),
    PRIMARY KEY (request_id,file_id)
);
CREATE TABLE library_coverage (
    task_id UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE RESTRICT,
    directory_id TEXT NOT NULL CHECK (directory_id ~ '^(0|[1-9][0-9]*)$'),
    binding_generation BIGINT NOT NULL CHECK (binding_generation>0),
    relative_path TEXT NOT NULL,
    request_id UUID REFERENCES library_requests(id) ON DELETE RESTRICT,
    last_attempt_at TIMESTAMPTZ,
    last_complete_at TIMESTAMPTZ,
    next_due TIMESTAMPTZ NOT NULL DEFAULT now(),
    issue TEXT,
    event_hint BOOLEAN NOT NULL DEFAULT false,
    PRIMARY KEY (task_id,directory_id)
);
CREATE INDEX library_coverage_rotation_idx ON library_coverage(next_due,task_id,directory_id);
-- Missing grace belongs to the observed identity, independent of old mode counters.
CREATE TABLE library_missing (
    media_file_id UUID PRIMARY KEY REFERENCES media_files(id) ON DELETE RESTRICT,
    binding_generation BIGINT NOT NULL CHECK (binding_generation>0),
    first_missing_at TIMESTAMPTZ NOT NULL,
    last_observation_id UUID NOT NULL REFERENCES library_observations(request_id) ON DELETE RESTRICT,
    observations INTEGER NOT NULL CHECK (observations>0)
);

-- Cleanup-affecting policy changes invalidate previously accepted observations.
CREATE OR REPLACE FUNCTION bump_library_generation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.account_id,NEW.remote_root_id,NEW.remote_root_path,NEW.local_root,
        NEW.sync_options,NEW.max_component_bytes,NEW.fsync_files,NEW.soft_delete_scans,NEW.delete_budget_config)
        IS DISTINCT FROM
       (OLD.account_id,OLD.remote_root_id,OLD.remote_root_path,OLD.local_root,
        OLD.sync_options,OLD.max_component_bytes,OLD.fsync_files,OLD.soft_delete_scans,OLD.delete_budget_config) THEN
        NEW.library_generation := OLD.library_generation + 1;
    ELSE
        NEW.library_generation := OLD.library_generation;
    END IF;
    RETURN NEW;
END;
$$;
CREATE INDEX media_files_remote_parent_idx ON media_files(task_id,(regexp_replace(remote_rel_path,'(^|/)[^/]+$','')))
    WHERE status<>'DELETED';

-- Persist scope independently of the transient cursor and legacy mode adapter.
ALTER TABLE sync_runs ADD COLUMN scope_kind TEXT NOT NULL DEFAULT 'subtree'
    CHECK (scope_kind IN ('subtree','directory'));
ALTER TABLE sync_runs DROP CONSTRAINT sync_runs_requested_target_check;
ALTER TABLE sync_runs ADD CONSTRAINT sync_runs_requested_target_check CHECK (
    requested_target_id IS NULL OR
    (mode='PATH_TRIGGER' AND scope_path IS NOT NULL AND (
        (scope_kind='subtree' AND scope_path<>'' AND requested_target_id ~ '^[1-9][0-9]{0,18}$') OR
        (scope_kind='directory' AND requested_target_id ~ '^(0|[1-9][0-9]{0,18})$')
    ))
);
ALTER TABLE sync_runs ADD CONSTRAINT sync_runs_directory_scope CHECK (
    scope_kind<>'directory' OR (mode='PATH_TRIGGER' AND requested_target_id IS NOT NULL AND scope_path IS NOT NULL)
);
