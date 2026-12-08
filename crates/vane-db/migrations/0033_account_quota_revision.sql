-- Existing quota values remain unchanged. Their first persisted revision is 1.
ALTER TABLE accounts
    ADD COLUMN quota_revision BIGINT NOT NULL DEFAULT 1
    CHECK (quota_revision > 0);

-- All quota writers, including validated administrator patches, share the
-- database's ordering. Credentials, status and name changes do not advance it.
CREATE FUNCTION vane_bump_account_quota_revision() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.quota_config IS DISTINCT FROM OLD.quota_config THEN
        NEW.quota_revision := OLD.quota_revision + 1;
    ELSE
        NEW.quota_revision := OLD.quota_revision;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER account_quota_revision
BEFORE UPDATE ON accounts
FOR EACH ROW EXECUTE FUNCTION vane_bump_account_quota_revision();
