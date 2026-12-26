export type Runtime = {
  refresh_cooldown_until: string | null;
  sync_cooldown_until: string | null;
  playback_cooldown_until: string | null;
  window_snapshot: {
    windows: { minute: number; hour: number };
    breakers: Record<string, { state: string; effective_factor: number }>;
  } | null;
};
export type RegisteredDriver = {
  driver_kind: string;
  capabilities: {
    sync: boolean;
    incremental: boolean;
    profile: boolean;
    device_login: boolean;
    combined_login: boolean;
    events: boolean;
    offline_download: boolean;
    create_directory?: boolean;
    organizer: boolean;
  };
};
export type Account = RegisteredDriver & {
  token_version: number;
  id: string;
  name: string;
  status: string;
  ip_scope: string;
  limits: Record<string, number>;
  refresh_token_expires_at: string;
  quota_state: Runtime;
  events?: EventStatus;
};
export type Server = {
  id: string;
  name: string;
  server_kind: string;
  upstream_url: string;
  route_host: string | null;
  listen_port: number | null;
  path_prefix_map: { container: string; host: string }[];
  enabled: boolean;
  bound_tasks?: string[];
};
// GET /sync-tasks projects only the current run's six summary fields.
export type ActiveRunSummary = Pick<Run, "id" | "run_seq" | "mode" | "started_at"> & {
  status: "RUNNING" | "PAUSED_COOLDOWN";
  cancel_requested: boolean;
};

export type Task = {
  source_task_id?: string | null;

  id: string;
  name: string;
  account_id: string;
  remote_root_id: string;
  remote_root_path: string;
  local_root: string;
  enabled: boolean;
  cron_expr: null;
  incremental_cron_expr: string | null;
  incremental_watermark: string | null;
  delete_budget: { video: Thresholds; meta: Thresholds };
  soft_delete_scans: number;
  max_component_bytes: number;
  fsync_files: boolean;
  sync_options: SyncOptions;
  has_records: boolean;
  summary?: {
    initial_scan?: "unconfirmed" | "sampled" | "failed" | "cancelled" | "complete";
    multi_output?: boolean;
    output_review?: boolean;
    output_catchup?: string[] | null;
    active_run: ActiveRunSummary | null;
    server_count: string;
    bound_servers?: { id: string; name: string; server_kind: string; enabled: boolean; library_id: string | null }[];
    conflict_count: string;
    pending_delete_count: string;
    events_pending: string;
    events_needs_review: string;
    prewarm_enabled?: boolean;
    prewarm_auto_new?: boolean;
    prewarm_manual_requested?: boolean;
    prewarm_status?: string;
    prewarm_automatic_pending?: string;
  };
};
export type SyncOptions = {
  exclude_dirs: string[];
  exclude_files: string[];
  min_video_bytes: number;
  download_nfo: boolean;
  download_subtitles: boolean;
  download_images: boolean;
};
export type Thresholds = {
  max_count: number;
  min_count: number;
  percent: number;
};
export type ProxyNode = {
  node_id: string;
  last_seen_at: string;
  snapshot_etag: string;
};
export type ProxyGrant = {
  node_id: string;
  enabled: boolean;
  generation: number;
  server_ids: string[];
};
export type ProxyGrantToken = {
  node_id: string;
  generation: number;
  token: string;
};
export type WebhookClient = {
  id: string;
  task_id: string;
  name: string;
  enabled: boolean;
};
export type WebhookClientCreated = {
  id: string;
  task_id: string;
  token: string;
};
export type RunProgress = {
  stage: string;
  updated_at: string | null;
  processed_files: number;
  total_files: number | null;
  activities: { kind: string; path: string | null; file_id: string | null }[];
  issues: {
    code: string;
    path: string | null;
    file_id: string | null;
    at: string;
  }[];
  dropped_issues: number;
};
export type Run = {
  request_owned?: boolean;
  scope_path?: string | null;
  progress?: RunProgress | null;
  cancel_requested?: boolean;
  id: string;
  task_id: string;
  mode: string;
  status: string;
  run_seq: number;
  failed_dirs: number;
  stats: Record<string, number | string[] | boolean>;
  started_at: string;
  finished_at: string | null;
  error_summary: string | null;
};
export type LibraryRequest = {
  request_id: string;
  run_id: string;
  task_id: string;
  path: string;
  directory_id: string;
  source: "manual" | "webhook" | "organizer" | "scheduled" | "event" | "cron" | "event_batch";
  scope: "subtree" | "directory" | "selection";
  actions: "upsert" | "reconcile";
  events?: { source_generation: number; members: { job_id: string; generation: number; file_id: string; directory_id: string; recursive: boolean; requires_review: boolean; known: boolean }[] } | null;
  cron?: { generation: string; expression: string; due_at: number } | null;
  manual: { mode: "FULL" | "INCREMENTAL"; force: boolean } | null;
  state: "waiting" | "running" | "needs_review" | "succeeded" | "failed" | "cancelled";
  issue: string | null;
  cancel_requested: boolean;
  retry_supported?: boolean;
};
export type Pending = {
  media_file_id?: string;
  id: string;
  task_id: string;
  local_rel_path: string;
  file_id: string;
};
export type Binding = { media_server_id: string; library_id: string | null };
export type MediaRefreshState = "idle" | "pending" | "sending" | "accepted" | "retry" | "rejected" | "unknown";
export type MediaRefreshBlocker = "recovery_held" | "task_disabled" | "server_disabled" | "invalid_configuration";
export type MediaRefreshStatus = {
  media_server_id: string;
  server_name: string;
  server_kind: string;
  library_id: string | null;
  state: MediaRefreshState;
  last_result: MediaRefreshState | null;
  blocked_by: MediaRefreshBlocker[];
  waiting_since: string | null;
  sending_at: string | null;
  next_attempt_at: string | null;
  newer_pending: boolean;
};
export type MediaRefreshPage = { items: MediaRefreshStatus[]; next: string | null };
export type Library = { id: string; name: string; locations?: string[] };
export type Data = {
  accounts: Account[];
  servers: Server[];
  tasks: Task[];
  runs: Run[];
  pending: Pending[];
  health: { status: string; database: string; version: string };
};

export type RecoveryHoldMode = "maintenance" | "recovery";

export type RecoveryStatus = {
  held: boolean;
  mode?: RecoveryHoldMode;
  prepared_at?: string | null;
  admitted_at?: string | null;
};

export type Overview = {
  recovery?: RecoveryStatus | null;
  health: Data["health"] & { uptime_secs: number };
  counts: Record<string, string>;
  alerts: {
    kind: string;
    entity_type: string;
    entity_id: string;
    entity_name: string;
    count: string;
    expires_at: string | null;
  }[];
  recent_runs: Run[];
};
export type Action = (
  fn: () => Promise<unknown>,
  message: string,
) => Promise<void>;
export type Call = <T>(
  path: string,
  method?: string,
  body?: unknown,
  signal?: AbortSignal,
) => Promise<T>;

export type EventMetrics = {
  pending: string;
  needs_review: string;
  oldest_pending_at: string | null;
  batches: string;
  directory_requests: string;
  merged_reconciliations: string;
  quiet_seconds: number;
  max_wait_seconds: number;
  batch_max_hints: number;
};
export type EventStatus = {
  metrics?: EventMetrics;
  configured: boolean;
  enabled: boolean;
  coverage_gap?: boolean;
  gap_start?: string | null;
  gap_end?: string | null;
  last_success_at?: string | null;
  issue_code?: string | null;
  pending: string;
  needs_review: string;
};
export type EventJob = {
  id: string;
  file_id: string;
  name: string;
  parent_id: string;
  pending: boolean;
  needs_review: boolean;
  issue_code: string | null;
  last_run_id: string | null;
};
export type EventQueue = { items: EventJob[]; metrics?: EventMetrics };
export type PrewarmSettings = {
  enabled: boolean;
  auto_new: boolean;
  cron_expr: string;
  interval_secs: number;
  max_items: number;
};
export type PrewarmView = {
  automatic_pending: number;
  automatic_failed: number;
  automatic_warmed: number;
  automatic_skipped: number;
  config: PrewarmSettings;
  manual_requested: boolean;
  next_run_at: string | null;
  state: {
    status: string;
    backfill?: { checked: number; warmed: number; skipped: number; failed: number };
    checked: number;
    warmed: number;
    skipped: number;
    failed: number;
    message: string | null;
  };
};

export type ManagedFile = {
  id: string;
  task_id: string;
  file_id: string;
  category: string;
  status: string;
  remote_rel_path: string;
  local_rel_path: string | null;
  pending_target_path: string | null;
  size_bytes: string;
  sha1: string | null;
  remote_mtime: string | null;
  last_seen_at: string;
  row_version: string;
  delete_protected: boolean;
  can_retry: boolean;
  can_rebuild_strm: boolean;
};
export type ManagedFilePage = { items: ManagedFile[]; next: string | null };
export type ManagedFileDetail = {
  same_path?: ManagedFile[];
  observation?: { run_id: string; status: string; execution_id: string | null } | null;
  file: ManagedFile;
  task: {
    id: string;
    name: string;
    remote_root_path: string;
    local_root: string;
  };
  local: { state: string; checked_at: string };
};

export type DiagnosticSample = { id: string; path: string };
export type DiagnosticCheck = {
  id: string;
  title: string;
  status: "PASS" | "FAIL" | "WARN" | "SKIP";
  detail: string;
  advice: string;
};
export type DiagnosticReport = {
  task_id: string;
  media_server_id: string;
  checked_at: string;
  checks: DiagnosticCheck[];
};

export type ApprovalReport = {
  resolved: string[];
  cancelled_reappeared: string[];
  skipped_stale: { id: string; reason: string }[];
  left_pending: number;
  aborted: string | null;
};

export type Directory = { id: string; name: string; path: string };
export type OfflineTask = {
  info_hash: string;
  name: string | null;
  status: "PENDING" | "DOWNLOADING" | "COMPLETED" | "FAILED" | "UNKNOWN";
  percent_done: number | null;
  size_bytes: string | null;
  file_id: string | null;
  wp_path_id: string | null;
  added_at: string | null;
  updated_at: string | null;
};
export type OfflineTaskPage = {
  page: number;
  page_count: string | null;
  count: string | null;
  next_page: string | null;
  tasks: OfflineTask[];
  updated_at: string | null;
  error: string | null;
};
export type OfflineAddResult = {
  index: number;
  success: boolean;
  code: number;
  message: string;
  info_hash: string | null;
};
export type DirectoryPage = {
  can_create_directory?: boolean;
  current: Directory;
  breadcrumbs: Directory[];
  directories: Directory[];
  next_offset: string | null;
};

export type PlaybackFailureStage = "authorization" | "routing" | "scope" | "mapping" | "quota" | "upstream" | "response" | "unknown";
export type LogSource = {
  node_id: string;
  local: boolean;
  stale: boolean;
  capacity: number;
  last_report_at: string | null;
};
export type PlaybackFailure = {
  media_file_id?: string | null;
  id: string;
  node_id: string;
  at: string;
  status: number;
  stage: PlaybackFailureStage;
  reason: string | null;
  action: string | null;
  listener: "client" | "internal" | null;
  kind: string | null;
  method: string | null;
  server_id: string | null;
  task_id: string | null;
  elapsed_ms: number | null;
};
export type PlaybackFailurePage = {
  items: PlaybackFailure[];
  next_before: string | null;
  sources: LogSource[];
  scope: "recent_memory" | "local_archive";
  as_of: string;
  window_start: string;
  summary: {
    redirects?: number;
    transcodes?: number;
    failures: number;
    affected_nodes: number;
    affected_servers: number;
    affected_tasks: number;
    by_stage: Partial<Record<PlaybackFailureStage, number>>;
    by_status: Record<string, number>;
    latest_at: string | null;
  };
};
