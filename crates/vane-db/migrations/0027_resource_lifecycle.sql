-- Permanent retirement retains ownership, routing and all recovery references.
ALTER TABLE sync_tasks ADD COLUMN retired_at TIMESTAMPTZ;
ALTER TABLE sync_tasks ADD CONSTRAINT sync_task_retired_disabled CHECK (retired_at IS NULL OR NOT enabled);
ALTER TABLE organizer_rules ADD COLUMN enabled BOOLEAN NOT NULL DEFAULT true;
ALTER TABLE organizer_rules ADD COLUMN retired_at TIMESTAMPTZ;
ALTER TABLE organizer_rules ADD CONSTRAINT organizer_rule_retired_disabled CHECK (retired_at IS NULL OR NOT enabled);
CREATE INDEX sync_tasks_retired_page_idx ON sync_tasks(id) WHERE retired_at IS NOT NULL;
CREATE INDEX organizer_rules_retired_page_idx ON organizer_rules(id) WHERE retired_at IS NOT NULL;

CREATE FUNCTION freeze_retired_resource() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.retired_at IS NOT NULL AND
       (to_jsonb(NEW)-ARRAY['updated_at','last_run_seq','incremental_watermark']) IS DISTINCT FROM
       (to_jsonb(OLD)-ARRAY['updated_at','last_run_seq','incremental_watermark']) THEN
        RAISE EXCEPTION 'retired resource is immutable' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER sync_tasks_retirement_guard BEFORE UPDATE ON sync_tasks
    FOR EACH ROW EXECUTE FUNCTION freeze_retired_resource();
CREATE TRIGGER organizer_rules_retirement_guard BEFORE UPDATE ON organizer_rules
    FOR EACH ROW EXECUTE FUNCTION freeze_retired_resource();

-- Serialize every final work/client insertion against retirement, including
-- internal event/scheduled/organizer producers and the run allocator.
CREATE FUNCTION guard_retired_task_admission() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE retirement TIMESTAMPTZ;
BEGIN
    SELECT retired_at INTO retirement FROM sync_tasks WHERE id=NEW.task_id FOR SHARE;
    IF retirement IS NOT NULL THEN
        RAISE EXCEPTION 'task is retired' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER library_client_retirement_guard BEFORE INSERT ON library_clients
    FOR EACH ROW EXECUTE FUNCTION guard_retired_task_admission();
CREATE TRIGGER library_request_retirement_guard BEFORE INSERT ON library_requests
    FOR EACH ROW EXECUTE FUNCTION guard_retired_task_admission();
CREATE TRIGGER sync_run_retirement_guard BEFORE INSERT ON sync_runs
    FOR EACH ROW EXECUTE FUNCTION guard_retired_task_admission();

-- Archive markers distinguish intentionally trimmed detail from corruption.
-- Identity/target/terminal summaries and all revision hashes remain intact.
ALTER TABLE library_observations ADD COLUMN details_archived_at TIMESTAMPTZ;
ALTER TABLE library_observations ADD CONSTRAINT observation_archive_complete
    CHECK (details_archived_at IS NULL OR state='complete');
ALTER TABLE organizer_execution_checkpoints ADD COLUMN details_archived_at TIMESTAMPTZ;
CREATE INDEX library_observations_archive_idx ON library_observations(completed_at,request_id)
    WHERE state='complete';

-- New grace/coverage cannot resurrect detail after an archive boundary.
CREATE FUNCTION guard_archived_observation_reference() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE archived TIMESTAMPTZ; reference UUID;
BEGIN
    IF TG_TABLE_NAME='library_missing' THEN reference:=NEW.last_observation_id;
    ELSE reference:=NEW.request_id; END IF;
    SELECT details_archived_at INTO archived FROM library_observations WHERE request_id=reference FOR SHARE;
    IF archived IS NOT NULL THEN
        RAISE EXCEPTION 'observation detail is archived' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER library_coverage_archive_guard BEFORE INSERT OR UPDATE OF request_id ON library_coverage
    FOR EACH ROW EXECUTE FUNCTION guard_archived_observation_reference();
CREATE TRIGGER library_missing_archive_guard BEFORE INSERT OR UPDATE OF last_observation_id ON library_missing
    FOR EACH ROW EXECUTE FUNCTION guard_archived_observation_reference();
