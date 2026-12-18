import type { Run, Task } from "../src/api/types";

type Summary = NonNullable<NonNullable<Task["summary"]>["active_run"]>;

const current: Summary = {
  id: "run",
  run_seq: 7,
  mode: "FULL",
  status: "PAUSED_COOLDOWN",
  cancel_requested: false,
  started_at: "2026-12-18T12:00:00Z",
};

// @ts-expect-error The task list has no run statistics.
current.stats;
// @ts-expect-error Failure counts require the detail endpoint.
current.failed_dirs;
// @ts-expect-error The task ID belongs to the enclosing row.
current.task_id;
// @ts-expect-error A summary must not be passed to a detail-only component.
const detail: Run = current;
