-- Durable version for the authorization-bearing runtime routing snapshot.
CREATE TABLE route_config_state (
    singleton BOOLEAN PRIMARY KEY DEFAULT TRUE CHECK (singleton),
    revision BIGINT NOT NULL DEFAULT 1 CHECK (revision >= 1)
);

INSERT INTO route_config_state (singleton, revision) VALUES (TRUE, 1);

CREATE FUNCTION bump_route_config_revision() RETURNS trigger AS $$
BEGIN
    UPDATE route_config_state SET revision = revision + 1 WHERE singleton = TRUE;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER sync_tasks_route_revision_insert_delete
    AFTER INSERT OR DELETE ON sync_tasks
    FOR EACH ROW EXECUTE FUNCTION bump_route_config_revision();

CREATE TRIGGER sync_tasks_route_revision_root_update
    AFTER UPDATE OF local_root ON sync_tasks
    FOR EACH ROW EXECUTE FUNCTION bump_route_config_revision();

CREATE TRIGGER media_servers_route_revision
    AFTER INSERT OR UPDATE OR DELETE ON media_servers
    FOR EACH ROW EXECUTE FUNCTION bump_route_config_revision();

CREATE TRIGGER task_media_servers_route_revision
    AFTER INSERT OR UPDATE OR DELETE ON task_media_servers
    FOR EACH ROW EXECUTE FUNCTION bump_route_config_revision();
