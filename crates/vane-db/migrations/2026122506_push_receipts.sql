-- A claim survives disconnects and restarts. No original link or bearer material.
CREATE TABLE push_receipts (
    key_id uuid NOT NULL,
    request_hash bytea NOT NULL,
    content_hash bytea NOT NULL,
    result jsonb,
    PRIMARY KEY (key_id, request_hash)
);
