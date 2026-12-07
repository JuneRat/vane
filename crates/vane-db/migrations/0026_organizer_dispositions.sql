CREATE TABLE organizer_execution_dispositions (
    execution_id UUID PRIMARY KEY REFERENCES organizer_executions(id) ON DELETE RESTRICT,
    expected_revision BIGINT NOT NULL CHECK (expected_revision>=0),
    closed_revision BIGINT NOT NULL CHECK (closed_revision=expected_revision+1),
    journal_hash TEXT NOT NULL CHECK (journal_hash ~ '^[0-9a-f]{64}$'),
    disposition JSONB NOT NULL CHECK (jsonb_typeof(disposition)='object'),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
