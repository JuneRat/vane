export type Call = <T>(
  path: string,
  method?: string,
  body?: unknown,
) => Promise<T>;
export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}
export function client(token: string, signal?: AbortSignal): Call {
  return async <T>(path: string, method = "GET", body?: unknown) => {
    const res = await fetch(path, {
      method,
      signal,
      redirect: "error",
      cache: "no-store",
      headers: {
        Authorization: "Bearer " + token,
        ...(body === undefined ? {} : { "Content-Type": "application/json" }),
      },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!res.ok) {
      const error = await res.json().catch(() => null);
      throw new ApiError(
        res.status,
        error?.error?.message || "请求失败 " + res.status,
      );
    }
    return res.status === 204 ? (undefined as T) : res.json();
  };
}
export const base = "/api/v1";
export type Runtime = {
  refresh_cooldown_until: string | null;
  sync_cooldown_until: string | null;
  playback_cooldown_until: string | null;
  window_snapshot: {
    windows: { minute: number; hour: number };
    breakers: Record<string, { state: string; effective_factor: number }>;
  } | null;
};
export type Account = {
  id: string;
  name: string;
  status: string;
  ip_scope: string;
  limits: Record<string, number>;
  refresh_token_expires_at: string;
  quota_state: Runtime;
  events?: import("./event-sync").EventStatus;
};
export type Server = {
  id: string;
  name: string;
  server_kind: string;
  upstream_url: string;
  route_host: string | null;
  resolver_host: string | null;
  resolver_allow_cidrs: string[];
  listen_port: number | null;
  path_prefix_map: { container: string; host: string }[];
  enabled: boolean;
};
export type Task = {
  id: string;
  name: string;
  account_id: string;
  remote_root_id: string;
  remote_root_path: string;
  local_root: string;
  enabled: boolean;
  cron_expr: string | null;
  incremental_cron_expr: string | null;
  incremental_watermark: string | null;
  delete_budget: { video: Thresholds; meta: Thresholds };
  soft_delete_scans: number;
  max_component_bytes: number;
  fsync_files: boolean;
  has_records: boolean;
};
export type Thresholds = { max_count: number; min_count: number; percent: number };
export type ProxyNode = {
  node_id: string;
  last_seen_at: string;
  snapshot_etag: string;
};
export type RunProgress = {
  stage: string;
  updated_at: string | null;
  processed_files: number;
  total_files: number | null;
  activities: { kind: string; path: string | null; file_id: string | null }[];
  issues: { code: string; path: string | null; file_id: string | null; at: string }[];
  dropped_issues: number;
};
export type Run = {
  scope_path?: string | null;
  progress?: RunProgress | null;
  cancel_requested?: boolean,
  id: string;
  task_id: string;
  mode: string;
  status: string;
  run_seq: number;
  failed_dirs: number;
  stats: Record<string, number | string[]>;
  started_at: string;
  finished_at: string | null;
  error_summary: string | null;
};
export type Pending = {
  id: string;
  task_id: string;
  local_rel_path: string;
  file_id: string;
};
export type Binding = { media_server_id: string; library_id: string | null };
export type Library = { id: string; name: string };
export type Data = {
  accounts: Account[];
  servers: Server[];
  tasks: Task[];
  runs: Run[];
  pending: Pending[];
  health: { status: string; database: string; version: string };
};
export async function load(call: Call): Promise<Data> {
  const [health, accounts, servers, tasks, runs, pending] = await Promise.all([
    call<Data["health"]>("/healthz"),
    call<Account[]>(base + "/accounts"),
    call<Server[]>(base + "/media-servers"),
    call<Task[]>(base + "/sync-tasks"),
    call<Run[]>(base + "/sync-runs"),
    call<Pending[]>(base + "/pending-deletes"),
  ]);
  return { health, accounts, servers, tasks, runs, pending };
}
export const date = (s: string | null) =>
  s ? new Date(s).toLocaleString("zh-CN", { hour12: false }) : "—";
export type Action = (
  fn: () => Promise<unknown>,
  message: string,
) => Promise<void>;
