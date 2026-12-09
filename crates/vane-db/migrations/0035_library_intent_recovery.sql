-- Explicit current-layout settlement; old intent evidence is retained verbatim.
-- Audit identities survive ordinary resource retirement and history removal.
CREATE TABLE library_intent_dispositions (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    epoch UUID NOT NULL,
    media_file_id UUID NOT NULL,
    task_id UUID NOT NULL,
    expected_row_version BIGINT NOT NULL CHECK (expected_row_version > 0 AND expected_row_version < 9223372036854775807),
    closed_row_version BIGINT NOT NULL CHECK (closed_row_version = expected_row_version + 1),
    review_hash TEXT NOT NULL CHECK (review_hash ~ '^[0-9a-f]{64}$'),
    policy_hash TEXT NOT NULL CHECK (policy_hash ~ '^[0-9a-f]{64}$'),
    basis JSONB NOT NULL CHECK (jsonb_typeof(basis) = 'object'),
    disposition JSONB NOT NULL CHECK (disposition->>'version' = '1'),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE(media_file_id, expected_row_version)
);
CREATE INDEX library_intent_dispositions_epoch_file ON library_intent_dispositions(epoch,media_file_id,expected_row_version DESC);
CREATE FUNCTION preserve_library_intent_disposition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'local intent disposition audit is immutable';
END;
$$;
CREATE TRIGGER preserve_library_intent_disposition BEFORE UPDATE OR DELETE ON library_intent_dispositions
    FOR EACH ROW EXECUTE FUNCTION preserve_library_intent_disposition();
