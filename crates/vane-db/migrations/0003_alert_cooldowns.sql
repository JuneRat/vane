-- A deadline is both the short dispatch lease and, after acknowledgment,
-- the longer reminder cooldown. NULL means eligible on the next poll.
ALTER TABLE accounts
    ADD COLUMN expiry_alert_after TIMESTAMPTZ,
    ADD COLUMN reauth_alert_after TIMESTAMPTZ;

ALTER TABLE sync_tasks ADD COLUMN pending_alert_after TIMESTAMPTZ;
