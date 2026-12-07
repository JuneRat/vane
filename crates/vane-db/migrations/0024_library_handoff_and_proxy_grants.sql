-- Organizer completion shares the durable library queue and fixed run identity.
ALTER TABLE library_requests ALTER COLUMN caller_id DROP NOT NULL;
ALTER TABLE library_requests ADD COLUMN organizer_request_id UUID UNIQUE
    REFERENCES organizer_sync_requests(id) ON DELETE RESTRICT;
ALTER TABLE library_requests ADD CONSTRAINT library_request_origin CHECK (
    (caller_id IS NOT NULL AND organizer_request_id IS NULL) OR
    (caller_id IS NULL AND organizer_request_id IS NOT NULL AND organizer_request_id = id)
);

-- A stopped or uncertain organizer retains its affected library claims.
CREATE TABLE organizer_task_claims (
    execution_id UUID NOT NULL REFERENCES organizer_executions(id) ON DELETE RESTRICT,
    task_id UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE RESTRICT,
    PRIMARY KEY (execution_id,task_id)
);
CREATE INDEX organizer_task_claims_task_idx ON organizer_task_claims(task_id);
CREATE TABLE organizer_claim_scopes (
    execution_id UUID PRIMARY KEY REFERENCES organizer_executions(id) ON DELETE RESTRICT,
    account_id UUID NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    root_id TEXT NOT NULL,
    root_path TEXT NOT NULL CHECK (left(root_path,1)='/')
);
CREATE INDEX organizer_claim_scopes_account_idx ON organizer_claim_scopes(account_id);

-- Each proxy has a separately revocable credential and explicit instance scope.
CREATE TABLE proxy_grants (
    node_id TEXT PRIMARY KEY CHECK (node_id ~ '^[A-Za-z0-9._-]{1,64}$'),
    token_hash TEXT NOT NULL UNIQUE CHECK (token_hash ~ '^[a-f0-9]{64}$'),
    enabled BOOLEAN NOT NULL DEFAULT true,
    generation BIGINT NOT NULL DEFAULT 1 CHECK (generation > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE proxy_grant_servers (
    node_id TEXT NOT NULL REFERENCES proxy_grants(node_id) ON DELETE RESTRICT,
    server_id UUID NOT NULL REFERENCES media_servers(id) ON DELETE RESTRICT,
    PRIMARY KEY (node_id,server_id)
);
