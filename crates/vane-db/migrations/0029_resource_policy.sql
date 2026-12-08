-- Extend revision publication to the validated resource policy. Existing values are unchanged.
CREATE OR REPLACE FUNCTION bump_operator_policy_revision() RETURNS trigger AS $$
DECLARE setting_key TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        setting_key := OLD.key;
    ELSE
        setting_key := NEW.key;
    END IF;
    IF setting_key IN ('notifications', 'playback_rules', 'direct_link_rewrites', 'retention', 'resources')
       OR (TG_OP = 'UPDATE' AND OLD.key IN ('notifications', 'playback_rules', 'direct_link_rewrites', 'retention', 'resources')) THEN
        UPDATE route_config_state SET revision = revision + 1 WHERE singleton = TRUE;
    END IF;
    IF TG_OP = 'DELETE' THEN RETURN OLD; END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;


CREATE INDEX organizer_unfinished_capacity ON organizer_executions(id) WHERE status <> 'COMPLETED';
