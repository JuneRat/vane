CREATE TABLE task_event_totals (
    task_id UUID PRIMARY KEY REFERENCES sync_tasks(id) ON DELETE CASCADE,
    batches NUMERIC NOT NULL DEFAULT 0 CHECK (batches >= 0),
    directory_requests NUMERIC NOT NULL DEFAULT 0 CHECK (directory_requests >= 0),
    merged_reconciliations NUMERIC NOT NULL DEFAULT 0 CHECK (merged_reconciliations >= 0)
);

CREATE FUNCTION vane_event_count(stats JSONB, field_name TEXT) RETURNS NUMERIC
LANGUAGE SQL IMMUTABLE AS $$
    SELECT CASE WHEN stats->>field_name ~ '^[0-9]{1,38}$'
        THEN (stats->>field_name)::numeric ELSE 0 END
$$;

INSERT INTO task_event_totals(task_id,batches,directory_requests,merged_reconciliations)
SELECT task_id,COUNT(*),SUM(vane_event_count(stats,'directory_requests')),
    SUM(CASE WHEN status='COMPLETED' THEN vane_event_count(stats,'event_merged') ELSE 0 END)
FROM sync_runs WHERE mode='EVENT' GROUP BY task_id;

-- Positive deltas and first completion commit in the same transaction as the
-- audit row. Deleting audit rows never reverses lifetime counters.
CREATE FUNCTION vane_record_event_totals() RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE requests_delta NUMERIC; merged_delta NUMERIC; batch_delta INTEGER;
BEGIN
    IF NEW.mode <> 'EVENT' THEN RETURN NEW; END IF;
    IF lower(TG_OP)='insert' THEN
        batch_delta := 1;
        requests_delta := vane_event_count(NEW.stats,'directory_requests');
        merged_delta := CASE WHEN NEW.status='COMPLETED' THEN vane_event_count(NEW.stats,'event_merged') ELSE 0 END;
    ELSE
        batch_delta := 0;
        requests_delta := GREATEST(vane_event_count(NEW.stats,'directory_requests')-vane_event_count(OLD.stats,'directory_requests'),0);
        merged_delta := CASE WHEN NEW.status='COMPLETED' THEN
            GREATEST(vane_event_count(NEW.stats,'event_merged')-CASE WHEN OLD.status='COMPLETED' THEN vane_event_count(OLD.stats,'event_merged') ELSE 0 END,0)
            ELSE 0 END;
    END IF;
    INSERT INTO task_event_totals(task_id,batches,directory_requests,merged_reconciliations)
        VALUES(NEW.task_id,batch_delta,requests_delta,merged_delta)
    ON CONFLICT(task_id) DO UPDATE SET batches=task_event_totals.batches+EXCLUDED.batches,
        directory_requests=task_event_totals.directory_requests+EXCLUDED.directory_requests,
        merged_reconciliations=task_event_totals.merged_reconciliations+EXCLUDED.merged_reconciliations;
    RETURN NEW;
END
$$;
CREATE TRIGGER sync_runs_event_totals AFTER INSERT OR UPDATE OF stats,status ON sync_runs
    FOR EACH ROW EXECUTE FUNCTION vane_record_event_totals();
CREATE INDEX sync_runs_retention_idx ON sync_runs(finished_at,id) WHERE finished_at IS NOT NULL;
