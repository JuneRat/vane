-- Separate live KEEP journals from the offline harness; never promote old rows.
ALTER TABLE organizer_executions DROP CONSTRAINT organizer_executions_environment_check;
ALTER TABLE organizer_executions ADD CONSTRAINT organizer_executions_environment_check
    CHECK (environment IN ('OFFLINE', 'OPEN115'));
ALTER TABLE organizer_executions ADD COLUMN cancel_requested BOOLEAN NOT NULL DEFAULT false;

-- Append each committed state in the same transaction as its CAS checkpoint.
CREATE TABLE organizer_execution_checkpoints (
    execution_id UUID NOT NULL REFERENCES organizer_executions(id) ON DELETE RESTRICT,
    revision BIGINT NOT NULL CHECK (revision >= 0),
    status TEXT NOT NULL CHECK (status IN ('PENDING','RUNNING','COMPLETED','CANCELLED','PAUSED_RATE_LIMIT','NEEDS_REVIEW','FAILED')),
    state_hash TEXT NOT NULL CHECK (state_hash ~ '^[a-f0-9]{64}$'),
    detail_json JSONB NOT NULL CHECK (jsonb_typeof(detail_json) = 'object'),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (execution_id, revision)
);
-- Historical offline rows retain their current snapshot; earlier revisions cannot be reconstructed.
INSERT INTO organizer_execution_checkpoints(execution_id, revision, status, state_hash, detail_json)
    SELECT id, revision, status, state_hash, state_json FROM organizer_executions;

CREATE TABLE organizer_execution_controls (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    execution_id UUID NOT NULL REFERENCES organizer_executions(id) ON DELETE RESTRICT,
    kind TEXT NOT NULL CHECK (kind IN ('CANCEL_REQUESTED', 'RESUME_REQUESTED')),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX organizer_execution_controls_order_idx
    ON organizer_execution_controls(execution_id, recorded_at, id);
