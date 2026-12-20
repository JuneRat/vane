-- Persist pending incremental catchup for independent STRM outputs skipped
-- while their task lock was busy during source fan-out.
ALTER TABLE public.sync_tasks
    ADD COLUMN needs_output_catchup boolean NOT NULL DEFAULT false;

CREATE INDEX sync_tasks_output_catchup_idx
    ON public.sync_tasks USING btree (id)
    WHERE (source_task_id IS NOT NULL AND enabled AND retired_at IS NULL AND needs_output_catchup);
