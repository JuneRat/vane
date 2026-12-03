-- Stable task-scoped managed-file catalog pagination.
CREATE INDEX media_files_task_catalog_idx ON media_files (task_id, id);
