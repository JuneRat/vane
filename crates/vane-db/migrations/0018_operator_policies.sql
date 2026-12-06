-- Operator policy values live in application_settings. Notification values are
-- versioned, AEAD-sealed envelopes bound to the setting UUID; other values are
-- validated JSON. Existing App ID values and migration checksums are unchanged.
CREATE FUNCTION bump_operator_policy_revision() RETURNS trigger AS $$
DECLARE setting_key TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        setting_key := OLD.key;
    ELSE
        setting_key := NEW.key;
    END IF;
    IF setting_key IN ('notifications', 'playback_rules', 'direct_link_rewrites', 'retention')
       OR (TG_OP = 'UPDATE' AND OLD.key IN ('notifications', 'playback_rules', 'direct_link_rewrites', 'retention')) THEN
        UPDATE route_config_state SET revision = revision + 1 WHERE singleton = TRUE;
    END IF;
    IF TG_OP = 'DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER application_settings_policy_revision
    AFTER INSERT OR UPDATE OR DELETE ON application_settings
    FOR EACH ROW EXECUTE FUNCTION bump_operator_policy_revision();
