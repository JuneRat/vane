-- Business configuration generation, independent of run counters/watermarks.
ALTER TABLE sync_tasks ADD COLUMN library_generation BIGINT NOT NULL DEFAULT 1 CHECK (library_generation > 0);
CREATE FUNCTION bump_library_generation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.account_id,NEW.remote_root_id,NEW.remote_root_path,NEW.local_root,
        NEW.sync_options,NEW.max_component_bytes,NEW.fsync_files)
        IS DISTINCT FROM
       (OLD.account_id,OLD.remote_root_id,OLD.remote_root_path,OLD.local_root,
        OLD.sync_options,OLD.max_component_bytes,OLD.fsync_files) THEN
        NEW.library_generation := OLD.library_generation + 1;
    ELSE
        NEW.library_generation := OLD.library_generation;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER sync_tasks_library_generation BEFORE UPDATE ON sync_tasks
    FOR EACH ROW EXECUTE FUNCTION bump_library_generation();

CREATE TABLE library_clients (
    id UUID PRIMARY KEY,
    task_id UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE RESTRICT,
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 128),
    token_hash TEXT NOT NULL UNIQUE CHECK (token_hash ~ '^[a-f0-9]{64}$'),
    enabled BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX library_clients_task_idx ON library_clients(task_id,id);
CREATE TABLE library_requests (
    id UUID PRIMARY KEY,
    caller_id UUID NOT NULL REFERENCES library_clients(id) ON DELETE RESTRICT,
    task_id UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE RESTRICT,
    idempotency_key TEXT NOT NULL CHECK (octet_length(idempotency_key) BETWEEN 1 AND 128),
    format_version INTEGER NOT NULL DEFAULT 1 CHECK (format_version = 1),
    target JSONB NOT NULL CHECK (jsonb_typeof(target) = 'object'),
    status TEXT NOT NULL DEFAULT 'waiting' CHECK (status IN ('waiting','running','needs_review','succeeded','failed','cancelled')),
    issue TEXT,
    cancel_requested BOOLEAN NOT NULL DEFAULT false,
    run_id UUID UNIQUE REFERENCES sync_runs(id) ON DELETE RESTRICT,
    retry_after TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE(caller_id,idempotency_key),
    CHECK (run_id IS NULL OR run_id = id)
);
CREATE INDEX library_requests_due_idx ON library_requests(retry_after,id) WHERE status IN ('waiting','running');
CREATE INDEX library_requests_task_idx ON library_requests(task_id,id);
