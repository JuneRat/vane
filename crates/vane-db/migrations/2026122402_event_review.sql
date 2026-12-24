-- A settled review retains its immutable evidence but no longer owns the worker.
DROP INDEX public.library_requests_event_pending_idx;
CREATE UNIQUE INDEX library_requests_event_active_idx ON public.library_requests(task_id)
    WHERE source='event_batch' AND status IN ('waiting','running');
