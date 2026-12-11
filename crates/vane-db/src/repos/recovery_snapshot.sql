SELECT jsonb_build_object(
 'tasks', COALESCE((SELECT jsonb_agg(to_jsonb(t) ORDER BY id) FROM sync_tasks t),'[]'::jsonb),
 'rules', COALESCE((SELECT jsonb_agg(to_jsonb(r) ORDER BY id) FROM organizer_rules r),'[]'::jsonb),
 'accounts', COALESCE((SELECT jsonb_agg(jsonb_build_object('id',a.id,'status',a.status,'version',a.token_version,'driver',a.driver_kind,'identity',i.user_id,'auth_session',i.last_auth_session_id,'credential_hash',md5(a.credentials_enc::text)) ORDER BY a.id) FROM accounts a LEFT JOIN account_115_identities i ON i.account_id=a.id),'[]'::jsonb),
 'servers', COALESCE((SELECT jsonb_agg((to_jsonb(s)-'api_key_enc') || jsonb_build_object('credential_hash',md5(s.api_key_enc::text)) ORDER BY id) FROM media_servers s),'[]'::jsonb),
 'bindings', COALESCE((SELECT jsonb_agg(to_jsonb(b) ORDER BY task_id,media_server_id) FROM task_media_servers b),'[]'::jsonb),
 'cleanup_observations',jsonb_build_object('count',(SELECT count(*) FROM library_cleanup_observations),'hash',(SELECT md5(string_agg(md5(to_jsonb(c)::text),',' ORDER BY run_id)) FROM library_cleanup_observations c)),
 'subtree_reviews',jsonb_build_object('count',(SELECT count(*) FROM library_subtree_reviews),'members',(SELECT count(*) FROM library_subtree_members),'reviews_hash',(SELECT md5(string_agg(md5(to_jsonb(r)::text),',' ORDER BY id)) FROM library_subtree_reviews r),'facts_hash',(SELECT md5(string_agg(md5(to_jsonb(m)::text),',' ORDER BY review_id,object_id)) FROM library_subtree_members m)),
 'local_dispositions',jsonb_build_object('count',(SELECT count(*) FROM library_intent_dispositions),'latest',(SELECT id FROM library_intent_dispositions ORDER BY id DESC LIMIT 1)),
 'credential_authorizations',jsonb_build_object('count',(SELECT count(*) FROM credential_recovery_authorizations),'latest',(SELECT id FROM credential_recovery_authorizations ORDER BY id DESC LIMIT 1)),
 'credential_preparations',jsonb_build_object('count',(SELECT count(*) FROM credential_recovery_preparations),'latest',(SELECT id FROM credential_recovery_preparations ORDER BY id DESC LIMIT 1)),
 'credential_archive_attempts',jsonb_build_object('count',(SELECT count(*) FROM credential_recovery_archive_attempts),'latest',(SELECT id FROM credential_recovery_archive_attempts ORDER BY id DESC LIMIT 1)),
 'credential_completions',jsonb_build_object('count',(SELECT count(*) FROM credential_recovery_completions),'latest',(SELECT id FROM credential_recovery_completions ORDER BY id DESC LIMIT 1)),
 'blockers',jsonb_build_object(
   'credential_preparations',(SELECT count(*) FROM credential_recovery_preparations p WHERE NOT EXISTS(SELECT 1 FROM credential_recovery_completions c WHERE c.preparation_id=p.id)),
   'sync_runs',(SELECT count(*) FROM sync_runs WHERE status IN ('RUNNING','PAUSED_COOLDOWN')),
   'library_requests',(SELECT count(*) FROM library_requests WHERE status NOT IN ('succeeded','failed','cancelled')),
   'organizer_executions',(SELECT count(*) FROM organizer_executions e WHERE status NOT IN ('COMPLETED','FAILED') AND NOT EXISTS(SELECT 1 FROM organizer_execution_dispositions d WHERE d.execution_id=e.id)),
   'local_intents',(SELECT count(*) FROM media_files WHERE status IN ('WRITING','MOVING')),
   'pending_deletes',(SELECT count(*) FROM pending_deletes WHERE resolution='PENDING'),
   'prewarm_runs',(SELECT count(*) FROM task_prewarm WHERE manual_requested OR state->>'status' IN ('RUNNING','WAITING')),
   'prewarm_targets',(SELECT count(*) FROM prewarm_targets)
 ))
