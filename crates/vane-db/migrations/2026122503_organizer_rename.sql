-- A verified in-place rename may upsert one directory, including a task root.
ALTER TABLE library_requests DROP CONSTRAINT library_request_policy,
    ADD CONSTRAINT library_request_scope_policy CHECK (
        (source IN ('webhook','organizer','manual','cron') AND scope_kind='subtree' AND actions='upsert')
        OR (source='organizer' AND scope_kind='directory' AND actions='upsert')
        OR (source IN ('scheduled','event') AND scope_kind='directory')
        OR (source='event_batch' AND scope_kind='selection' AND actions='upsert')
    );
