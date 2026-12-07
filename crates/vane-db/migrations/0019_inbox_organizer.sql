-- Inbox writes remain protocol-gated; these tables persist rules and previews.
CREATE TABLE organizer_rules (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    name TEXT NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 128),
    account_id UUID NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    source_dir_id TEXT NOT NULL CHECK (source_dir_id ~ '^[1-9][0-9]{0,18}$'),
    source_dir_path TEXT NOT NULL CHECK (left(source_dir_path, 1) = '/'),
    target_dir_id TEXT NOT NULL CHECK (target_dir_id ~ '^[1-9][0-9]{0,18}$'),
    target_dir_path TEXT NOT NULL CHECK (left(target_dir_path, 1) = '/'),
    trash_dir_id TEXT CHECK (trash_dir_id ~ '^[1-9][0-9]{0,18}$'),
    trash_dir_path TEXT CHECK (left(trash_dir_path, 1) = '/'),
    config_json JSONB NOT NULL CHECK (jsonb_typeof(config_json) = 'object'),
    auto_trigger_sync BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (source_dir_id <> target_dir_id),
    CHECK ((trash_dir_id IS NULL) = (trash_dir_path IS NULL)),
    CHECK (trash_dir_id IS NULL OR (trash_dir_id <> source_dir_id AND trash_dir_id <> target_dir_id)),
    CHECK (config_json->>'cleanup_mode' IS NOT NULL AND config_json->>'cleanup_mode' IN ('DELETE','MOVE_TO_TRASH_DIR','KEEP')),
    CHECK (config_json->>'cleanup_mode' <> 'MOVE_TO_TRASH_DIR' OR trash_dir_id IS NOT NULL)
);
CREATE INDEX organizer_rules_account_idx ON organizer_rules(account_id);

CREATE TABLE organizer_runs (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    rule_id UUID NOT NULL REFERENCES organizer_rules(id) ON DELETE CASCADE,
    mode TEXT NOT NULL CHECK (mode IN ('DRY_RUN','EXECUTE')),
    status TEXT NOT NULL CHECK (status IN ('PLANNED','RUNNING','COMPLETED','PARTIAL','PAUSED_RATE_LIMIT','FAILED')),
    plan_hash TEXT NOT NULL CHECK (plan_hash ~ '^[a-f0-9]{64}$'),
    plan_json JSONB NOT NULL CHECK (jsonb_typeof(plan_json) = 'object'),
    stats_json JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(stats_json) = 'object'),
    error_summary TEXT,
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ,
    CHECK (mode <> 'DRY_RUN' OR status = 'PLANNED')
);
CREATE INDEX organizer_runs_rule_recent_idx ON organizer_runs(rule_id, started_at DESC, id DESC);
