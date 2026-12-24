ALTER TABLE public.organizer_checks
    ADD COLUMN event_due timestamptz,
    ADD COLUMN checked_at timestamptz;
