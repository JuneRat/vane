-- Global application settings are managed by the Admin API. Startup values
-- remain fallbacks; no credentials or per-account configuration belong here.
CREATE TABLE application_settings (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    key VARCHAR(64) NOT NULL UNIQUE,
    value TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
