-- Phase 3: nullable/defaulted columns preserve existing shared resolver behavior.
ALTER TABLE media_servers
    ADD COLUMN resolver_host VARCHAR(255),
    ADD COLUMN resolver_allow_cidrs JSONB NOT NULL DEFAULT '[]'::jsonb;

CREATE UNIQUE INDEX uq_media_servers_resolver_host
    ON media_servers (resolver_host) WHERE resolver_host IS NOT NULL;
