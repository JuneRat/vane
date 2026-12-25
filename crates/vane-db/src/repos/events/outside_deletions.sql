-- Read the previous hint before the upsert replaces it. The caller holds the
-- source row lock. Lock eligible jobs until the same transaction advances them.
SELECT j.id
FROM unnest($2::varchar[], $3::jsonb[]) d(file_id, hint)
JOIN sync_tasks t ON t.account_id=$1 AND t.enabled AND t.source_task_id IS NULL
JOIN account_event_sources s ON s.account_id=t.account_id
JOIN task_event_jobs j ON j.task_id=t.id AND j.file_id=d.file_id
JOIN library_requests q ON q.id=j.library_request_id AND q.task_id=t.id
JOIN sync_runs r ON r.id=j.last_run_id AND r.id=q.run_id AND r.task_id=t.id
WHERE d.hint->>'kind'='22' AND d.hint->>'file_id'=j.file_id
  AND d.hint->>'parent_id' IN ('0', j.hint->>'parent_id')
  AND d.hint->>'id' ~ '^[1-9][0-9]*$' AND j.hint->>'id' ~ '^[1-9][0-9]*$'
  AND d.hint->>'id'<>j.hint->>'id' AND j.hint->>'file_id'=j.file_id
  AND d.hint->>'name'=j.hint->>'name' AND d.hint->>'name'<>''
  AND d.hint->'is_dir'=j.hint->'is_dir'
  AND NOT j.pending AND NOT j.needs_review AND j.issue_code IS NULL AND j.run_generation IS NULL
  AND t.remote_root_id NOT IN ('0',j.file_id)
  AND s.enabled AND NOT s.coverage_gap AND s.issue_code IS NULL AND s.partial_snapshot='[]'
  AND s.coverage_checked_at>=now()-interval '1 day' AND s.last_success_at>=j.observed_at
  AND s.snapshot @> jsonb_build_array(j.hint)
  AND NOT EXISTS (SELECT FROM jsonb_array_elements(s.snapshot) h WHERE h->>'file_id'=j.file_id
                  AND h<>j.hint AND (coalesce(h->>'updated','') !~ '^[0-9]{10}$'
                       OR h->>'updated'>=j.hint->>'updated'))
  AND (SELECT jsonb_agg(h) FROM jsonb_array_elements($4::jsonb) h
       WHERE h->>'file_id'=j.file_id)=jsonb_build_array(d.hint)
  AND CASE WHEN j.hint->>'updated' ~ '^[0-9]{10}$' THEN to_timestamp((j.hint->>'updated')::bigint) END
      BETWEEN greatest(t.created_at,now()-interval '1 day') AND r.started_at
  AND CASE WHEN d.hint->>'updated' ~ '^[0-9]{10}$' THEN to_timestamp((d.hint->>'updated')::bigint) END
      BETWEEN r.finished_at AND now()
  -- Moving a directory can relocate descendants without any child events.
  AND NOT EXISTS (SELECT FROM jsonb_array_elements($4::jsonb) h
                  WHERE h->>'kind' IN ('6','20') AND h->'is_dir'='true'
                    AND (coalesce(h->>'updated','') !~ '^[0-9]{10}$'
                         OR h->>'updated'>=j.hint->>'updated'))
  -- As in library_events::settle_in_tx, incomplete may refer to a sibling. The job above
  -- must already be settled and the exact member below independently verified.
  AND q.source='event_batch' AND NOT q.cancel_requested
  AND ((q.status='succeeded' AND q.issue IS NULL)
       OR (q.status='needs_review' AND q.issue='incomplete'))
  AND q.id=r.id AND r.mode='EVENT' AND r.status='COMPLETED' AND r.failed_dirs=0
  AND r.stats->>'truncated_dirs'='0' AND r.stats->>'materialization_incomplete'='false'
  AND r.scope_kind=q.scope_kind AND r.requested_target_id=q.target->>'directory_id'
  AND r.scope_path=q.target->>'relative_path'
  AND r.stats->>'event_hints'=jsonb_array_length(q.event_batch->'members')::text
  AND q.target#>>'{binding,account_id}'=t.account_id::text
  AND q.target#>>'{binding,root_id}'=t.remote_root_id
  AND q.target#>>'{binding,root_path}'=t.remote_root_path
  AND q.target#>>'{binding,generation}'=t.library_generation::text
  AND q.event_batch->>'source_generation'=s.generation::text
  AND EXISTS (
    SELECT FROM jsonb_array_elements(q.event_batch->'members') m
    WHERE m->>'job_id'=j.id::text AND m->>'generation'=j.generation::text
      AND m->>'file_id'=j.file_id AND m->'known'='false' AND m->'requires_review'='false'
      AND m->'recursive'=d.hint->'is_dir'
      AND (r.stats->'event_outside_directories') ? (m->>'directory_id')
      AND ((m->'recursive'='true' AND m->>'directory_id'=j.file_id AND j.hint->>'kind'='17')
        OR (m->'recursive'='false' AND m->>'directory_id'=j.hint->>'parent_id'
            AND j.hint->>'kind' IN ('2','6','23','24')
            AND d.hint->>'size'=j.hint->>'size' AND d.hint->>'size' ~ '^[0-9]+$'
            AND d.hint->>'sha1'=j.hint->>'sha1' AND d.hint->>'sha1' ~ '^[0-9a-fA-F]{40}$')))
  AND NOT EXISTS (SELECT FROM organizer_executions e JOIN organizer_rules o ON o.id=e.rule_id
                  WHERE o.account_id=t.account_id AND e.status<>'COMPLETED')
  AND NOT EXISTS (SELECT FROM sync_tasks a WHERE a.account_id=t.account_id AND (
    a.remote_root_id=j.file_id
    OR EXISTS (SELECT FROM media_files WHERE task_id=a.id AND file_id=j.file_id)
    OR EXISTS (SELECT FROM cloud_dirs WHERE task_id=a.id AND (dir_id=j.file_id OR parent_dir_id=j.file_id))
    OR EXISTS (SELECT FROM library_coverage WHERE task_id=a.id AND directory_id=j.file_id)
    OR EXISTS (SELECT FROM library_subtree_reviews v JOIN library_requests l ON l.id=v.request_id
               WHERE l.task_id=a.id AND (v.directory_id=j.file_id OR EXISTS (
                 SELECT FROM library_subtree_members b WHERE b.review_id=v.id AND b.object_id=j.file_id)))))
FOR UPDATE OF j
