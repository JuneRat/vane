-- Preserve pending requests and immutable plans. Only explicit event work is scheduled.
ALTER TABLE public.organizer_checks ADD COLUMN attempts smallint NOT NULL DEFAULT 0;
UPDATE public.organizer_checks SET event_due=next_check
    WHERE stable_hash IS NOT NULL AND event_due IS NULL;
ALTER TABLE public.account_event_sources
    ADD COLUMN gap_start timestamptz, ADD COLUMN gap_end timestamptz;
UPDATE public.account_event_sources SET coverage_gap=true WHERE NOT enabled OR issue_code IS NOT NULL;
-- NULL with a pending flag means the previous failure has no proven scope.
ALTER TABLE public.sync_tasks ADD COLUMN catchup_dirs jsonb, ADD COLUMN catchup_at timestamptz;
UPDATE public.sync_tasks SET catchup_at=now() WHERE needs_output_catchup;
CREATE INDEX library_event_hints_idx ON public.library_coverage(task_id,next_due) WHERE event_hint;
