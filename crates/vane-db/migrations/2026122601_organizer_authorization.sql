-- Existing previews and journals remain readable for audit and explicit closure.
-- Only snapshots inserted under the new admission rules can be executed.
ALTER TABLE public.organizer_runs
    ADD COLUMN scoped_authorization boolean NOT NULL DEFAULT false;

-- An old global grant must never become permission to operate an inbox.
UPDATE public.organizer_rules
SET enabled = false, updated_at = now(),
    config_json = config_json - 'inbox_baseline'
WHERE source_dir_id IS NOT NULL AND config_json->>'auto_execute' = 'true';

DELETE FROM public.application_settings WHERE key = 'organizer_write';
