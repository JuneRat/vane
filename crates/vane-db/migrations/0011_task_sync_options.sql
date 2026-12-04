-- Compatible defaults preserve existing sync behaviour; excluded managed files are retained.
ALTER TABLE sync_tasks ADD COLUMN sync_options JSONB NOT NULL DEFAULT '{}'::jsonb;
