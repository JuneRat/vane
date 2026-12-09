-- Retained encrypted-copy protocol. No account/file mutation or data backfill.
-- Receipts outlive account retirement; references only restrict audit deletion.
CREATE TABLE credential_recovery_preparations (
    id UUID PRIMARY KEY CHECK (id <> '00000000-0000-0000-0000-000000000000'),
    format_version SMALLINT NOT NULL DEFAULT 1 CHECK (format_version = 1),
    epoch UUID NOT NULL CHECK (epoch <> '00000000-0000-0000-0000-000000000000'),
    account_id UUID NOT NULL CHECK (account_id <> '00000000-0000-0000-0000-000000000000'),
    auth_session_id UUID NOT NULL,
    review_hash TEXT NOT NULL CHECK (review_hash ~ '^[0-9a-f]{64}$'),
    snapshot_hash TEXT NOT NULL CHECK (snapshot_hash ~ '^[0-9a-f]{64}$'),
    snapshot JSONB NOT NULL CHECK (jsonb_typeof(snapshot) = 'object' AND octet_length(snapshot::text) <= 2097152),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (id,account_id),
    FOREIGN KEY (epoch,account_id,auth_session_id) REFERENCES credential_recovery_authorizations(epoch,account_id,auth_session_id) ON DELETE RESTRICT
);
CREATE INDEX credential_recovery_preparations_account ON credential_recovery_preparations(account_id,id);

CREATE TABLE credential_recovery_archive_attempts (
    id UUID PRIMARY KEY CHECK (id <> '00000000-0000-0000-0000-000000000000'),
    format_version SMALLINT NOT NULL DEFAULT 1 CHECK (format_version = 1),
    preparation_id UUID NOT NULL,
    account_id UUID NOT NULL,
    epoch UUID NOT NULL,
    auth_session_id UUID NOT NULL,
    ordinal SMALLINT NOT NULL CHECK (ordinal >= 0 AND ordinal < 32),
    review_hash TEXT NOT NULL CHECK (review_hash ~ '^[0-9a-f]{64}$'),
    snapshot_hash TEXT NOT NULL CHECK (snapshot_hash ~ '^[0-9a-f]{64}$'),
    snapshot JSONB NOT NULL CHECK (jsonb_typeof(snapshot) = 'object' AND octet_length(snapshot::text) <= 2097152),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (preparation_id,ordinal),
    UNIQUE (id,preparation_id),
    FOREIGN KEY (preparation_id,account_id) REFERENCES credential_recovery_preparations(id,account_id) ON DELETE RESTRICT,
    FOREIGN KEY (epoch,account_id,auth_session_id) REFERENCES credential_recovery_authorizations(epoch,account_id,auth_session_id) ON DELETE RESTRICT
);

CREATE TABLE credential_recovery_completions (
    id UUID PRIMARY KEY CHECK (id <> '00000000-0000-0000-0000-000000000000'),
    format_version SMALLINT NOT NULL DEFAULT 1 CHECK (format_version = 1),
    preparation_id UUID NOT NULL UNIQUE,
    final_attempt_id UUID NOT NULL,
    account_id UUID NOT NULL,
    epoch UUID NOT NULL,
    auth_session_id UUID NOT NULL,
    review_hash TEXT NOT NULL CHECK (review_hash ~ '^[0-9a-f]{64}$'),
    snapshot_hash TEXT NOT NULL CHECK (snapshot_hash ~ '^[0-9a-f]{64}$'),
    snapshot JSONB NOT NULL CHECK (jsonb_typeof(snapshot) = 'object' AND octet_length(snapshot::text) <= 2097152),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    FOREIGN KEY (preparation_id,account_id) REFERENCES credential_recovery_preparations(id,account_id) ON DELETE RESTRICT,
    FOREIGN KEY (final_attempt_id,preparation_id) REFERENCES credential_recovery_archive_attempts(id,preparation_id) ON DELETE RESTRICT,
    FOREIGN KEY (epoch,account_id,auth_session_id) REFERENCES credential_recovery_authorizations(epoch,account_id,auth_session_id) ON DELETE RESTRICT
);

CREATE FUNCTION preserve_credential_recovery_disposition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'credential recovery disposition audit is immutable';
END;
$$;
CREATE TRIGGER preserve_credential_recovery_preparation BEFORE UPDATE OR DELETE ON credential_recovery_preparations
    FOR EACH ROW EXECUTE FUNCTION preserve_credential_recovery_disposition();
CREATE TRIGGER preserve_credential_recovery_archive_attempt BEFORE UPDATE OR DELETE ON credential_recovery_archive_attempts
    FOR EACH ROW EXECUTE FUNCTION preserve_credential_recovery_disposition();
CREATE TRIGGER preserve_credential_recovery_completion BEFORE UPDATE OR DELETE ON credential_recovery_completions
    FOR EACH ROW EXECUTE FUNCTION preserve_credential_recovery_disposition();
