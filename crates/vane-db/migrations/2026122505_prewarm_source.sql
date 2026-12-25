-- Stable for the lifetime of one replacement, including subsequent touch_seen.
ALTER TABLE prewarm_targets ADD COLUMN source_version bigint CHECK (source_version > 0);
