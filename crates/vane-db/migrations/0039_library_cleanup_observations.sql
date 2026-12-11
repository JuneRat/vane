-- FULL and directory reconciliation share one durable observation identity.
-- Preserve every existing directory grace row and its original timestamps.
CREATE TABLE library_cleanup_observations (
    run_id UUID PRIMARY KEY REFERENCES sync_runs(id) ON DELETE CASCADE,
    snapshot JSONB NOT NULL CHECK (jsonb_typeof(snapshot)='object'),
    directory_id TEXT CHECK (directory_id ~ '^(0|[1-9][0-9]{0,18})$'),
    completed_at TIMESTAMPTZ,
    CHECK (completed_at IS NULL OR directory_id IS NOT NULL)
);
INSERT INTO library_cleanup_observations(run_id,snapshot,directory_id,completed_at)
SELECT o.request_id,jsonb_build_object('binding',q.target->'binding','scope',q.scope_kind,'path',q.target->>'relative_path'),
       q.target->>'directory_id',o.completed_at
FROM library_observations o JOIN library_requests q ON q.id=o.request_id
WHERE o.state='complete';
ALTER TABLE library_missing DROP CONSTRAINT library_missing_last_observation_id_fkey;
ALTER TABLE library_missing ADD CONSTRAINT library_missing_last_observation_id_fkey
    FOREIGN KEY(last_observation_id) REFERENCES library_cleanup_observations(run_id) ON DELETE RESTRICT;
