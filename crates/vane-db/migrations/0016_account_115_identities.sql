-- Verified provider identity is separate from aliases and credential versions.
-- Existing accounts are bound only after a successful OpenAPI identity probe.
CREATE TABLE account_115_identities (
    account_id UUID PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    user_id VARCHAR(32) NOT NULL CHECK (user_id ~ '^[0-9]{1,32}$'),
    last_auth_session_id UUID,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
