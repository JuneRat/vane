-- A manual naming policy needs no default destination. Inboxes always have one.
ALTER TABLE organizer_rules
    ALTER COLUMN target_dir_id DROP NOT NULL,
    ALTER COLUMN target_dir_path DROP NOT NULL,
    ADD CONSTRAINT organizer_optional_archive CHECK (
        (target_dir_id IS NOT NULL AND target_dir_path IS NOT NULL)
        OR (target_dir_id IS NULL AND target_dir_path IS NULL AND source_dir_id IS NULL
            AND trash_dir_id IS NULL AND config_json->>'append_folder' IS NULL)
    );
