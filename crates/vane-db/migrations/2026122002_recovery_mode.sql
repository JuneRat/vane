-- Distinguish routine online maintenance pause from offline backup/disaster
-- recovery preparation so routine pause/resume never silently rebinds local
-- root identities or resets derived absence and subtree review state.
ALTER TABLE public.recovery_admission
    ADD COLUMN mode text NOT NULL DEFAULT 'maintenance'
    CONSTRAINT recovery_admission_mode_check CHECK (mode IN ('maintenance', 'recovery'));

-- Any pre-existing active hold may have originated from offline
-- `prepare-recovery`; keep it fail-closed in `recovery` mode until admitted.
UPDATE public.recovery_admission
   SET mode = 'recovery'
 WHERE held;
