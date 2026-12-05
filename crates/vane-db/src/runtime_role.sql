-- Only run explicitly via `vane migrate` using the initialization identity.
-- Reject reuse of a privileged/owning role rather than silently demoting it.
DO $vane$
BEGIN
    IF current_user = 'vane_runtime' THEN
        RAISE EXCEPTION 'runtime identity cannot provision itself';
    END IF;
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'vane_runtime') THEN
        IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'vane_runtime'
                   AND (rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls))
           OR EXISTS (SELECT 1 FROM pg_auth_members WHERE member = 'vane_runtime'::regrole)
           OR EXISTS (SELECT 1 FROM pg_shdepend
                      WHERE refclassid = 'pg_authid'::regclass
                        AND refobjid = 'vane_runtime'::regrole AND deptype = 'o')
        THEN
            RAISE EXCEPTION 'vane_runtime already has incompatible privileges or ownership';
        END IF;
    ELSE
        CREATE ROLE vane_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE
            NOREPLICATION NOBYPASSRLS NOINHERIT;
    END IF;
    -- Do not silently accept old/custom PUBLIC grants or a reused DDL role.
    -- Refuse rather than revoke privileges from an existing installation.
    IF has_database_privilege('vane_runtime', current_database(), 'CREATE')
       OR EXISTS (SELECT 1 FROM pg_namespace
                  WHERE nspname NOT LIKE 'pg_temp_%' AND nspname NOT LIKE 'pg_toast_temp_%'
                    AND has_schema_privilege('vane_runtime', oid, 'CREATE'))
    THEN
        RAISE EXCEPTION 'vane_runtime has incompatible CREATE privileges';
    END IF;
    EXECUTE format('ALTER ROLE vane_runtime LOGIN PASSWORD %L', current_setting('vane.runtime_password'));
    EXECUTE format('GRANT CONNECT ON DATABASE %I TO vane_runtime', current_database());
END
$vane$;
GRANT USAGE ON SCHEMA public TO vane_runtime;
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO vane_runtime;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO vane_runtime;
GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA public TO vane_runtime;
REVOKE INSERT, UPDATE, DELETE ON public._sqlx_migrations FROM vane_runtime;
