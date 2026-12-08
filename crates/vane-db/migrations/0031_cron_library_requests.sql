-- Preserve existing runs. Only new cron triggers enter the request dispatcher.
ALTER TABLE sync_tasks ADD COLUMN incremental_schedule_generation UUID NOT NULL DEFAULT uuidv7();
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
    IF (NEW.incremental_cron_expr,NEW.enabled,NEW.retired_at,NEW.library_generation)
        IS DISTINCT FROM
       (OLD.incremental_cron_expr,OLD.enabled,OLD.retired_at,OLD.library_generation) THEN
        NEW.incremental_schedule_generation := uuidv7();
    ELSE
        NEW.incremental_schedule_generation := OLD.incremental_schedule_generation;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TABLE library_cron_cursors (
    task_id UUID PRIMARY KEY REFERENCES sync_tasks(id) ON DELETE RESTRICT,
    generation UUID NOT NULL CHECK (generation<>'00000000-0000-0000-0000-000000000000'),
    expression TEXT NOT NULL CHECK (octet_length(expression) BETWEEN 1 AND 256),
    advanced_at BIGINT NOT NULL CHECK (advanced_at>0),
    next_due BIGINT CHECK (next_due>advanced_at)
);

ALTER TABLE library_requests ADD COLUMN cron_trigger JSONB;
ALTER TABLE library_requests DROP CONSTRAINT library_requests_source_check;
ALTER TABLE library_requests ADD CONSTRAINT library_requests_source_check
    CHECK (source IN ('webhook','organizer','scheduled','event','manual','cron'));
ALTER TABLE library_requests DROP CONSTRAINT library_request_origin;
ALTER TABLE library_requests ADD CONSTRAINT library_request_origin CHECK (
    (source='webhook' AND caller_id IS NOT NULL AND organizer_request_id IS NULL) OR
    (source='organizer' AND caller_id IS NULL AND organizer_request_id IS NOT NULL AND organizer_request_id=id) OR
    (source IN ('scheduled','event','manual','cron') AND caller_id IS NULL AND organizer_request_id IS NULL)
);
ALTER TABLE library_requests DROP CONSTRAINT library_request_policy;
ALTER TABLE library_requests ADD CONSTRAINT library_request_policy CHECK (
    (source IN ('webhook','organizer','manual','cron') AND scope_kind='subtree' AND actions='upsert') OR
    (source IN ('scheduled','event') AND scope_kind='directory')
);
ALTER TABLE library_requests ADD CONSTRAINT library_request_cron_trigger CHECK (
    (source='cron' AND cron_trigger IS NOT NULL AND jsonb_typeof(cron_trigger)='object'
        AND target->>'relative_path'='' AND target->>'directory_id'=target->'binding'->>'root_id') OR
    (source<>'cron' AND cron_trigger IS NULL)
);
CREATE UNIQUE INDEX library_requests_cron_key_idx ON library_requests(task_id,idempotency_key)
    WHERE source='cron';
CREATE UNIQUE INDEX library_requests_cron_pending_idx ON library_requests(task_id)
    WHERE source='cron' AND status NOT IN ('succeeded','failed','cancelled');
