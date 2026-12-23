-- Manual strategies bind their source to an immutable preview, never to a timer.
ALTER TABLE public.organizer_rules
    ALTER COLUMN source_dir_id DROP NOT NULL,
    ALTER COLUMN source_dir_path DROP NOT NULL,
    ADD CONSTRAINT organizer_rule_source_pair CHECK ((source_dir_id IS NULL) = (source_dir_path IS NULL)),
    ADD CONSTRAINT organizer_manual_policy CHECK (source_dir_id IS NOT NULL OR
        (trash_dir_id IS NULL AND config_json->>'cleanup_mode' = 'KEEP'
         AND config_json->>'check_minutes' IS NULL
         AND COALESCE(config_json->>'auto_execute', 'false') = 'false'));
