-- Vane initial schema (docs/database.md §2, PostgreSQL 18).
--
-- Conventions:
--   * `uuidv7()` primary keys, `TIMESTAMPTZ` everywhere;
--   * status/type columns are VARCHAR(32) with literals validated against the
--     `vane-core` enums by `tests/literals.rs` — no ENUM/CHECK constraints;
--   * `[Phase 2 迁移新增]` columns are deliberately absent.

-- 2.1 accounts ---------------------------------------------------------------
CREATE TABLE accounts (
    id                        UUID PRIMARY KEY DEFAULT uuidv7(),
    created_at                TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at                TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    name                      VARCHAR(128) NOT NULL UNIQUE,
    driver_kind               VARCHAR(32) NOT NULL,
    status                    VARCHAR(32) NOT NULL,
    credentials_enc           BYTEA NOT NULL,
    token_version             BIGINT NOT NULL DEFAULT 1,
    refresh_token_expires_at  TIMESTAMPTZ NOT NULL,
    ip_scope                  VARCHAR(32) NOT NULL DEFAULT 'GLOBAL',
    quota_config              JSONB NOT NULL DEFAULT '{}'::jsonb
);

-- 2.2 account_quota_states (Phase 1 columns only) ----------------------------
CREATE TABLE account_quota_states (
    account_id             UUID PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
    created_at             TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at             TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    sync_cooldown_until    TIMESTAMPTZ,
    refresh_cooldown_until TIMESTAMPTZ
);

-- 2.3 media_servers ----------------------------------------------------------
CREATE TABLE media_servers (
    id               UUID PRIMARY KEY DEFAULT uuidv7(),
    created_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    name             VARCHAR(128) NOT NULL UNIQUE,
    server_kind      VARCHAR(32) NOT NULL,
    upstream_url     TEXT NOT NULL,
    api_key_enc      BYTEA NOT NULL,
    route_host       VARCHAR(255),
    listen_port      INTEGER,
    path_prefix_map  JSONB NOT NULL DEFAULT '[]'::jsonb,
    enabled          BOOLEAN NOT NULL DEFAULT TRUE
);
CREATE UNIQUE INDEX uq_media_servers_route_host
    ON media_servers (route_host) WHERE route_host IS NOT NULL;
CREATE UNIQUE INDEX uq_media_servers_listen_port
    ON media_servers (listen_port)
    WHERE route_host IS NULL AND listen_port IS NOT NULL;

-- 2.4 sync_tasks -------------------------------------------------------------
CREATE TABLE sync_tasks (
    id                    UUID PRIMARY KEY DEFAULT uuidv7(),
    created_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    name                  VARCHAR(128) NOT NULL UNIQUE,
    account_id            UUID NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    remote_root_id        VARCHAR(64) NOT NULL,
    remote_root_path      TEXT NOT NULL,
    local_root            TEXT NOT NULL UNIQUE,
    last_run_seq          BIGINT NOT NULL DEFAULT 0,
    delete_budget_config  JSONB NOT NULL DEFAULT '{}'::jsonb,
    soft_delete_scans     INTEGER NOT NULL DEFAULT 2,
    max_component_bytes   INTEGER NOT NULL DEFAULT 240,
    fsync_files           BOOLEAN NOT NULL DEFAULT FALSE,
    cron_expr             VARCHAR(64),
    enabled               BOOLEAN NOT NULL DEFAULT TRUE,
    UNIQUE (account_id, remote_root_id)
);

-- 2.5 task_media_servers -----------------------------------------------------
CREATE TABLE task_media_servers (
    task_id         UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
    media_server_id UUID NOT NULL REFERENCES media_servers(id) ON DELETE CASCADE,
    library_id      VARCHAR(128),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (task_id, media_server_id)
);

-- 2.6 cloud_dirs -------------------------------------------------------------
CREATE TABLE cloud_dirs (
    id                UUID PRIMARY KEY DEFAULT uuidv7(),
    created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    task_id           UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
    dir_id            VARCHAR(64) NOT NULL,
    parent_dir_id     VARCHAR(64),
    remote_rel_path   TEXT NOT NULL,
    remote_mtime      TIMESTAMPTZ,
    last_seen_run_seq BIGINT NOT NULL DEFAULT 0,
    UNIQUE (task_id, dir_id)
);

-- 2.8 sync_runs (audit table: no updated_at) ---------------------------------
CREATE TABLE sync_runs (
    id                   UUID PRIMARY KEY DEFAULT uuidv7(),
    created_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    task_id              UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
    run_seq              BIGINT NOT NULL,
    mode                 VARCHAR(32) NOT NULL,
    status               VARCHAR(32) NOT NULL,
    failed_dirs          INTEGER NOT NULL DEFAULT 0,
    baseline_video_count INTEGER NOT NULL DEFAULT 0,
    baseline_meta_count  INTEGER NOT NULL DEFAULT 0,
    bfs_checkpoint       JSONB,
    stats                JSONB NOT NULL DEFAULT '{}'::jsonb,
    error_summary        TEXT,
    started_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    finished_at          TIMESTAMPTZ,
    UNIQUE (task_id, run_seq)
);

-- 2.7 media_files ------------------------------------------------------------
CREATE TABLE media_files (
    id                    UUID PRIMARY KEY DEFAULT uuidv7(),
    created_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    task_id               UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
    account_id            UUID NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    driver_kind           VARCHAR(32) NOT NULL,
    file_id               VARCHAR(64) NOT NULL,
    play_key              VARCHAR(128),
    file_category         VARCHAR(32) NOT NULL,
    remote_rel_path       TEXT NOT NULL,
    local_rel_path        TEXT,
    pending_target_path   TEXT,
    size_bytes            BIGINT NOT NULL,
    sha1                  VARCHAR(64),
    remote_mtime          TIMESTAMPTZ,
    status                VARCHAR(32) NOT NULL,
    row_version           BIGINT NOT NULL DEFAULT 1,
    missing_scans         INTEGER NOT NULL DEFAULT 0,
    delete_protected      BOOLEAN NOT NULL DEFAULT FALSE,
    last_seen_run_seq     BIGINT NOT NULL DEFAULT 0,
    last_missing_run_seq  BIGINT NOT NULL DEFAULT 0,
    last_seen_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (task_id, file_id)
);
-- Every status that holds a path on disk reserves it within the task.
CREATE UNIQUE INDEX uq_media_files_owned_local_path
    ON media_files (task_id, local_rel_path)
    WHERE local_rel_path IS NOT NULL
      AND status IN ('ACTIVE', 'WRITING', 'MOVING', 'DELETE_FROZEN', 'CONFLICT_MOVE');
CREATE INDEX idx_media_files_task_status
    ON media_files (task_id, status);
CREATE INDEX idx_media_files_task_play_key
    ON media_files (task_id, play_key) WHERE play_key IS NOT NULL;
CREATE INDEX idx_media_files_task_sha1_size
    ON media_files (task_id, sha1, size_bytes) WHERE sha1 IS NOT NULL;
-- Playback hot path: covering partial index (§3.1); the predicate literal is
-- required so generic plans can prove the partial index applies.
CREATE INDEX idx_media_resolve_active
    ON media_files (driver_kind, play_key)
    INCLUDE (id, account_id, task_id, file_category, size_bytes)
    WHERE status = 'ACTIVE';

-- 2.9 pending_deletes (audit table: no updated_at) ---------------------------
CREATE TABLE pending_deletes (
    id                   UUID PRIMARY KEY DEFAULT uuidv7(),
    created_at           TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    task_id              UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE CASCADE,
    sync_run_id          UUID NOT NULL REFERENCES sync_runs(id) ON DELETE RESTRICT,
    sync_run_seq         BIGINT NOT NULL,
    media_file_id        UUID NOT NULL REFERENCES media_files(id) ON DELETE CASCADE,
    expected_row_version BIGINT NOT NULL,
    file_id              VARCHAR(64) NOT NULL,
    file_category        VARCHAR(32) NOT NULL,
    local_root_snapshot  TEXT NOT NULL,
    local_rel_path       TEXT NOT NULL,
    resolution           VARCHAR(32) NOT NULL,
    resolved_at          TIMESTAMPTZ
);
CREATE UNIQUE INDEX uq_pending_deletes_active_file
    ON pending_deletes (media_file_id) WHERE resolution = 'PENDING';

-- 2.10 sync_run_items (page-level BFS checkpoint staging) --------------------
CREATE TABLE sync_run_items (
    sync_run_id    UUID NOT NULL REFERENCES sync_runs(id) ON DELETE CASCADE,
    file_id        VARCHAR(64) NOT NULL,
    play_key       VARCHAR(128),
    file_category  VARCHAR(32) NOT NULL,
    remote_rel_path TEXT NOT NULL,
    size_bytes     BIGINT NOT NULL,
    sha1           VARCHAR(64),
    remote_mtime   TIMESTAMPTZ,
    PRIMARY KEY (sync_run_id, file_id)
);
