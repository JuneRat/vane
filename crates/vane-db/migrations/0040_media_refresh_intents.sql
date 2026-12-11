-- One coalesced refresh per existing task/instance binding. No historical data
-- is rewritten or backfilled; pre-0040 runs retain their original records.
CREATE TABLE media_refresh_intents (
    id UUID PRIMARY KEY DEFAULT uuidv7(),
    task_id UUID NOT NULL,
    media_server_id UUID NOT NULL,
    generation UUID NOT NULL,
    settled_generation UUID,
    sending_generation UUID,
    sending_at TIMESTAMPTZ,
    first_pending_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    due_at TIMESTAMPTZ NOT NULL,
    retry_at TIMESTAMPTZ,
    covered_before TIMESTAMPTZ,
    last_result VARCHAR(16) NOT NULL DEFAULT 'pending'
        CHECK (last_result IN ('pending','accepted','retry','rejected','unknown')),
    UNIQUE (task_id, media_server_id),
    FOREIGN KEY (task_id, media_server_id)
        REFERENCES task_media_servers(task_id, media_server_id) ON DELETE CASCADE,
    CHECK ((sending_generation IS NULL) = (sending_at IS NULL)),
    CHECK (generation <> '00000000-0000-0000-0000-000000000000'::uuid),
    CHECK (settled_generation <> '00000000-0000-0000-0000-000000000000'::uuid),
    CHECK (sending_generation <> '00000000-0000-0000-0000-000000000000'::uuid)
);
CREATE INDEX media_refresh_due ON media_refresh_intents(due_at, id)
    WHERE generation IS DISTINCT FROM settled_generation;
