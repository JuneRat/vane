-- Explicit retries preserve old requests and their exact targets. No old row is rewritten.
CREATE TABLE library_request_retries (
    request_id UUID PRIMARY KEY REFERENCES library_requests(id) ON DELETE RESTRICT,
    original_request_id UUID NOT NULL REFERENCES library_requests(id) ON DELETE RESTRICT,
    task_id UUID NOT NULL REFERENCES sync_tasks(id) ON DELETE RESTRICT,
    idempotency_key TEXT NOT NULL CHECK (octet_length(idempotency_key) BETWEEN 1 AND 128),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE(task_id, idempotency_key),
    CHECK(request_id <> original_request_id)
);
CREATE INDEX library_request_retries_original_idx ON library_request_retries(original_request_id);
