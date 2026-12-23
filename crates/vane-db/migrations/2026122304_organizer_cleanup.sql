ALTER TABLE public.organizer_rules
    DROP CONSTRAINT organizer_manual_policy,
    ADD CONSTRAINT organizer_manual_cleanup CHECK (source_dir_id IS NOT NULL OR
        ((trash_dir_id IS NULL OR config_json->>'cleanup_mode' = 'MOVE_TO_TRASH_DIR')
         AND config_json->>'check_minutes' IS NULL
         AND COALESCE(config_json->>'auto_execute', 'false') = 'false'));
