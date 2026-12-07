-- Offline journal only. No application endpoint or worker enables live execution.
CREATE TABLE organizer_executions (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    preview_run_id UUID NOT NULL REFERENCES organizer_runs(id) ON DELETE RESTRICT,
    rule_id UUID NOT NULL REFERENCES organizer_rules(id) ON DELETE RESTRICT,
    environment TEXT NOT NULL DEFAULT 'OFFLINE' CHECK (environment = 'OFFLINE'),
    status TEXT NOT NULL CHECK (status IN ('PENDING','RUNNING','COMPLETED','CANCELLED','PAUSED_RATE_LIMIT','NEEDS_REVIEW','FAILED')),
    revision BIGINT NOT NULL DEFAULT 0 CHECK (revision >= 0),
    state_hash TEXT NOT NULL CHECK (state_hash ~ '^[a-f0-9]{64}$'),
    state_json JSONB NOT NULL CHECK (jsonb_typeof(state_json) = 'object'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
-- A preview is consumed once; repeated start cannot create another directory tree.
CREATE UNIQUE INDEX organizer_executions_preview_once_idx ON organizer_executions(preview_run_id);
CREATE INDEX organizer_executions_rule_idx ON organizer_executions(rule_id, created_at DESC, id DESC);
