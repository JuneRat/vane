-- Bounded observations, independent of resumable checkpoints.
ALTER TABLE sync_runs ADD COLUMN progress JSONB NOT NULL DEFAULT '{}'::jsonb;
