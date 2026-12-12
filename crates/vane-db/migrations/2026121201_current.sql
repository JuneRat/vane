-- Current development baseline; old schemas are intentionally unsupported.
-- Schema generated from the accepted business model on PostgreSQL 18.


COMMENT ON SCHEMA public IS 'standard public schema';

CREATE FUNCTION public.bump_library_generation() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF (NEW.account_id,NEW.remote_root_id,NEW.remote_root_path,NEW.local_root,
        NEW.sync_options,NEW.max_component_bytes,NEW.fsync_files,NEW.soft_delete_scans,NEW.delete_budget_config)
        IS DISTINCT FROM
       (OLD.account_id,OLD.remote_root_id,OLD.remote_root_path,OLD.local_root,
        OLD.sync_options,OLD.max_component_bytes,OLD.fsync_files,OLD.soft_delete_scans,OLD.delete_budget_config) THEN
        NEW.library_generation := OLD.library_generation + 1;
    ELSE
        NEW.library_generation := OLD.library_generation;
    END IF;
    IF (NEW.incremental_cron_expr,NEW.enabled,NEW.retired_at,NEW.library_generation)
        IS DISTINCT FROM
       (OLD.incremental_cron_expr,OLD.enabled,OLD.retired_at,OLD.library_generation) THEN
        NEW.incremental_schedule_generation := uuidv7();
    ELSE
        NEW.incremental_schedule_generation := OLD.incremental_schedule_generation;
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION public.bump_operator_policy_revision() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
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
$$;

CREATE FUNCTION public.bump_route_config_revision() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    UPDATE route_config_state SET revision = revision + 1 WHERE singleton = TRUE;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION public.freeze_retired_resource() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF OLD.retired_at IS NOT NULL AND
       (to_jsonb(NEW)-ARRAY['updated_at','last_run_seq','incremental_watermark']) IS DISTINCT FROM
       (to_jsonb(OLD)-ARRAY['updated_at','last_run_seq','incremental_watermark']) THEN
        RAISE EXCEPTION 'retired resource is immutable' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION public.guard_archived_observation_reference() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE archived TIMESTAMPTZ; reference UUID;
BEGIN
    IF TG_TABLE_NAME='library_missing' THEN reference:=NEW.last_observation_id;
    ELSE reference:=NEW.request_id; END IF;
    SELECT details_archived_at INTO archived FROM library_observations WHERE request_id=reference FOR SHARE;
    IF archived IS NOT NULL THEN
        RAISE EXCEPTION 'observation detail is archived' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION public.guard_retired_task_admission() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE retirement TIMESTAMPTZ;
BEGIN
    SELECT retired_at INTO retirement FROM sync_tasks WHERE id=NEW.task_id FOR SHARE;
    IF retirement IS NOT NULL THEN
        RAISE EXCEPTION 'task is retired' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION public.preserve_credential_recovery_authorization() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'recovery authorization audit is immutable';
END;
$$;

CREATE FUNCTION public.preserve_credential_recovery_disposition() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'credential recovery disposition audit is immutable';
END;
$$;

CREATE FUNCTION public.preserve_library_intent_disposition() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'local intent disposition audit is immutable';
END;
$$;

CREATE FUNCTION public.vane_bump_account_quota_revision() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF NEW.quota_config IS DISTINCT FROM OLD.quota_config THEN
        NEW.quota_revision := OLD.quota_revision + 1;
    ELSE
        NEW.quota_revision := OLD.quota_revision;
    END IF;
    RETURN NEW;
END;
$$;

CREATE FUNCTION public.vane_event_count(stats jsonb, field_name text) RETURNS numeric
    LANGUAGE sql IMMUTABLE
    AS $_$
    SELECT CASE WHEN stats->>field_name ~ '^[0-9]{1,38}$'
        THEN (stats->>field_name)::numeric ELSE 0 END
$_$;

CREATE FUNCTION public.vane_record_event_totals() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
DECLARE requests_delta NUMERIC; merged_delta NUMERIC; batch_delta INTEGER;
BEGIN
    IF NEW.mode <> 'EVENT' THEN RETURN NEW; END IF;
    IF lower(TG_OP)='insert' THEN
        batch_delta := 1;
        requests_delta := vane_event_count(NEW.stats,'directory_requests');
        merged_delta := CASE WHEN NEW.status='COMPLETED' THEN vane_event_count(NEW.stats,'event_merged') ELSE 0 END;
    ELSE
        batch_delta := 0;
        requests_delta := GREATEST(vane_event_count(NEW.stats,'directory_requests')-vane_event_count(OLD.stats,'directory_requests'),0);
        merged_delta := CASE WHEN NEW.status='COMPLETED' THEN
            GREATEST(vane_event_count(NEW.stats,'event_merged')-CASE WHEN OLD.status='COMPLETED' THEN vane_event_count(OLD.stats,'event_merged') ELSE 0 END,0)
            ELSE 0 END;
    END IF;
    INSERT INTO task_event_totals(task_id,batches,directory_requests,merged_reconciliations)
        VALUES(NEW.task_id,batch_delta,requests_delta,merged_delta)
    ON CONFLICT(task_id) DO UPDATE SET batches=task_event_totals.batches+EXCLUDED.batches,
        directory_requests=task_event_totals.directory_requests+EXCLUDED.directory_requests,
        merged_reconciliations=task_event_totals.merged_reconciliations+EXCLUDED.merged_reconciliations;
    RETURN NEW;
END
$$;

CREATE TABLE public.account_115_identities (
    account_id uuid NOT NULL,
    user_id character varying(32) NOT NULL,
    last_auth_session_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT account_115_identities_user_id_check CHECK (((user_id)::text ~ '^[0-9]{1,32}$'::text))
);

CREATE TABLE public.account_event_sources (
    account_id uuid NOT NULL,
    cookie_enc bytea NOT NULL,
    generation bigint DEFAULT 1 NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    snapshot jsonb DEFAULT '[]'::jsonb NOT NULL,
    partial_snapshot jsonb DEFAULT '[]'::jsonb NOT NULL,
    coverage_gap boolean DEFAULT false NOT NULL,
    last_poll_at timestamp with time zone,
    last_success_at timestamp with time zone,
    next_poll_at timestamp with time zone DEFAULT now() NOT NULL,
    issue_code character varying(64),
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    auth_alert_after timestamp with time zone,
    coverage_alert_after timestamp with time zone,
    coverage_checked_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE public.account_quota_states (
    account_id uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    sync_cooldown_until timestamp with time zone,
    refresh_cooldown_until timestamp with time zone,
    playback_cooldown_until timestamp with time zone,
    window_snapshot jsonb DEFAULT '{}'::jsonb NOT NULL
);

CREATE TABLE public.accounts (
    id uuid DEFAULT uuidv7() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    name character varying(128) NOT NULL,
    driver_kind character varying(32) NOT NULL,
    status character varying(32) NOT NULL,
    credentials_enc bytea NOT NULL,
    token_version bigint DEFAULT 1 NOT NULL,
    refresh_token_expires_at timestamp with time zone NOT NULL,
    ip_scope character varying(32) DEFAULT 'GLOBAL'::character varying NOT NULL,
    quota_config jsonb DEFAULT '{}'::jsonb NOT NULL,
    expiry_alert_after timestamp with time zone,
    reauth_alert_after timestamp with time zone,
    quota_revision bigint DEFAULT 1 NOT NULL,
    CONSTRAINT accounts_quota_revision_check CHECK ((quota_revision > 0))
);

CREATE TABLE public.application_settings (
    id uuid DEFAULT uuidv7() NOT NULL,
    key character varying(64) NOT NULL,
    value text NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE public.cloud_dirs (
    id uuid DEFAULT uuidv7() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    task_id uuid NOT NULL,
    dir_id character varying(64) NOT NULL,
    parent_dir_id character varying(64),
    remote_rel_path text NOT NULL,
    remote_mtime timestamp with time zone,
    last_seen_run_seq bigint DEFAULT 0 NOT NULL
);

CREATE TABLE public.credential_recovery_archive_attempts (
    id uuid NOT NULL,
    format_version smallint DEFAULT 1 NOT NULL,
    preparation_id uuid NOT NULL,
    account_id uuid NOT NULL,
    epoch uuid NOT NULL,
    auth_session_id uuid NOT NULL,
    ordinal smallint NOT NULL,
    review_hash text NOT NULL,
    snapshot_hash text NOT NULL,
    snapshot jsonb NOT NULL,
    recorded_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT credential_recovery_archive_attempts_format_version_check CHECK ((format_version = 1)),
    CONSTRAINT credential_recovery_archive_attempts_id_check CHECK ((id <> '00000000-0000-0000-0000-000000000000'::uuid)),
    CONSTRAINT credential_recovery_archive_attempts_ordinal_check CHECK (((ordinal >= 0) AND (ordinal < 32))),
    CONSTRAINT credential_recovery_archive_attempts_review_hash_check CHECK ((review_hash ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT credential_recovery_archive_attempts_snapshot_check CHECK (((jsonb_typeof(snapshot) = 'object'::text) AND (octet_length((snapshot)::text) <= 2097152))),
    CONSTRAINT credential_recovery_archive_attempts_snapshot_hash_check CHECK ((snapshot_hash ~ '^[0-9a-f]{64}$'::text))
);

CREATE TABLE public.credential_recovery_authorizations (
    id uuid DEFAULT uuidv7() NOT NULL,
    format_version smallint DEFAULT 1 NOT NULL,
    epoch uuid NOT NULL,
    account_id uuid NOT NULL,
    auth_session_id uuid NOT NULL,
    token_version bigint NOT NULL,
    user_id text NOT NULL,
    credential_digest text NOT NULL,
    recorded_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT credential_recovery_authorizations_credential_digest_check CHECK ((credential_digest ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT credential_recovery_authorizations_format_version_check CHECK ((format_version = 1)),
    CONSTRAINT credential_recovery_authorizations_token_version_check CHECK ((token_version > 0)),
    CONSTRAINT credential_recovery_authorizations_user_id_check CHECK ((user_id ~ '^[0-9]{1,32}$'::text))
);

CREATE TABLE public.credential_recovery_completions (
    id uuid NOT NULL,
    format_version smallint DEFAULT 1 NOT NULL,
    preparation_id uuid NOT NULL,
    final_attempt_id uuid NOT NULL,
    account_id uuid NOT NULL,
    epoch uuid NOT NULL,
    auth_session_id uuid NOT NULL,
    review_hash text NOT NULL,
    snapshot_hash text NOT NULL,
    snapshot jsonb NOT NULL,
    recorded_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT credential_recovery_completions_format_version_check CHECK ((format_version = 1)),
    CONSTRAINT credential_recovery_completions_id_check CHECK ((id <> '00000000-0000-0000-0000-000000000000'::uuid)),
    CONSTRAINT credential_recovery_completions_review_hash_check CHECK ((review_hash ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT credential_recovery_completions_snapshot_check CHECK (((jsonb_typeof(snapshot) = 'object'::text) AND (octet_length((snapshot)::text) <= 2097152))),
    CONSTRAINT credential_recovery_completions_snapshot_hash_check CHECK ((snapshot_hash ~ '^[0-9a-f]{64}$'::text))
);

CREATE TABLE public.credential_recovery_preparations (
    id uuid NOT NULL,
    format_version smallint DEFAULT 1 NOT NULL,
    epoch uuid NOT NULL,
    account_id uuid NOT NULL,
    auth_session_id uuid NOT NULL,
    review_hash text NOT NULL,
    snapshot_hash text NOT NULL,
    snapshot jsonb NOT NULL,
    recorded_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT credential_recovery_preparations_account_id_check CHECK ((account_id <> '00000000-0000-0000-0000-000000000000'::uuid)),
    CONSTRAINT credential_recovery_preparations_epoch_check CHECK ((epoch <> '00000000-0000-0000-0000-000000000000'::uuid)),
    CONSTRAINT credential_recovery_preparations_format_version_check CHECK ((format_version = 1)),
    CONSTRAINT credential_recovery_preparations_id_check CHECK ((id <> '00000000-0000-0000-0000-000000000000'::uuid)),
    CONSTRAINT credential_recovery_preparations_review_hash_check CHECK ((review_hash ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT credential_recovery_preparations_snapshot_check CHECK (((jsonb_typeof(snapshot) = 'object'::text) AND (octet_length((snapshot)::text) <= 2097152))),
    CONSTRAINT credential_recovery_preparations_snapshot_hash_check CHECK ((snapshot_hash ~ '^[0-9a-f]{64}$'::text))
);

CREATE TABLE public.library_cleanup_observations (
    run_id uuid NOT NULL,
    snapshot jsonb NOT NULL,
    directory_id text,
    completed_at timestamp with time zone,
    CONSTRAINT library_cleanup_observations_check CHECK (((completed_at IS NULL) OR (directory_id IS NOT NULL))),
    CONSTRAINT library_cleanup_observations_directory_id_check CHECK ((directory_id ~ '^(0|[1-9][0-9]{0,18})$'::text)),
    CONSTRAINT library_cleanup_observations_snapshot_check CHECK ((jsonb_typeof(snapshot) = 'object'::text))
);

CREATE TABLE public.library_clients (
    id uuid NOT NULL,
    task_id uuid NOT NULL,
    name text NOT NULL,
    token_hash text NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT library_clients_name_check CHECK (((length(name) >= 1) AND (length(name) <= 128))),
    CONSTRAINT library_clients_token_hash_check CHECK ((token_hash ~ '^[a-f0-9]{64}$'::text))
);

CREATE TABLE public.library_coverage (
    task_id uuid NOT NULL,
    directory_id text NOT NULL,
    binding_generation bigint NOT NULL,
    relative_path text NOT NULL,
    request_id uuid,
    last_attempt_at timestamp with time zone,
    last_complete_at timestamp with time zone,
    next_due timestamp with time zone DEFAULT now() NOT NULL,
    issue text,
    event_hint boolean DEFAULT false NOT NULL,
    CONSTRAINT library_coverage_binding_generation_check CHECK ((binding_generation > 0)),
    CONSTRAINT library_coverage_directory_id_check CHECK ((directory_id ~ '^(0|[1-9][0-9]*)$'::text))
);

CREATE TABLE public.library_cron_cursors (
    task_id uuid NOT NULL,
    generation uuid NOT NULL,
    expression text NOT NULL,
    advanced_at bigint NOT NULL,
    next_due bigint,
    CONSTRAINT library_cron_cursors_advanced_at_check CHECK ((advanced_at > 0)),
    CONSTRAINT library_cron_cursors_check CHECK ((next_due > advanced_at)),
    CONSTRAINT library_cron_cursors_expression_check CHECK (((octet_length(expression) >= 1) AND (octet_length(expression) <= 256))),
    CONSTRAINT library_cron_cursors_generation_check CHECK ((generation <> '00000000-0000-0000-0000-000000000000'::uuid))
);

CREATE TABLE public.library_intent_dispositions (
    id uuid DEFAULT uuidv7() NOT NULL,
    epoch uuid NOT NULL,
    media_file_id uuid NOT NULL,
    task_id uuid NOT NULL,
    expected_row_version bigint NOT NULL,
    closed_row_version bigint NOT NULL,
    review_hash text NOT NULL,
    policy_hash text NOT NULL,
    basis jsonb NOT NULL,
    disposition jsonb NOT NULL,
    recorded_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT library_intent_dispositions_basis_check CHECK ((jsonb_typeof(basis) = 'object'::text)),
    CONSTRAINT library_intent_dispositions_check CHECK ((closed_row_version = (expected_row_version + 1))),
    CONSTRAINT library_intent_dispositions_disposition_check CHECK (((disposition ->> 'version'::text) = '1'::text)),
    CONSTRAINT library_intent_dispositions_expected_row_version_check CHECK (((expected_row_version > 0) AND (expected_row_version < '9223372036854775807'::bigint))),
    CONSTRAINT library_intent_dispositions_policy_hash_check CHECK ((policy_hash ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT library_intent_dispositions_review_hash_check CHECK ((review_hash ~ '^[0-9a-f]{64}$'::text))
);

CREATE TABLE public.library_missing (
    media_file_id uuid NOT NULL,
    binding_generation bigint NOT NULL,
    first_missing_at timestamp with time zone NOT NULL,
    last_observation_id uuid NOT NULL,
    observations integer NOT NULL,
    CONSTRAINT library_missing_binding_generation_check CHECK ((binding_generation > 0)),
    CONSTRAINT library_missing_observations_check CHECK ((observations > 0))
);

CREATE TABLE public.library_observation_objects (
    request_id uuid NOT NULL,
    file_id text NOT NULL,
    facts jsonb NOT NULL,
    CONSTRAINT library_observation_objects_facts_check CHECK ((jsonb_typeof(facts) = 'object'::text)),
    CONSTRAINT library_observation_objects_file_id_check CHECK ((file_id ~ '^[1-9][0-9]*$'::text))
);

CREATE TABLE public.library_observations (
    request_id uuid NOT NULL,
    started_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    completed_at timestamp with time zone,
    pages integer DEFAULT 0 NOT NULL,
    next_offset bigint DEFAULT 0 NOT NULL,
    total bigint,
    exhausted boolean DEFAULT false NOT NULL,
    state text DEFAULT 'open'::text NOT NULL,
    gap_reason text,
    details_archived_at timestamp with time zone,
    subtrees_registered boolean DEFAULT false NOT NULL,
    CONSTRAINT library_observations_check CHECK (((state = 'gap'::text) = (gap_reason IS NOT NULL))),
    CONSTRAINT library_observations_check1 CHECK (((state = 'complete'::text) = (completed_at IS NOT NULL))),
    CONSTRAINT library_observations_check2 CHECK (((NOT exhausted) OR ((pages > 0) AND (total IS NOT NULL) AND (total = next_offset)))),
    CONSTRAINT library_observations_check3 CHECK (((state <> 'complete'::text) OR exhausted)),
    CONSTRAINT library_observations_next_offset_check CHECK (((next_offset >= 0) AND (next_offset <= 50000))),
    CONSTRAINT library_observations_pages_check CHECK (((pages >= 0) AND (pages <= 251))),
    CONSTRAINT library_observations_state_check CHECK ((state = ANY (ARRAY['open'::text, 'complete'::text, 'gap'::text]))),
    CONSTRAINT library_observations_total_check CHECK (((total >= 0) AND (total <= 50000))),
    CONSTRAINT observation_archive_complete CHECK (((details_archived_at IS NULL) OR (state = 'complete'::text)))
);

CREATE TABLE public.library_request_retries (
    request_id uuid NOT NULL,
    original_request_id uuid NOT NULL,
    task_id uuid NOT NULL,
    idempotency_key text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT library_request_retries_check CHECK ((request_id <> original_request_id)),
    CONSTRAINT library_request_retries_idempotency_key_check CHECK (((octet_length(idempotency_key) >= 1) AND (octet_length(idempotency_key) <= 128)))
);

CREATE TABLE public.library_requests (
    id uuid NOT NULL,
    caller_id uuid,
    task_id uuid NOT NULL,
    idempotency_key text NOT NULL,
    format_version integer DEFAULT 1 NOT NULL,
    target jsonb NOT NULL,
    status text DEFAULT 'waiting'::text NOT NULL,
    issue text,
    cancel_requested boolean DEFAULT false NOT NULL,
    run_id uuid,
    retry_after timestamp with time zone DEFAULT now() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    organizer_request_id uuid,
    source text DEFAULT 'webhook'::text NOT NULL,
    scope_kind text DEFAULT 'subtree'::text NOT NULL,
    actions text DEFAULT 'upsert'::text NOT NULL,
    manual_options jsonb,
    cron_trigger jsonb,
    event_batch jsonb,
    CONSTRAINT library_request_cleanup_scope CHECK (((actions <> 'reconcile'::text) OR (scope_kind = 'directory'::text))),
    CONSTRAINT library_request_cron_trigger CHECK ((((source = 'cron'::text) AND (cron_trigger IS NOT NULL) AND (jsonb_typeof(cron_trigger) = 'object'::text) AND ((target ->> 'relative_path'::text) = ''::text) AND ((target ->> 'directory_id'::text) = ((target -> 'binding'::text) ->> 'root_id'::text))) OR ((source <> 'cron'::text) AND (cron_trigger IS NULL)))),
    CONSTRAINT library_request_event_batch CHECK ((((source = 'event_batch'::text) AND (event_batch IS NOT NULL) AND (jsonb_typeof(event_batch) = 'object'::text) AND ((target ->> 'relative_path'::text) = ''::text) AND ((target ->> 'directory_id'::text) = ((target -> 'binding'::text) ->> 'root_id'::text))) OR ((source <> 'event_batch'::text) AND (event_batch IS NULL)))),
    CONSTRAINT library_request_manual_options CHECK ((((source = 'manual'::text) AND (manual_options IS NOT NULL) AND (jsonb_typeof(manual_options) = 'object'::text)) OR ((source <> 'manual'::text) AND (manual_options IS NULL)))),
    CONSTRAINT library_request_origin CHECK ((((source = 'webhook'::text) AND (caller_id IS NOT NULL) AND (organizer_request_id IS NULL)) OR ((source = 'organizer'::text) AND (caller_id IS NULL) AND (organizer_request_id IS NOT NULL) AND (organizer_request_id = id)) OR ((source = ANY (ARRAY['scheduled'::text, 'event'::text, 'manual'::text, 'cron'::text, 'event_batch'::text])) AND (caller_id IS NULL) AND (organizer_request_id IS NULL)))),
    CONSTRAINT library_request_policy CHECK ((((source = ANY (ARRAY['webhook'::text, 'organizer'::text, 'manual'::text, 'cron'::text])) AND (scope_kind = 'subtree'::text) AND (actions = 'upsert'::text)) OR ((source = ANY (ARRAY['scheduled'::text, 'event'::text])) AND (scope_kind = 'directory'::text)) OR ((source = 'event_batch'::text) AND (scope_kind = 'selection'::text) AND (actions = 'upsert'::text)))),
    CONSTRAINT library_requests_actions_check CHECK ((actions = ANY (ARRAY['upsert'::text, 'reconcile'::text]))),
    CONSTRAINT library_requests_check CHECK (((run_id IS NULL) OR (run_id = id))),
    CONSTRAINT library_requests_format_version_check CHECK ((format_version = 1)),
    CONSTRAINT library_requests_idempotency_key_check CHECK (((octet_length(idempotency_key) >= 1) AND (octet_length(idempotency_key) <= 128))),
    CONSTRAINT library_requests_scope_kind_check CHECK ((scope_kind = ANY (ARRAY['subtree'::text, 'directory'::text, 'selection'::text]))),
    CONSTRAINT library_requests_source_check CHECK ((source = ANY (ARRAY['webhook'::text, 'organizer'::text, 'scheduled'::text, 'event'::text, 'manual'::text, 'cron'::text, 'event_batch'::text]))),
    CONSTRAINT library_requests_status_check CHECK ((status = ANY (ARRAY['waiting'::text, 'running'::text, 'needs_review'::text, 'succeeded'::text, 'failed'::text, 'cancelled'::text]))),
    CONSTRAINT library_requests_target_check CHECK ((jsonb_typeof(target) = 'object'::text))
);

CREATE TABLE public.library_subtree_members (
    review_id uuid NOT NULL,
    object_id text NOT NULL,
    member jsonb NOT NULL,
    fact text,
    observed_at timestamp with time zone,
    CONSTRAINT library_subtree_members_check CHECK (((fact IS NULL) = (observed_at IS NULL))),
    CONSTRAINT library_subtree_members_fact_check CHECK ((fact = ANY (ARRAY['present'::text, 'missing'::text, 'unknown'::text]))),
    CONSTRAINT library_subtree_members_member_check CHECK ((jsonb_typeof(member) = 'object'::text)),
    CONSTRAINT library_subtree_members_object_id_check CHECK ((object_id ~ '^[1-9][0-9]{0,18}$'::text))
);

CREATE TABLE public.library_subtree_reviews (
    id uuid NOT NULL,
    request_id uuid NOT NULL,
    target jsonb NOT NULL,
    directory_id text NOT NULL,
    relative_path text NOT NULL,
    member_count integer NOT NULL,
    state text DEFAULT 'open'::text NOT NULL,
    issue text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    completed_at timestamp with time zone,
    CONSTRAINT library_subtree_reviews_directory_id_check CHECK ((directory_id ~ '^[1-9][0-9]{0,18}$'::text)),
    CONSTRAINT library_subtree_reviews_member_count_check CHECK (((member_count >= 1) AND (member_count <= 50000))),
    CONSTRAINT library_subtree_reviews_relative_path_check CHECK ((relative_path <> ''::text)),
    CONSTRAINT library_subtree_reviews_state_check CHECK ((state = ANY (ARRAY['open'::text, 'complete'::text, 'deferred'::text, 'gap'::text, 'archived'::text]))),
    CONSTRAINT library_subtree_reviews_target_check CHECK ((jsonb_typeof(target) = 'object'::text))
);

CREATE TABLE public.media_files (
    id uuid DEFAULT uuidv7() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    task_id uuid NOT NULL,
    account_id uuid NOT NULL,
    driver_kind character varying(32) NOT NULL,
    file_id character varying(64) NOT NULL,
    play_key character varying(128),
    file_category character varying(32) NOT NULL,
    remote_rel_path text NOT NULL,
    local_rel_path text,
    pending_target_path text,
    size_bytes bigint NOT NULL,
    sha1 character varying(64),
    remote_mtime timestamp with time zone,
    status character varying(32) NOT NULL,
    row_version bigint DEFAULT 1 NOT NULL,
    delete_protected boolean DEFAULT false NOT NULL,
    last_seen_run_seq bigint DEFAULT 0 NOT NULL,
    last_seen_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE public.media_refresh_intents (
    id uuid DEFAULT uuidv7() NOT NULL,
    task_id uuid NOT NULL,
    media_server_id uuid NOT NULL,
    generation uuid NOT NULL,
    settled_generation uuid,
    sending_generation uuid,
    sending_at timestamp with time zone,
    first_pending_at timestamp with time zone DEFAULT now() NOT NULL,
    due_at timestamp with time zone NOT NULL,
    retry_at timestamp with time zone,
    covered_before timestamp with time zone,
    last_result character varying(16) DEFAULT 'pending'::character varying NOT NULL,
    CONSTRAINT media_refresh_intents_check CHECK (((sending_generation IS NULL) = (sending_at IS NULL))),
    CONSTRAINT media_refresh_intents_generation_check CHECK ((generation <> '00000000-0000-0000-0000-000000000000'::uuid)),
    CONSTRAINT media_refresh_intents_last_result_check CHECK (((last_result)::text = ANY ((ARRAY['pending'::character varying, 'accepted'::character varying, 'retry'::character varying, 'rejected'::character varying, 'unknown'::character varying])::text[]))),
    CONSTRAINT media_refresh_intents_sending_generation_check CHECK ((sending_generation <> '00000000-0000-0000-0000-000000000000'::uuid)),
    CONSTRAINT media_refresh_intents_settled_generation_check CHECK ((settled_generation <> '00000000-0000-0000-0000-000000000000'::uuid))
);

CREATE TABLE public.media_servers (
    id uuid DEFAULT uuidv7() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    name character varying(128) NOT NULL,
    server_kind character varying(32) NOT NULL,
    upstream_url text NOT NULL,
    api_key_enc bytea NOT NULL,
    route_host character varying(255),
    listen_port integer,
    path_prefix_map jsonb DEFAULT '[]'::jsonb NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    resolver_host character varying(255),
    resolver_allow_cidrs jsonb DEFAULT '[]'::jsonb NOT NULL
);

CREATE TABLE public.organizer_claim_scopes (
    execution_id uuid NOT NULL,
    account_id uuid NOT NULL,
    root_id text NOT NULL,
    root_path text NOT NULL,
    CONSTRAINT organizer_claim_scopes_root_path_check CHECK (("left"(root_path, 1) = '/'::text))
);

CREATE TABLE public.organizer_execution_checkpoints (
    execution_id uuid NOT NULL,
    revision bigint NOT NULL,
    status text NOT NULL,
    state_hash text NOT NULL,
    detail_json jsonb NOT NULL,
    recorded_at timestamp with time zone DEFAULT now() NOT NULL,
    details_archived_at timestamp with time zone,
    CONSTRAINT organizer_execution_checkpoints_detail_json_check CHECK ((jsonb_typeof(detail_json) = 'object'::text)),
    CONSTRAINT organizer_execution_checkpoints_revision_check CHECK ((revision >= 0)),
    CONSTRAINT organizer_execution_checkpoints_state_hash_check CHECK ((state_hash ~ '^[a-f0-9]{64}$'::text)),
    CONSTRAINT organizer_execution_checkpoints_status_check CHECK ((status = ANY (ARRAY['PENDING'::text, 'RUNNING'::text, 'COMPLETED'::text, 'CANCELLED'::text, 'PAUSED_RATE_LIMIT'::text, 'NEEDS_REVIEW'::text, 'FAILED'::text])))
);

CREATE TABLE public.organizer_execution_controls (
    id uuid DEFAULT uuidv7() NOT NULL,
    execution_id uuid NOT NULL,
    kind text NOT NULL,
    recorded_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT organizer_execution_controls_kind_check CHECK ((kind = ANY (ARRAY['CANCEL_REQUESTED'::text, 'RESUME_REQUESTED'::text])))
);

CREATE TABLE public.organizer_execution_dispositions (
    execution_id uuid NOT NULL,
    expected_revision bigint NOT NULL,
    closed_revision bigint NOT NULL,
    journal_hash text NOT NULL,
    disposition jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT organizer_execution_dispositions_check CHECK ((closed_revision = (expected_revision + 1))),
    CONSTRAINT organizer_execution_dispositions_disposition_check CHECK ((jsonb_typeof(disposition) = 'object'::text)),
    CONSTRAINT organizer_execution_dispositions_expected_revision_check CHECK ((expected_revision >= 0)),
    CONSTRAINT organizer_execution_dispositions_journal_hash_check CHECK ((journal_hash ~ '^[0-9a-f]{64}$'::text))
);

CREATE TABLE public.organizer_executions (
    id uuid DEFAULT uuidv7() NOT NULL,
    preview_run_id uuid NOT NULL,
    rule_id uuid NOT NULL,
    environment text DEFAULT 'OFFLINE'::text NOT NULL,
    status text NOT NULL,
    revision bigint DEFAULT 0 NOT NULL,
    state_hash text NOT NULL,
    state_json jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    cancel_requested boolean DEFAULT false NOT NULL,
    CONSTRAINT organizer_executions_environment_check CHECK ((environment = ANY (ARRAY['OFFLINE'::text, 'OPEN115'::text]))),
    CONSTRAINT organizer_executions_revision_check CHECK ((revision >= 0)),
    CONSTRAINT organizer_executions_state_hash_check CHECK ((state_hash ~ '^[a-f0-9]{64}$'::text)),
    CONSTRAINT organizer_executions_state_json_check CHECK ((jsonb_typeof(state_json) = 'object'::text)),
    CONSTRAINT organizer_executions_status_check CHECK ((status = ANY (ARRAY['PENDING'::text, 'RUNNING'::text, 'COMPLETED'::text, 'CANCELLED'::text, 'PAUSED_RATE_LIMIT'::text, 'NEEDS_REVIEW'::text, 'FAILED'::text])))
);

CREATE TABLE public.organizer_rules (
    id uuid DEFAULT uuidv7() NOT NULL,
    name text NOT NULL,
    account_id uuid NOT NULL,
    source_dir_id text NOT NULL,
    source_dir_path text NOT NULL,
    target_dir_id text NOT NULL,
    target_dir_path text NOT NULL,
    trash_dir_id text,
    trash_dir_path text,
    config_json jsonb NOT NULL,
    auto_trigger_sync boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    retired_at timestamp with time zone,
    CONSTRAINT organizer_rule_retired_disabled CHECK (((retired_at IS NULL) OR (NOT enabled))),
    CONSTRAINT organizer_rules_check CHECK ((source_dir_id <> target_dir_id)),
    CONSTRAINT organizer_rules_check1 CHECK (((trash_dir_id IS NULL) = (trash_dir_path IS NULL))),
    CONSTRAINT organizer_rules_check2 CHECK (((trash_dir_id IS NULL) OR ((trash_dir_id <> source_dir_id) AND (trash_dir_id <> target_dir_id)))),
    CONSTRAINT organizer_rules_check3 CHECK ((((config_json ->> 'cleanup_mode'::text) <> 'MOVE_TO_TRASH_DIR'::text) OR (trash_dir_id IS NOT NULL))),
    CONSTRAINT organizer_rules_config_json_check CHECK ((jsonb_typeof(config_json) = 'object'::text)),
    CONSTRAINT organizer_rules_config_json_check1 CHECK ((((config_json ->> 'cleanup_mode'::text) IS NOT NULL) AND ((config_json ->> 'cleanup_mode'::text) = ANY (ARRAY['DELETE'::text, 'MOVE_TO_TRASH_DIR'::text, 'KEEP'::text])))),
    CONSTRAINT organizer_rules_name_check CHECK (((length(name) >= 1) AND (length(name) <= 128))),
    CONSTRAINT organizer_rules_source_dir_id_check CHECK ((source_dir_id ~ '^[1-9][0-9]{0,18}$'::text)),
    CONSTRAINT organizer_rules_source_dir_path_check CHECK (("left"(source_dir_path, 1) = '/'::text)),
    CONSTRAINT organizer_rules_target_dir_id_check CHECK ((target_dir_id ~ '^[1-9][0-9]{0,18}$'::text)),
    CONSTRAINT organizer_rules_target_dir_path_check CHECK (("left"(target_dir_path, 1) = '/'::text)),
    CONSTRAINT organizer_rules_trash_dir_id_check CHECK ((trash_dir_id ~ '^[1-9][0-9]{0,18}$'::text)),
    CONSTRAINT organizer_rules_trash_dir_path_check CHECK (("left"(trash_dir_path, 1) = '/'::text))
);

CREATE TABLE public.organizer_runs (
    id uuid DEFAULT uuidv7() NOT NULL,
    rule_id uuid NOT NULL,
    mode text NOT NULL,
    status text NOT NULL,
    plan_hash text NOT NULL,
    plan_json jsonb NOT NULL,
    stats_json jsonb DEFAULT '{}'::jsonb NOT NULL,
    error_summary text,
    started_at timestamp with time zone DEFAULT now() NOT NULL,
    finished_at timestamp with time zone,
    CONSTRAINT organizer_runs_check CHECK (((mode <> 'DRY_RUN'::text) OR (status = 'PLANNED'::text))),
    CONSTRAINT organizer_runs_mode_check CHECK ((mode = ANY (ARRAY['DRY_RUN'::text, 'EXECUTE'::text]))),
    CONSTRAINT organizer_runs_plan_hash_check CHECK ((plan_hash ~ '^[a-f0-9]{64}$'::text)),
    CONSTRAINT organizer_runs_plan_json_check CHECK ((jsonb_typeof(plan_json) = 'object'::text)),
    CONSTRAINT organizer_runs_stats_json_check CHECK ((jsonb_typeof(stats_json) = 'object'::text)),
    CONSTRAINT organizer_runs_status_check CHECK ((status = ANY (ARRAY['PLANNED'::text, 'RUNNING'::text, 'COMPLETED'::text, 'PARTIAL'::text, 'PAUSED_RATE_LIMIT'::text, 'FAILED'::text])))
);

CREATE TABLE public.organizer_sync_completions (
    execution_id uuid NOT NULL,
    state_hash text NOT NULL,
    state_json jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT organizer_sync_completions_state_hash_check CHECK ((state_hash ~ '^[a-f0-9]{64}$'::text)),
    CONSTRAINT organizer_sync_completions_state_json_check CHECK ((jsonb_typeof(state_json) = 'object'::text))
);

CREATE TABLE public.organizer_sync_requests (
    id uuid DEFAULT uuidv7() NOT NULL,
    execution_id uuid NOT NULL,
    directory_step integer NOT NULL,
    status text NOT NULL,
    task_id uuid,
    task_root_id text,
    task_root_path text,
    relative_path text,
    binding_hash text NOT NULL,
    sync_run_id uuid,
    issue_code text,
    retry_after timestamp with time zone DEFAULT now() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT organizer_sync_requests_binding_hash_check CHECK ((binding_hash ~ '^[a-f0-9]{64}$'::text)),
    CONSTRAINT organizer_sync_requests_check CHECK ((((task_id IS NULL) AND (task_root_id IS NULL) AND (task_root_path IS NULL) AND (relative_path IS NULL)) OR ((task_id IS NOT NULL) AND (task_root_id IS NOT NULL) AND (task_root_path IS NOT NULL) AND (relative_path IS NOT NULL)))),
    CONSTRAINT organizer_sync_requests_check1 CHECK ((((status = 'ACCEPTED'::text) AND (sync_run_id = id) AND (sync_run_id IS NOT NULL)) OR ((status = 'NEEDS_REVIEW'::text) AND ((sync_run_id IS NULL) OR (sync_run_id = id))) OR ((status <> ALL (ARRAY['ACCEPTED'::text, 'NEEDS_REVIEW'::text])) AND (sync_run_id IS NULL)))),
    CONSTRAINT organizer_sync_requests_check2 CHECK (((sync_run_id IS NULL) OR (task_id IS NOT NULL))),
    CONSTRAINT organizer_sync_requests_check3 CHECK (((status <> ALL (ARRAY['PENDING'::text, 'ACCEPTED'::text])) OR (task_id IS NOT NULL))),
    CONSTRAINT organizer_sync_requests_directory_step_check CHECK ((directory_step >= 0)),
    CONSTRAINT organizer_sync_requests_status_check CHECK ((status = ANY (ARRAY['PENDING'::text, 'ACCEPTED'::text, 'SKIPPED'::text, 'NO_MATCH'::text, 'NEEDS_REVIEW'::text])))
);

CREATE TABLE public.organizer_task_claims (
    execution_id uuid NOT NULL,
    task_id uuid NOT NULL
);

CREATE TABLE public.pending_deletes (
    id uuid DEFAULT uuidv7() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    task_id uuid NOT NULL,
    sync_run_id uuid NOT NULL,
    sync_run_seq bigint NOT NULL,
    media_file_id uuid NOT NULL,
    expected_row_version bigint NOT NULL,
    file_id character varying(64) NOT NULL,
    file_category character varying(32) NOT NULL,
    local_root_snapshot text NOT NULL,
    local_rel_path text NOT NULL,
    resolution character varying(32) NOT NULL,
    resolved_at timestamp with time zone
);

CREATE TABLE public.prewarm_targets (
    task_id uuid NOT NULL,
    media_file_id uuid NOT NULL,
    media_server_id uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    ready_at timestamp with time zone,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    discovery_offset integer DEFAULT 0 NOT NULL,
    attempts integer DEFAULT 0 NOT NULL,
    CONSTRAINT prewarm_targets_attempts_check CHECK ((attempts >= 0)),
    CONSTRAINT prewarm_targets_discovery_offset_check CHECK ((discovery_offset >= 0))
);

CREATE TABLE public.proxy_grant_servers (
    node_id text NOT NULL,
    server_id uuid NOT NULL
);

CREATE TABLE public.proxy_grants (
    node_id text NOT NULL,
    token_hash text NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    generation bigint DEFAULT 1 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT proxy_grants_generation_check CHECK ((generation > 0)),
    CONSTRAINT proxy_grants_node_id_check CHECK ((node_id ~ '^[A-Za-z0-9._-]{1,64}$'::text)),
    CONSTRAINT proxy_grants_token_hash_check CHECK ((token_hash ~ '^[a-f0-9]{64}$'::text))
);

CREATE TABLE public.recovery_admission (
    singleton boolean DEFAULT true NOT NULL,
    epoch uuid NOT NULL,
    held boolean NOT NULL,
    prepared_at timestamp with time zone DEFAULT now() NOT NULL,
    admitted_at timestamp with time zone,
    evidence_hash text,
    CONSTRAINT recovery_admission_check CHECK (((held AND (admitted_at IS NULL) AND (evidence_hash IS NULL)) OR ((NOT held) AND (admitted_at IS NOT NULL) AND (evidence_hash ~ '^[0-9a-f]{64}$'::text)))),
    CONSTRAINT recovery_admission_singleton_check CHECK (singleton)
);

CREATE TABLE public.recovery_admission_audit (
    id uuid DEFAULT uuidv7() NOT NULL,
    epoch uuid NOT NULL,
    action text NOT NULL,
    evidence jsonb DEFAULT '{}'::jsonb NOT NULL,
    recorded_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT recovery_admission_audit_action_check CHECK ((action = ANY (ARRAY['prepared'::text, 'admitted'::text])))
);

CREATE TABLE public.route_config_state (
    singleton boolean DEFAULT true NOT NULL,
    revision bigint DEFAULT 1 NOT NULL,
    CONSTRAINT route_config_state_revision_check CHECK ((revision >= 1)),
    CONSTRAINT route_config_state_singleton_check CHECK (singleton)
);

CREATE TABLE public.sync_run_items (
    sync_run_id uuid NOT NULL,
    file_id character varying(64) NOT NULL,
    play_key character varying(128),
    file_category character varying(32) NOT NULL,
    remote_rel_path text NOT NULL,
    size_bytes bigint NOT NULL,
    sha1 character varying(64),
    remote_mtime timestamp with time zone
);

CREATE TABLE public.sync_runs (
    id uuid DEFAULT uuidv7() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    task_id uuid NOT NULL,
    run_seq bigint NOT NULL,
    mode character varying(32) NOT NULL,
    status character varying(32) NOT NULL,
    failed_dirs integer DEFAULT 0 NOT NULL,
    baseline_video_count integer DEFAULT 0 NOT NULL,
    baseline_meta_count integer DEFAULT 0 NOT NULL,
    bfs_checkpoint jsonb,
    stats jsonb DEFAULT '{}'::jsonb NOT NULL,
    error_summary text,
    started_at timestamp with time zone DEFAULT now() NOT NULL,
    finished_at timestamp with time zone,
    cancel_requested boolean DEFAULT false NOT NULL,
    progress jsonb DEFAULT '{}'::jsonb NOT NULL,
    scope_path text,
    requested_target_id text,
    scope_kind text DEFAULT 'subtree'::text NOT NULL,
    CONSTRAINT sync_runs_directory_scope CHECK (((scope_kind <> 'directory'::text) OR (((mode)::text = 'PATH_TRIGGER'::text) AND (requested_target_id IS NOT NULL) AND (scope_path IS NOT NULL)))),
    CONSTRAINT sync_runs_requested_target_check CHECK (((requested_target_id IS NULL) OR ((scope_path IS NOT NULL) AND ((((mode)::text = 'PATH_TRIGGER'::text) AND (((scope_kind = 'subtree'::text) AND (scope_path <> ''::text) AND (requested_target_id ~ '^[1-9][0-9]{0,18}$'::text)) OR ((scope_kind = 'directory'::text) AND (requested_target_id ~ '^(0|[1-9][0-9]{0,18})$'::text)))) OR (((mode)::text = ANY ((ARRAY['FULL'::character varying, 'INCREMENTAL'::character varying])::text[])) AND (scope_kind = 'subtree'::text) AND (requested_target_id ~ '^(0|[1-9][0-9]{0,18})$'::text) AND (((mode)::text <> 'INCREMENTAL'::text) OR (scope_path = ''::text))) OR (((mode)::text = 'EVENT'::text) AND (scope_kind = 'selection'::text) AND (scope_path = ''::text) AND (requested_target_id ~ '^(0|[1-9][0-9]{0,18})$'::text)))))),
    CONSTRAINT sync_runs_scope_kind_check CHECK ((scope_kind = ANY (ARRAY['subtree'::text, 'directory'::text, 'selection'::text]))),
    CONSTRAINT sync_runs_selection_scope CHECK (((scope_kind <> 'selection'::text) OR (((mode)::text = 'EVENT'::text) AND (requested_target_id IS NOT NULL) AND (scope_path = ''::text))))
);

CREATE TABLE public.sync_tasks (
    id uuid DEFAULT uuidv7() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    name character varying(128) NOT NULL,
    account_id uuid NOT NULL,
    remote_root_id character varying(64) NOT NULL,
    remote_root_path text NOT NULL,
    local_root text NOT NULL,
    last_run_seq bigint DEFAULT 0 NOT NULL,
    delete_budget_config jsonb DEFAULT '{}'::jsonb NOT NULL,
    soft_delete_scans integer DEFAULT 2 NOT NULL,
    max_component_bytes integer DEFAULT 240 NOT NULL,
    fsync_files boolean DEFAULT false NOT NULL,
    cron_expr character varying(64),
    enabled boolean DEFAULT true NOT NULL,
    incremental_watermark timestamp with time zone,
    incremental_cron_expr character varying(64),
    pending_alert_after timestamp with time zone,
    sync_options jsonb DEFAULT '{}'::jsonb NOT NULL,
    event_review_alert_after timestamp with time zone,
    library_generation bigint DEFAULT 1 NOT NULL,
    retired_at timestamp with time zone,
    incremental_schedule_generation uuid DEFAULT uuidv7() NOT NULL,
    CONSTRAINT sync_task_retired_disabled CHECK (((retired_at IS NULL) OR (NOT enabled))),
    CONSTRAINT sync_tasks_library_generation_check CHECK ((library_generation > 0))
);

CREATE TABLE public.task_event_jobs (
    id uuid DEFAULT uuidv7() NOT NULL,
    task_id uuid NOT NULL,
    file_id character varying(64) NOT NULL,
    hint jsonb NOT NULL,
    generation bigint DEFAULT 1 NOT NULL,
    pending boolean DEFAULT true NOT NULL,
    needs_review boolean DEFAULT false NOT NULL,
    issue_code character varying(64),
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    last_run_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    pending_since timestamp with time zone DEFAULT now() NOT NULL,
    observed_at timestamp with time zone DEFAULT now() NOT NULL,
    run_generation bigint,
    run_directory_id character varying(64),
    run_requires_review boolean DEFAULT false NOT NULL,
    run_known boolean DEFAULT false NOT NULL,
    library_request_id uuid
);

CREATE TABLE public.task_event_totals (
    task_id uuid NOT NULL,
    batches numeric DEFAULT 0 NOT NULL,
    directory_requests numeric DEFAULT 0 NOT NULL,
    merged_reconciliations numeric DEFAULT 0 NOT NULL,
    CONSTRAINT task_event_totals_batches_check CHECK ((batches >= (0)::numeric)),
    CONSTRAINT task_event_totals_directory_requests_check CHECK ((directory_requests >= (0)::numeric)),
    CONSTRAINT task_event_totals_merged_reconciliations_check CHECK ((merged_reconciliations >= (0)::numeric))
);

CREATE TABLE public.task_media_servers (
    task_id uuid NOT NULL,
    media_server_id uuid NOT NULL,
    library_id character varying(128),
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE public.task_prewarm (
    task_id uuid NOT NULL,
    enabled boolean DEFAULT false NOT NULL,
    cron_expr character varying(64) DEFAULT '0 0 18 * * *'::character varying NOT NULL,
    interval_secs integer DEFAULT 60 NOT NULL,
    max_items integer DEFAULT 100 NOT NULL,
    generation uuid DEFAULT uuidv7() NOT NULL,
    next_run_at timestamp with time zone,
    state jsonb DEFAULT '{}'::jsonb NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    manual_requested boolean DEFAULT false NOT NULL,
    auto_new boolean DEFAULT false NOT NULL,
    auto_next_at timestamp with time zone,
    CONSTRAINT task_prewarm_interval_secs_check CHECK (((interval_secs >= 10) AND (interval_secs <= 3600))),
    CONSTRAINT task_prewarm_max_items_check CHECK (((max_items >= 1) AND (max_items <= 1000)))
);

ALTER TABLE ONLY public.account_115_identities
    ADD CONSTRAINT account_115_identities_pkey PRIMARY KEY (account_id);

ALTER TABLE ONLY public.account_event_sources
    ADD CONSTRAINT account_event_sources_pkey PRIMARY KEY (account_id);

ALTER TABLE ONLY public.account_quota_states
    ADD CONSTRAINT account_quota_states_pkey PRIMARY KEY (account_id);

ALTER TABLE ONLY public.accounts
    ADD CONSTRAINT accounts_name_key UNIQUE (name);

ALTER TABLE ONLY public.accounts
    ADD CONSTRAINT accounts_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.application_settings
    ADD CONSTRAINT application_settings_key_key UNIQUE (key);

ALTER TABLE ONLY public.application_settings
    ADD CONSTRAINT application_settings_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.cloud_dirs
    ADD CONSTRAINT cloud_dirs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.cloud_dirs
    ADD CONSTRAINT cloud_dirs_task_id_dir_id_key UNIQUE (task_id, dir_id);

ALTER TABLE ONLY public.credential_recovery_archive_attempts
    ADD CONSTRAINT credential_recovery_archive_attempts_id_preparation_id_key UNIQUE (id, preparation_id);

ALTER TABLE ONLY public.credential_recovery_archive_attempts
    ADD CONSTRAINT credential_recovery_archive_attempts_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.credential_recovery_archive_attempts
    ADD CONSTRAINT credential_recovery_archive_attempts_preparation_id_ordinal_key UNIQUE (preparation_id, ordinal);

ALTER TABLE ONLY public.credential_recovery_authorizations
    ADD CONSTRAINT credential_recovery_authoriza_epoch_account_id_auth_session_key UNIQUE (epoch, account_id, auth_session_id);

ALTER TABLE ONLY public.credential_recovery_authorizations
    ADD CONSTRAINT credential_recovery_authorizations_account_id_token_version_key UNIQUE (account_id, token_version);

ALTER TABLE ONLY public.credential_recovery_authorizations
    ADD CONSTRAINT credential_recovery_authorizations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.credential_recovery_completions
    ADD CONSTRAINT credential_recovery_completions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.credential_recovery_completions
    ADD CONSTRAINT credential_recovery_completions_preparation_id_key UNIQUE (preparation_id);

ALTER TABLE ONLY public.credential_recovery_preparations
    ADD CONSTRAINT credential_recovery_preparations_id_account_id_key UNIQUE (id, account_id);

ALTER TABLE ONLY public.credential_recovery_preparations
    ADD CONSTRAINT credential_recovery_preparations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.library_cleanup_observations
    ADD CONSTRAINT library_cleanup_observations_pkey PRIMARY KEY (run_id);

ALTER TABLE ONLY public.library_clients
    ADD CONSTRAINT library_clients_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.library_clients
    ADD CONSTRAINT library_clients_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY public.library_coverage
    ADD CONSTRAINT library_coverage_pkey PRIMARY KEY (task_id, directory_id);

ALTER TABLE ONLY public.library_cron_cursors
    ADD CONSTRAINT library_cron_cursors_pkey PRIMARY KEY (task_id);

ALTER TABLE ONLY public.library_intent_dispositions
    ADD CONSTRAINT library_intent_dispositions_media_file_id_expected_row_vers_key UNIQUE (media_file_id, expected_row_version);

ALTER TABLE ONLY public.library_intent_dispositions
    ADD CONSTRAINT library_intent_dispositions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.library_missing
    ADD CONSTRAINT library_missing_pkey PRIMARY KEY (media_file_id);

ALTER TABLE ONLY public.library_observation_objects
    ADD CONSTRAINT library_observation_objects_pkey PRIMARY KEY (request_id, file_id);

ALTER TABLE ONLY public.library_observations
    ADD CONSTRAINT library_observations_pkey PRIMARY KEY (request_id);

ALTER TABLE ONLY public.library_request_retries
    ADD CONSTRAINT library_request_retries_pkey PRIMARY KEY (request_id);

ALTER TABLE ONLY public.library_request_retries
    ADD CONSTRAINT library_request_retries_task_id_idempotency_key_key UNIQUE (task_id, idempotency_key);

ALTER TABLE ONLY public.library_requests
    ADD CONSTRAINT library_requests_caller_id_idempotency_key_key UNIQUE (caller_id, idempotency_key);

ALTER TABLE ONLY public.library_requests
    ADD CONSTRAINT library_requests_organizer_request_id_key UNIQUE (organizer_request_id);

ALTER TABLE ONLY public.library_requests
    ADD CONSTRAINT library_requests_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.library_requests
    ADD CONSTRAINT library_requests_run_id_key UNIQUE (run_id);

ALTER TABLE ONLY public.library_subtree_members
    ADD CONSTRAINT library_subtree_members_pkey PRIMARY KEY (review_id, object_id);

ALTER TABLE ONLY public.library_subtree_reviews
    ADD CONSTRAINT library_subtree_reviews_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.library_subtree_reviews
    ADD CONSTRAINT library_subtree_reviews_request_id_directory_id_key UNIQUE (request_id, directory_id);

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_task_id_file_id_key UNIQUE (task_id, file_id);

ALTER TABLE ONLY public.media_refresh_intents
    ADD CONSTRAINT media_refresh_intents_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.media_refresh_intents
    ADD CONSTRAINT media_refresh_intents_task_id_media_server_id_key UNIQUE (task_id, media_server_id);

ALTER TABLE ONLY public.media_servers
    ADD CONSTRAINT media_servers_name_key UNIQUE (name);

ALTER TABLE ONLY public.media_servers
    ADD CONSTRAINT media_servers_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.organizer_claim_scopes
    ADD CONSTRAINT organizer_claim_scopes_pkey PRIMARY KEY (execution_id);

ALTER TABLE ONLY public.organizer_execution_checkpoints
    ADD CONSTRAINT organizer_execution_checkpoints_pkey PRIMARY KEY (execution_id, revision);

ALTER TABLE ONLY public.organizer_execution_controls
    ADD CONSTRAINT organizer_execution_controls_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.organizer_execution_dispositions
    ADD CONSTRAINT organizer_execution_dispositions_pkey PRIMARY KEY (execution_id);

ALTER TABLE ONLY public.organizer_executions
    ADD CONSTRAINT organizer_executions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.organizer_rules
    ADD CONSTRAINT organizer_rules_name_key UNIQUE (name);

ALTER TABLE ONLY public.organizer_rules
    ADD CONSTRAINT organizer_rules_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.organizer_runs
    ADD CONSTRAINT organizer_runs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.organizer_sync_completions
    ADD CONSTRAINT organizer_sync_completions_pkey PRIMARY KEY (execution_id);

ALTER TABLE ONLY public.organizer_sync_requests
    ADD CONSTRAINT organizer_sync_requests_execution_id_directory_step_key UNIQUE (execution_id, directory_step);

ALTER TABLE ONLY public.organizer_sync_requests
    ADD CONSTRAINT organizer_sync_requests_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.organizer_sync_requests
    ADD CONSTRAINT organizer_sync_requests_sync_run_id_key UNIQUE (sync_run_id);

ALTER TABLE ONLY public.organizer_task_claims
    ADD CONSTRAINT organizer_task_claims_pkey PRIMARY KEY (execution_id, task_id);

ALTER TABLE ONLY public.pending_deletes
    ADD CONSTRAINT pending_deletes_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.prewarm_targets
    ADD CONSTRAINT prewarm_targets_pkey PRIMARY KEY (media_file_id, media_server_id);

ALTER TABLE ONLY public.proxy_grant_servers
    ADD CONSTRAINT proxy_grant_servers_pkey PRIMARY KEY (node_id, server_id);

ALTER TABLE ONLY public.proxy_grants
    ADD CONSTRAINT proxy_grants_pkey PRIMARY KEY (node_id);

ALTER TABLE ONLY public.proxy_grants
    ADD CONSTRAINT proxy_grants_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY public.recovery_admission_audit
    ADD CONSTRAINT recovery_admission_audit_epoch_action_key UNIQUE (epoch, action);

ALTER TABLE ONLY public.recovery_admission_audit
    ADD CONSTRAINT recovery_admission_audit_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.recovery_admission
    ADD CONSTRAINT recovery_admission_pkey PRIMARY KEY (singleton);

ALTER TABLE ONLY public.route_config_state
    ADD CONSTRAINT route_config_state_pkey PRIMARY KEY (singleton);

ALTER TABLE ONLY public.sync_run_items
    ADD CONSTRAINT sync_run_items_pkey PRIMARY KEY (sync_run_id, file_id);

ALTER TABLE ONLY public.sync_runs
    ADD CONSTRAINT sync_runs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.sync_runs
    ADD CONSTRAINT sync_runs_task_id_run_seq_key UNIQUE (task_id, run_seq);

ALTER TABLE ONLY public.sync_tasks
    ADD CONSTRAINT sync_tasks_account_id_remote_root_id_key UNIQUE (account_id, remote_root_id);

ALTER TABLE ONLY public.sync_tasks
    ADD CONSTRAINT sync_tasks_local_root_key UNIQUE (local_root);

ALTER TABLE ONLY public.sync_tasks
    ADD CONSTRAINT sync_tasks_name_key UNIQUE (name);

ALTER TABLE ONLY public.sync_tasks
    ADD CONSTRAINT sync_tasks_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.task_event_jobs
    ADD CONSTRAINT task_event_jobs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY public.task_event_jobs
    ADD CONSTRAINT task_event_jobs_task_id_file_id_key UNIQUE (task_id, file_id);

ALTER TABLE ONLY public.task_event_totals
    ADD CONSTRAINT task_event_totals_pkey PRIMARY KEY (task_id);

ALTER TABLE ONLY public.task_media_servers
    ADD CONSTRAINT task_media_servers_pkey PRIMARY KEY (task_id, media_server_id);

ALTER TABLE ONLY public.task_prewarm
    ADD CONSTRAINT task_prewarm_pkey PRIMARY KEY (task_id);

CREATE INDEX credential_recovery_authorizations_current ON public.credential_recovery_authorizations USING btree (epoch, account_id, token_version DESC);

CREATE INDEX credential_recovery_preparations_account ON public.credential_recovery_preparations USING btree (account_id, id);

CREATE INDEX idx_media_files_task_play_key ON public.media_files USING btree (task_id, play_key) WHERE (play_key IS NOT NULL);

CREATE INDEX idx_media_files_task_sha1_size ON public.media_files USING btree (task_id, sha1, size_bytes) WHERE (sha1 IS NOT NULL);

CREATE INDEX idx_media_files_task_status ON public.media_files USING btree (task_id, status);

CREATE INDEX idx_media_resolve_active ON public.media_files USING btree (driver_kind, play_key) INCLUDE (id, account_id, task_id, file_category, size_bytes) WHERE ((status)::text = 'ACTIVE'::text);

CREATE INDEX library_clients_task_idx ON public.library_clients USING btree (task_id, id);

CREATE INDEX library_coverage_rotation_idx ON public.library_coverage USING btree (next_due, task_id, directory_id);

CREATE INDEX library_intent_dispositions_epoch_file ON public.library_intent_dispositions USING btree (epoch, media_file_id, expected_row_version DESC);

CREATE INDEX library_observations_archive_idx ON public.library_observations USING btree (completed_at, request_id) WHERE (state = 'complete'::text);

CREATE INDEX library_request_retries_original_idx ON public.library_request_retries USING btree (original_request_id);

CREATE UNIQUE INDEX library_requests_cron_key_idx ON public.library_requests USING btree (task_id, idempotency_key) WHERE (source = 'cron'::text);

CREATE UNIQUE INDEX library_requests_cron_pending_idx ON public.library_requests USING btree (task_id) WHERE ((source = 'cron'::text) AND (status <> ALL (ARRAY['succeeded'::text, 'failed'::text, 'cancelled'::text])));

CREATE UNIQUE INDEX library_requests_directory_active_idx ON public.library_requests USING btree (task_id, ((target ->> 'directory_id'::text))) WHERE ((source = ANY (ARRAY['scheduled'::text, 'event'::text])) AND (status = ANY (ARRAY['waiting'::text, 'running'::text])));

CREATE INDEX library_requests_due_idx ON public.library_requests USING btree (retry_after, id) WHERE (status = ANY (ARRAY['waiting'::text, 'running'::text]));

CREATE UNIQUE INDEX library_requests_event_key_idx ON public.library_requests USING btree (task_id, idempotency_key) WHERE (source = 'event_batch'::text);

CREATE UNIQUE INDEX library_requests_event_pending_idx ON public.library_requests USING btree (task_id) WHERE ((source = 'event_batch'::text) AND (status <> ALL (ARRAY['succeeded'::text, 'failed'::text, 'cancelled'::text])));

CREATE UNIQUE INDEX library_requests_manual_key_idx ON public.library_requests USING btree (task_id, idempotency_key) WHERE (source = 'manual'::text);

CREATE INDEX library_requests_task_idx ON public.library_requests USING btree (task_id, id);

CREATE INDEX library_subtree_unchecked_idx ON public.library_subtree_members USING btree (review_id, object_id) WHERE (fact IS NULL);

CREATE INDEX media_files_remote_parent_idx ON public.media_files USING btree (task_id, regexp_replace(remote_rel_path, '(^|/)[^/]+$'::text, ''::text)) WHERE ((status)::text <> 'DELETED'::text);

CREATE INDEX media_files_task_catalog_idx ON public.media_files USING btree (task_id, id);

CREATE INDEX media_refresh_due ON public.media_refresh_intents USING btree (due_at, id) WHERE (generation IS DISTINCT FROM settled_generation);

CREATE INDEX organizer_claim_scopes_account_idx ON public.organizer_claim_scopes USING btree (account_id);

CREATE INDEX organizer_execution_controls_order_idx ON public.organizer_execution_controls USING btree (execution_id, recorded_at, id);

CREATE UNIQUE INDEX organizer_executions_preview_once_idx ON public.organizer_executions USING btree (preview_run_id);

CREATE INDEX organizer_executions_rule_idx ON public.organizer_executions USING btree (rule_id, created_at DESC, id DESC);

CREATE INDEX organizer_rules_account_idx ON public.organizer_rules USING btree (account_id);

CREATE INDEX organizer_rules_retired_page_idx ON public.organizer_rules USING btree (id) WHERE (retired_at IS NOT NULL);

CREATE INDEX organizer_runs_rule_recent_idx ON public.organizer_runs USING btree (rule_id, started_at DESC, id DESC);

CREATE INDEX organizer_sync_requests_due_idx ON public.organizer_sync_requests USING btree (retry_after, id) WHERE (status = ANY (ARRAY['PENDING'::text, 'ACCEPTED'::text]));

CREATE INDEX organizer_task_claims_task_idx ON public.organizer_task_claims USING btree (task_id);

CREATE INDEX organizer_unfinished_capacity ON public.organizer_executions USING btree (id) WHERE (status <> 'COMPLETED'::text);

CREATE INDEX prewarm_targets_due_idx ON public.prewarm_targets USING btree (next_attempt_at, task_id);

CREATE INDEX sync_runs_retention_idx ON public.sync_runs USING btree (finished_at, id) WHERE (finished_at IS NOT NULL);

CREATE INDEX sync_tasks_retired_page_idx ON public.sync_tasks USING btree (id) WHERE (retired_at IS NOT NULL);

CREATE INDEX task_event_jobs_batch_idx ON public.task_event_jobs USING btree (task_id, pending_since, id) WHERE (pending = true);

CREATE INDEX task_event_jobs_due_idx ON public.task_event_jobs USING btree (next_attempt_at) WHERE (pending = true);

CREATE INDEX task_event_jobs_library_idx ON public.task_event_jobs USING btree (library_request_id) WHERE (library_request_id IS NOT NULL);

CREATE INDEX task_event_jobs_review_idx ON public.task_event_jobs USING btree (task_id) WHERE needs_review;

CREATE INDEX task_prewarm_due_idx ON public.task_prewarm USING btree (next_run_at, task_id) WHERE (enabled OR manual_requested);

CREATE UNIQUE INDEX uq_media_files_owned_local_path ON public.media_files USING btree (task_id, local_rel_path) WHERE ((local_rel_path IS NOT NULL) AND ((status)::text = ANY ((ARRAY['ACTIVE'::character varying, 'WRITING'::character varying, 'MOVING'::character varying, 'DELETE_FROZEN'::character varying, 'CONFLICT_MOVE'::character varying])::text[])));

CREATE UNIQUE INDEX uq_media_servers_listen_port ON public.media_servers USING btree (listen_port) WHERE ((route_host IS NULL) AND (listen_port IS NOT NULL));

CREATE UNIQUE INDEX uq_media_servers_resolver_host ON public.media_servers USING btree (resolver_host) WHERE (resolver_host IS NOT NULL);

CREATE UNIQUE INDEX uq_media_servers_route_host ON public.media_servers USING btree (route_host) WHERE (route_host IS NOT NULL);

CREATE UNIQUE INDEX uq_pending_deletes_active_file ON public.pending_deletes USING btree (media_file_id) WHERE ((resolution)::text = 'PENDING'::text);

CREATE TRIGGER account_quota_revision BEFORE UPDATE ON public.accounts FOR EACH ROW EXECUTE FUNCTION public.vane_bump_account_quota_revision();

CREATE TRIGGER application_settings_policy_revision AFTER INSERT OR DELETE OR UPDATE ON public.application_settings FOR EACH ROW EXECUTE FUNCTION public.bump_operator_policy_revision();

CREATE TRIGGER library_client_retirement_guard BEFORE INSERT ON public.library_clients FOR EACH ROW EXECUTE FUNCTION public.guard_retired_task_admission();

CREATE TRIGGER library_coverage_archive_guard BEFORE INSERT OR UPDATE OF request_id ON public.library_coverage FOR EACH ROW EXECUTE FUNCTION public.guard_archived_observation_reference();

CREATE TRIGGER library_missing_archive_guard BEFORE INSERT OR UPDATE OF last_observation_id ON public.library_missing FOR EACH ROW EXECUTE FUNCTION public.guard_archived_observation_reference();

CREATE TRIGGER library_request_retirement_guard BEFORE INSERT ON public.library_requests FOR EACH ROW EXECUTE FUNCTION public.guard_retired_task_admission();

CREATE TRIGGER media_servers_route_revision AFTER INSERT OR DELETE OR UPDATE ON public.media_servers FOR EACH ROW EXECUTE FUNCTION public.bump_route_config_revision();

CREATE TRIGGER organizer_rules_retirement_guard BEFORE UPDATE ON public.organizer_rules FOR EACH ROW EXECUTE FUNCTION public.freeze_retired_resource();

CREATE TRIGGER preserve_credential_recovery_archive_attempt BEFORE DELETE OR UPDATE ON public.credential_recovery_archive_attempts FOR EACH ROW EXECUTE FUNCTION public.preserve_credential_recovery_disposition();

CREATE TRIGGER preserve_credential_recovery_authorization BEFORE DELETE OR UPDATE ON public.credential_recovery_authorizations FOR EACH ROW EXECUTE FUNCTION public.preserve_credential_recovery_authorization();

CREATE TRIGGER preserve_credential_recovery_completion BEFORE DELETE OR UPDATE ON public.credential_recovery_completions FOR EACH ROW EXECUTE FUNCTION public.preserve_credential_recovery_disposition();

CREATE TRIGGER preserve_credential_recovery_preparation BEFORE DELETE OR UPDATE ON public.credential_recovery_preparations FOR EACH ROW EXECUTE FUNCTION public.preserve_credential_recovery_disposition();

CREATE TRIGGER preserve_library_intent_disposition BEFORE DELETE OR UPDATE ON public.library_intent_dispositions FOR EACH ROW EXECUTE FUNCTION public.preserve_library_intent_disposition();

CREATE TRIGGER sync_run_retirement_guard BEFORE INSERT ON public.sync_runs FOR EACH ROW EXECUTE FUNCTION public.guard_retired_task_admission();

CREATE TRIGGER sync_runs_event_totals AFTER INSERT OR UPDATE OF stats, status ON public.sync_runs FOR EACH ROW EXECUTE FUNCTION public.vane_record_event_totals();

CREATE TRIGGER sync_tasks_library_generation BEFORE UPDATE ON public.sync_tasks FOR EACH ROW EXECUTE FUNCTION public.bump_library_generation();

CREATE TRIGGER sync_tasks_retirement_guard BEFORE UPDATE ON public.sync_tasks FOR EACH ROW EXECUTE FUNCTION public.freeze_retired_resource();

CREATE TRIGGER sync_tasks_route_revision_insert_delete AFTER INSERT OR DELETE ON public.sync_tasks FOR EACH ROW EXECUTE FUNCTION public.bump_route_config_revision();

CREATE TRIGGER sync_tasks_route_revision_root_update AFTER UPDATE OF local_root ON public.sync_tasks FOR EACH ROW EXECUTE FUNCTION public.bump_route_config_revision();

CREATE TRIGGER task_media_servers_route_revision AFTER INSERT OR DELETE OR UPDATE ON public.task_media_servers FOR EACH ROW EXECUTE FUNCTION public.bump_route_config_revision();

ALTER TABLE ONLY public.account_115_identities
    ADD CONSTRAINT account_115_identities_account_id_fkey FOREIGN KEY (account_id) REFERENCES public.accounts(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.account_event_sources
    ADD CONSTRAINT account_event_sources_account_id_fkey FOREIGN KEY (account_id) REFERENCES public.accounts(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.account_quota_states
    ADD CONSTRAINT account_quota_states_account_id_fkey FOREIGN KEY (account_id) REFERENCES public.accounts(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.cloud_dirs
    ADD CONSTRAINT cloud_dirs_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.credential_recovery_archive_attempts
    ADD CONSTRAINT credential_recovery_archive_a_epoch_account_id_auth_sessio_fkey FOREIGN KEY (epoch, account_id, auth_session_id) REFERENCES public.credential_recovery_authorizations(epoch, account_id, auth_session_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.credential_recovery_archive_attempts
    ADD CONSTRAINT credential_recovery_archive_atte_preparation_id_account_id_fkey FOREIGN KEY (preparation_id, account_id) REFERENCES public.credential_recovery_preparations(id, account_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.credential_recovery_completions
    ADD CONSTRAINT credential_recovery_completio_epoch_account_id_auth_sessio_fkey FOREIGN KEY (epoch, account_id, auth_session_id) REFERENCES public.credential_recovery_authorizations(epoch, account_id, auth_session_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.credential_recovery_completions
    ADD CONSTRAINT credential_recovery_completio_final_attempt_id_preparation_fkey FOREIGN KEY (final_attempt_id, preparation_id) REFERENCES public.credential_recovery_archive_attempts(id, preparation_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.credential_recovery_completions
    ADD CONSTRAINT credential_recovery_completions_preparation_id_account_id_fkey FOREIGN KEY (preparation_id, account_id) REFERENCES public.credential_recovery_preparations(id, account_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.credential_recovery_preparations
    ADD CONSTRAINT credential_recovery_preparati_epoch_account_id_auth_sessio_fkey FOREIGN KEY (epoch, account_id, auth_session_id) REFERENCES public.credential_recovery_authorizations(epoch, account_id, auth_session_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_cleanup_observations
    ADD CONSTRAINT library_cleanup_observations_run_id_fkey FOREIGN KEY (run_id) REFERENCES public.sync_runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.library_clients
    ADD CONSTRAINT library_clients_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_coverage
    ADD CONSTRAINT library_coverage_request_id_fkey FOREIGN KEY (request_id) REFERENCES public.library_requests(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_coverage
    ADD CONSTRAINT library_coverage_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_cron_cursors
    ADD CONSTRAINT library_cron_cursors_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_missing
    ADD CONSTRAINT library_missing_last_observation_id_fkey FOREIGN KEY (last_observation_id) REFERENCES public.library_cleanup_observations(run_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_missing
    ADD CONSTRAINT library_missing_media_file_id_fkey FOREIGN KEY (media_file_id) REFERENCES public.media_files(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_observation_objects
    ADD CONSTRAINT library_observation_objects_request_id_fkey FOREIGN KEY (request_id) REFERENCES public.library_observations(request_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_observations
    ADD CONSTRAINT library_observations_request_id_fkey FOREIGN KEY (request_id) REFERENCES public.library_requests(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_request_retries
    ADD CONSTRAINT library_request_retries_original_request_id_fkey FOREIGN KEY (original_request_id) REFERENCES public.library_requests(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_request_retries
    ADD CONSTRAINT library_request_retries_request_id_fkey FOREIGN KEY (request_id) REFERENCES public.library_requests(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_request_retries
    ADD CONSTRAINT library_request_retries_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_requests
    ADD CONSTRAINT library_requests_caller_id_fkey FOREIGN KEY (caller_id) REFERENCES public.library_clients(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_requests
    ADD CONSTRAINT library_requests_organizer_request_id_fkey FOREIGN KEY (organizer_request_id) REFERENCES public.organizer_sync_requests(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_requests
    ADD CONSTRAINT library_requests_run_id_fkey FOREIGN KEY (run_id) REFERENCES public.sync_runs(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_requests
    ADD CONSTRAINT library_requests_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_subtree_members
    ADD CONSTRAINT library_subtree_members_review_id_fkey FOREIGN KEY (review_id) REFERENCES public.library_subtree_reviews(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.library_subtree_reviews
    ADD CONSTRAINT library_subtree_reviews_request_id_fkey FOREIGN KEY (request_id) REFERENCES public.library_observations(request_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_account_id_fkey FOREIGN KEY (account_id) REFERENCES public.accounts(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.media_files
    ADD CONSTRAINT media_files_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.media_refresh_intents
    ADD CONSTRAINT media_refresh_intents_task_id_media_server_id_fkey FOREIGN KEY (task_id, media_server_id) REFERENCES public.task_media_servers(task_id, media_server_id) ON DELETE CASCADE;

ALTER TABLE ONLY public.organizer_claim_scopes
    ADD CONSTRAINT organizer_claim_scopes_account_id_fkey FOREIGN KEY (account_id) REFERENCES public.accounts(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_claim_scopes
    ADD CONSTRAINT organizer_claim_scopes_execution_id_fkey FOREIGN KEY (execution_id) REFERENCES public.organizer_executions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_execution_checkpoints
    ADD CONSTRAINT organizer_execution_checkpoints_execution_id_fkey FOREIGN KEY (execution_id) REFERENCES public.organizer_executions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_execution_controls
    ADD CONSTRAINT organizer_execution_controls_execution_id_fkey FOREIGN KEY (execution_id) REFERENCES public.organizer_executions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_execution_dispositions
    ADD CONSTRAINT organizer_execution_dispositions_execution_id_fkey FOREIGN KEY (execution_id) REFERENCES public.organizer_executions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_executions
    ADD CONSTRAINT organizer_executions_preview_run_id_fkey FOREIGN KEY (preview_run_id) REFERENCES public.organizer_runs(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_executions
    ADD CONSTRAINT organizer_executions_rule_id_fkey FOREIGN KEY (rule_id) REFERENCES public.organizer_rules(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_rules
    ADD CONSTRAINT organizer_rules_account_id_fkey FOREIGN KEY (account_id) REFERENCES public.accounts(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_runs
    ADD CONSTRAINT organizer_runs_rule_id_fkey FOREIGN KEY (rule_id) REFERENCES public.organizer_rules(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.organizer_sync_completions
    ADD CONSTRAINT organizer_sync_completions_execution_id_fkey FOREIGN KEY (execution_id) REFERENCES public.organizer_executions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_sync_requests
    ADD CONSTRAINT organizer_sync_requests_execution_id_fkey FOREIGN KEY (execution_id) REFERENCES public.organizer_sync_completions(execution_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_sync_requests
    ADD CONSTRAINT organizer_sync_requests_sync_run_id_fkey FOREIGN KEY (sync_run_id) REFERENCES public.sync_runs(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_sync_requests
    ADD CONSTRAINT organizer_sync_requests_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_task_claims
    ADD CONSTRAINT organizer_task_claims_execution_id_fkey FOREIGN KEY (execution_id) REFERENCES public.organizer_executions(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.organizer_task_claims
    ADD CONSTRAINT organizer_task_claims_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.pending_deletes
    ADD CONSTRAINT pending_deletes_media_file_id_fkey FOREIGN KEY (media_file_id) REFERENCES public.media_files(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.pending_deletes
    ADD CONSTRAINT pending_deletes_sync_run_id_fkey FOREIGN KEY (sync_run_id) REFERENCES public.sync_runs(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.pending_deletes
    ADD CONSTRAINT pending_deletes_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.prewarm_targets
    ADD CONSTRAINT prewarm_targets_media_file_id_fkey FOREIGN KEY (media_file_id) REFERENCES public.media_files(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.prewarm_targets
    ADD CONSTRAINT prewarm_targets_media_server_id_fkey FOREIGN KEY (media_server_id) REFERENCES public.media_servers(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.prewarm_targets
    ADD CONSTRAINT prewarm_targets_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.proxy_grant_servers
    ADD CONSTRAINT proxy_grant_servers_node_id_fkey FOREIGN KEY (node_id) REFERENCES public.proxy_grants(node_id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.proxy_grant_servers
    ADD CONSTRAINT proxy_grant_servers_server_id_fkey FOREIGN KEY (server_id) REFERENCES public.media_servers(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.sync_run_items
    ADD CONSTRAINT sync_run_items_sync_run_id_fkey FOREIGN KEY (sync_run_id) REFERENCES public.sync_runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.sync_runs
    ADD CONSTRAINT sync_runs_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.sync_tasks
    ADD CONSTRAINT sync_tasks_account_id_fkey FOREIGN KEY (account_id) REFERENCES public.accounts(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.task_event_jobs
    ADD CONSTRAINT task_event_jobs_last_run_id_fkey FOREIGN KEY (last_run_id) REFERENCES public.sync_runs(id) ON DELETE SET NULL;

ALTER TABLE ONLY public.task_event_jobs
    ADD CONSTRAINT task_event_jobs_library_request_id_fkey FOREIGN KEY (library_request_id) REFERENCES public.library_requests(id) ON DELETE RESTRICT;

ALTER TABLE ONLY public.task_event_jobs
    ADD CONSTRAINT task_event_jobs_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.task_event_totals
    ADD CONSTRAINT task_event_totals_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.task_media_servers
    ADD CONSTRAINT task_media_servers_media_server_id_fkey FOREIGN KEY (media_server_id) REFERENCES public.media_servers(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.task_media_servers
    ADD CONSTRAINT task_media_servers_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE CASCADE;

ALTER TABLE ONLY public.task_prewarm
    ADD CONSTRAINT task_prewarm_task_id_fkey FOREIGN KEY (task_id) REFERENCES public.sync_tasks(id) ON DELETE CASCADE;

INSERT INTO public.route_config_state (singleton, revision) VALUES (TRUE, 1);
