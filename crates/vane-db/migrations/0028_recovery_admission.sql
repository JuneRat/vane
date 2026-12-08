-- Restoring a database is an explicit maintenance operation. This latch is
-- armed before starting the restored core and survives every process restart.
CREATE TABLE recovery_admission (
    singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    epoch UUID NOT NULL,
    held BOOLEAN NOT NULL,
    prepared_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    admitted_at TIMESTAMPTZ,
    evidence_hash TEXT,
    CHECK ((held AND admitted_at IS NULL AND evidence_hash IS NULL) OR
           (NOT held AND admitted_at IS NOT NULL AND evidence_hash ~ '^[0-9a-f]{64}$'))
);
CREATE TABLE recovery_admission_audit (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    epoch UUID NOT NULL,
    action TEXT NOT NULL CHECK (action IN ('prepared','admitted')),
    evidence JSONB NOT NULL DEFAULT '{}'::jsonb,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE(epoch,action)
);
