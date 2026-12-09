-- Fresh same-identity authorization within one held restore epoch.
-- Historical evidence is retained independently of resource deletion.
CREATE TABLE credential_recovery_authorizations (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    format_version SMALLINT NOT NULL DEFAULT 1 CHECK (format_version = 1),
    epoch UUID NOT NULL,
    account_id UUID NOT NULL,
    auth_session_id UUID NOT NULL,
    token_version BIGINT NOT NULL CHECK (token_version > 0),
    user_id TEXT NOT NULL CHECK (user_id ~ '^[0-9]{1,32}$'),
    credential_digest TEXT NOT NULL CHECK (credential_digest ~ '^[0-9a-f]{64}$'),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (epoch,account_id,auth_session_id),
    UNIQUE (account_id,token_version)
);
CREATE INDEX credential_recovery_authorizations_current ON credential_recovery_authorizations(epoch,account_id,token_version DESC);
CREATE FUNCTION preserve_credential_recovery_authorization() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'recovery authorization audit is immutable';
END;
$$;
CREATE TRIGGER preserve_credential_recovery_authorization BEFORE UPDATE OR DELETE ON credential_recovery_authorizations
    FOR EACH ROW EXECUTE FUNCTION preserve_credential_recovery_authorization();
