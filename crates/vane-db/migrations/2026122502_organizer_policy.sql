-- Existing standalone rules and immutable execution snapshots remain unchanged.
ALTER TABLE public.organizer_rules
    ADD COLUMN policy_id uuid REFERENCES public.organizer_rules(id),
    ADD CONSTRAINT organizer_inbox_policy CHECK (
        policy_id IS NULL OR (source_dir_id IS NOT NULL AND policy_id <> id)
    );
CREATE INDEX organizer_inbox_policy_idx ON public.organizer_rules(policy_id)
    WHERE policy_id IS NOT NULL AND retired_at IS NULL;
