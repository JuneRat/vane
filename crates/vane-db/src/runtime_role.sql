-- External logins belong to the DBA. Only managed installations set passwords.
DO $vane$
DECLARE
    supplied text := nullif(current_setting('vane.existing_role', true), '');
    runtime text := coalesce(supplied, 'vane_runtime');
    identity_oid oid;
BEGIN
    IF current_user = runtime THEN
        RAISE EXCEPTION 'runtime identity cannot provision itself' USING ERRCODE = 'VN001';
    END IF;
    SELECT oid INTO identity_oid FROM pg_roles WHERE rolname = runtime;
    IF identity_oid IS NULL THEN
        IF supplied IS NOT NULL THEN
            RAISE EXCEPTION 'external runtime role must already exist' USING ERRCODE = 'VN002';
        END IF;
        CREATE ROLE vane_runtime LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE
            NOREPLICATION NOBYPASSRLS NOINHERIT;
        identity_oid := 'vane_runtime'::regrole;
    END IF;
    IF EXISTS (SELECT FROM pg_roles WHERE oid = identity_oid
               AND (NOT rolcanlogin OR rolsuper OR rolcreatedb OR rolcreaterole OR rolreplication OR rolbypassrls))
       OR EXISTS (SELECT FROM pg_auth_members WHERE member = identity_oid)
       OR EXISTS (SELECT FROM pg_shdepend WHERE refclassid = 'pg_authid'::regclass
                  AND refobjid = identity_oid AND deptype = 'o')
       OR has_database_privilege(identity_oid, current_database(), 'CREATE')
       OR EXISTS (SELECT FROM pg_namespace
                  WHERE nspname NOT LIKE 'pg_temp_%' AND nspname NOT LIKE 'pg_toast_temp_%'
                    AND has_schema_privilege(identity_oid, oid, 'CREATE'))
    THEN
        RAISE EXCEPTION 'incompatible runtime login, privileges or ownership' USING ERRCODE = 'VN001';
    END IF;
    IF supplied IS NULL THEN
        EXECUTE format('ALTER ROLE vane_runtime LOGIN PASSWORD %L', current_setting('vane.runtime_password'));
    ELSIF current_setting('vane.apply_grants') = 'no' THEN
        RETURN;
    END IF;
    EXECUTE format('GRANT CONNECT ON DATABASE %I TO %I', current_database(), runtime);
    EXECUTE format('GRANT USAGE ON SCHEMA public TO %I', runtime);
    EXECUTE format('GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO %I', runtime);
    EXECUTE format('GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO %I', runtime);
    EXECUTE format('GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA public TO %I', runtime);
    EXECUTE format('REVOKE INSERT, UPDATE, DELETE ON public._sqlx_migrations FROM %I', runtime);
    EXECUTE format('REVOKE UPDATE, DELETE ON public.master_key_check FROM %I', runtime);
    EXECUTE format('REVOKE UPDATE, DELETE ON public.account_115_identities FROM %I', runtime);
    EXECUTE format('GRANT UPDATE(last_auth_session_id, updated_at) ON public.account_115_identities TO %I', runtime);
END
$vane$;
