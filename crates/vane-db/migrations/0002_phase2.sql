-- Vane Phase 2 schema additions (docs/database.md §2.2, §2.4, PostgreSQL 18).
--
-- Pure `ALTER TABLE ... ADD COLUMN`: every new column is either nullable or
-- carries a default, so Phase 1 rows are rewritten in place (no table rewrite,
-- no data loss) and stay readable while the application rolls over. Covered by
-- the `#[ignore]` integration test that applies 0001 only, inserts Phase 1
-- rows, then upgrades and reads them back through the new repositories.

-- 2.2 account_quota_states -----------------------------------------------
-- PlaybackBreaker cooldown (physically isolated from the sync / refresh
-- channels; written only through `accounts::set_playback_cooldown`) and the
-- QPM/QPH + daily-traffic window snapshot persisted by the Phase 2 limiter.
ALTER TABLE account_quota_states
    ADD COLUMN playback_cooldown_until TIMESTAMPTZ,
    ADD COLUMN window_snapshot         JSONB NOT NULL DEFAULT '{}'::jsonb;

-- 2.4 sync_tasks ----------------------------------------------------------
-- Flat reverse-chronological incremental sync (P2-1.3): the newest `user_utime`
-- seen by a finished incremental run (advances monotonically, never regresses)
-- and the optional schedule for incremental runs, normalised exactly like
-- `cron_expr` (5-field expressions get the seconds field prefixed).
ALTER TABLE sync_tasks
    ADD COLUMN incremental_watermark  TIMESTAMPTZ,
    ADD COLUMN incremental_cron_expr  VARCHAR(64);
