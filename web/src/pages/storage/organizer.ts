import type { Task } from "../../api";
export const cleanupLabels = {
  KEEP: "保留杂项",
  MOVE_TO_TRASH_DIR: "移到杂项回收目录",
  DELETE: "删除杂项（115 回收站）",
} as const;
export type CleanupMode = keyof typeof cleanupLabels;
export type NamingInput = "VIDEO_STEM" | "DIRECTORY_NAME" | "MATCHED_SOURCE" | "FOLDER_NAME";
export type RenameOperation =
  | { kind: "REPLACE"; pattern: string; replacement: string; replace_all: boolean; require_match: boolean }
  | { kind: "EXTRACT"; pattern: string; replacement: string }
  | { kind: "UPPERCASE" | "LOWERCASE" };
export type RenameStep = { name: string; enabled: boolean; operation: RenameOperation };
export type RenamePipeline = { input: NamingInput; steps: RenameStep[] };
export type NamingProfile = { name: string; instructions: string; fields: string[]; required_fields?: string[]; folder_template: string; filename_template: string; folder_pattern: string | null; filename_pattern: string | null };
export type NamingEdit = {file_id: string; folder_name: string; file_stem: string};
export type AiResponseMode = "json_schema" | "json_object";
export type NamingIssue = {code: string; http_status?: number | null};
const namingIssues: Record<string, string> = {
  unknown: "原名称信息不足，请手工命名", provider_unconfigured: "未选择接口或接口已变更，请重新选择", provider_not_local: "仅本地模式禁止使用此接口，请手工命名或选择本地 IP", provider_auth: "AI 接口鉴权失败，请检查密钥",
  provider_rate_limit: "AI 接口限流，请稍后重试", provider_rejected: "AI 接口拒绝请求，请检查模型及结构化输出支持", provider_refused: "模型拒绝处理，请手工命名",
  provider_bad_request: "AI 接口不接受请求，请检查地址、模型和输出模式", provider_not_found: "AI 接口或模型不存在，请检查配置", provider_unavailable: "AI 服务暂时不可用，请稍后重试",
  transport_error: "AI 接口连接失败", incomplete_response: "AI 响应不完整", invalid_response: "AI 响应格式无效", invalid_result: "候选缺少原文依据或不满足命名方案",
  invalid_fields: "候选字段不满足模板要求", invalid_evidence: "候选引用了未知输入", missing_result: "AI 未返回完整目录组", group_limit: "目录组超过 15 个视频",
  batch_limit: "已达到本次三批上限，可重试剩余项", input_limit: "名称上下文超过本批限制", response_limit: "AI 响应超过大小限制",
  duplicate_id: "AI 返回了重复关联标识", unexpected_id: "AI 返回了未知关联标识",
};
export function namingIssueMessage(issue: NamingIssue): string {
  const message = namingIssues[issue.code] || "AI 未完成，请重试或手工修改";
  const status = issue.http_status;
  return Number.isInteger(status) && typeof status === "number" && status >= 100 && status <= 599 ? `${message}（HTTP ${status}）` : message;
}
export type NamingCandidate = NamingEdit & {origin: "ai" | "manual"; fields: Record<string, {value: string; evidence: {source_id: string; quote: string} | null}>};
export type NamingAddon = {
  name: string;
  text: string;
  separator: string;
  position: "PREFIX" | "SUFFIX";
  file: boolean;
  folder: boolean;
};
export type OrganizerConfig = {
  rename_only?: boolean;
  addons?: NamingAddon[];
  addon_order?: string[];
  isolated_sources?: string[];
  isolation_revision?: string;
  check_minutes?: number;
  auto_execute?: boolean;
  append_folder?: string;
  merge_existing_folders?: boolean;
  layout?: "SEASONS" | "PRESERVE";
  naming_profile?: NamingProfile | null;
  ai_fallback_enabled?: boolean;
  ai_provider_version?: string;
  ai_allow_external?: boolean;
  version: 2;
  min_video_bytes: number;
  folder_pipeline: RenamePipeline;
  filename_pipeline: RenamePipeline;
  folder_fallback_to_directory: boolean;
  cleanup_mode: CleanupMode;
  preserve_sidecars?: boolean;
  keep_subtitles?: boolean;
  follow_images?: boolean;
  follow_nfo?: boolean;
};
const replace = (name: string, pattern: string, replacement: string): RenameStep => ({ name, enabled: true, operation: { kind: "REPLACE", pattern, replacement, replace_all: true, require_match: false } });
const extract = (name: string, pattern: string, replacement: string): RenameStep => ({ name, enabled: true, operation: { kind: "EXTRACT", pattern, replacement } });
const clean = [replace("去广告域名", String.raw`(?i)[a-z0-9.-]+\.com@`, ""), replace("去方括号标签", String.raw`\[[^\]]*\]`, "")];
const uppercase: RenameStep = { name: "转大写", enabled: true, operation: { kind: "UPPERCASE" } };
/** Editable example configuration; the backend alone evaluates naming. */
export const numberedOrganizerConfig: OrganizerConfig = {
  version: 2, min_video_bytes: 104857600, cleanup_mode: "KEEP", folder_fallback_to_directory: true,
  folder_pipeline: { input: "VIDEO_STEM", steps: [...clean, extract("提取编号", String.raw`(?i)\b([a-z]{2,8}-[0-9]{2,6})\b`, "${1}"), uppercase] },
  filename_pipeline: { input: "MATCHED_SOURCE", steps: [...clean, uppercase,
    replace("中文标记", String.raw`\b(?:CH|CHINESE)\b`, "C"),
    replace("合并连续中文标记", String.raw`(?:-C){2,}\b`, "-C"),
    replace("数字分片标记", String.raw`-(?:CD|DISC|DISK|PART|PT)[-_ ]?0*([1-9][0-9]?)\b`, "-CD${1}"),
    replace("字母 A 分片", "-A$", "-CD1"), replace("字母 B 分片", "-B$", "-CD2"), replace("字母 D 分片", "-D$", "-CD4"),
    replace("末尾数字分片", String.raw`^([A-Z]{2,8}-[0-9]{2,6}.*)-0*([1-9][0-9]?)$`, "${1}-CD${2}"),
    extract("保留编号与示例后缀", String.raw`\b([A-Z]{2,8}-[0-9]{2,6}(?:-(?:LTX|C|UC|4K|U|CD[1-9][0-9]?))*)\b`, "${1}"),
  ] },
};
export const namingInputs: Record<NamingInput, string> = {
  VIDEO_STEM: "原视频名（不含扩展名）", DIRECTORY_NAME: "下载目录名",
  MATCHED_SOURCE: "产出文件夹名的原名称", FOLDER_NAME: "管道产出的文件夹名",
};
export type NamingTrace = {
  source_id: string; source_name: string; target: "FOLDER" | "FILENAME"; input_source: NamingInput;
  input: string; output: string | null; status: string;
  steps: { index: number; name: string; input: string; output: string | null; status: string }[];
};
export type OrganizerDraft = {
  policy_id?: string | null;
  name: string;
  account_id: string;
  source_dir_id: string;
  source_dir_path: string;
  target_dir_id: string;
  target_dir_path: string;
  trash_dir_id: string | null;
  trash_dir_path: string | null;
  config: OrganizerConfig;
  auto_trigger_sync: boolean;
};
export type OrganizerRule = OrganizerDraft & {
  manual?: boolean;
  enabled?: boolean;
  retired_at?: string | null;
  id: string;
  rule_hash?: string;
  protected_count?: number;
  baseline_revision?: string;
  latest_run: { run_id: string; status: string; stats: { ready: number; items: number } } | null;
};
export type OrganizerRules = { web_enabled: boolean; write_revision: string | null; next?: string | null; rules: OrganizerRule[]; write_enabled: boolean; write_block_reason: string | null };
export type OrganizerEntry = {
  file_id: string;
  parent_id: string;
  name: string;
  relative_path: string;
  is_dir: boolean;
  size_bytes: string;
  sha1: string | null;
  mtime: string | null;
};
export type OrganizerItem = {
  item_id: string;
  source: { source_id: string; source_name: string; is_dir: boolean };
  status: string;
  folder_name: string | null;
  files: { source: OrganizerEntry; directories?: string[]; target_name: string; subtitle: boolean; metadata?: boolean }[];
  cleanup: OrganizerEntry[];
  remove_source_dir: boolean;
};
export function recycleSummary(items: OrganizerItem[]) {
  const entries = items.flatMap(i => i.cleanup);
  const files = entries.filter(e => !e.is_dir);
  const bytes = files.reduce((n, e) => n + BigInt(e.size_bytes), 0n);
  const count = entries.length + items.filter(i => i.remove_source_dir).length;
  return { count, text: `${files.length} 个文件（${bytes.toLocaleString()} 字节）、${count - files.length} 个空目录` };
}
export type OrganizerPlan = {
  rename_only?: boolean;
  addon_order?: string[];
  target_path?: string | null;
  source_path?: string | null;
  rule_hash?: string | null;
  superseded_by?: string | null;
  naming_groups?: {source_id: string; source_name: string; status: string; videos: OrganizerEntry[]}[];
  naming_candidates?: NamingCandidate[];
  naming_issues?: Record<string, NamingIssue>;
  ai_fallback_enabled?: boolean;
  draft?: boolean;
  run_id?: string;
  rule_id?: string;
  plan_hash: string;
  items: OrganizerItem[];
  write_enabled?: boolean;
  cleanup_mode?: CleanupMode;
  execution_supported_item_ids?: string[];
  execution_block_reasons?: Record<string, string>;
  execution?: OrganizerExecution | null;
  traces?: NamingTrace[];
};
export type OrganizerExecution = {
  rule_active?: boolean;
  execution_id: string; preview_run_id: string; rule_id: string; plan_hash: string;
  environment: "OFFLINE" | "OPEN115"; revision: string;
  journal_hash?: string;
  disposition?: { kind: "abandon_remaining"; closed_revision: number } | null;
  status: "PENDING" | "RUNNING" | "COMPLETED" | "CANCELLED" | "PAUSED_RATE_LIMIT" | "NEEDS_REVIEW" | "FAILED";
  selected_item_ids: string[]; cancel_requested: boolean; failure: string | null; write_enabled: boolean;
  steps: { status: string; accepted: boolean; created_id: string | null; observed_mtime: string | null }[];
  commands: (
    | { kind: "CREATE_DIRECTORY"; parent_step?: number; parent_id: string; name: string }
    | { kind: "MOVE_FILE"; file_id: string; directory_step: number | null }
    | { kind: "RENAME_FILE"; file_id: string; directory_step: number | null; name: string }
    | { kind: "RECYCLE"; file_id: string; parent_id: string }
    | { kind: "MOVE_TO_TRASH"; file_id: string; trash_dir_id: string }
  )[];
};
export const executionStatuses: Record<OrganizerExecution["status"], string> = {
  PENDING: "待执行", RUNNING: "执行中", COMPLETED: "已完成", CANCELLED: "已取消",
  PAUSED_RATE_LIMIT: "限流暂停", NEEDS_REVIEW: "待核对", FAILED: "已停止",
};
export type OrganizerSyncPage = {
  notifications_enabled: boolean;
  notification: {
    active: boolean;
    outcome: "sending" | "deferred" | "acknowledged" | null;
    rounds: number;
    last_attempt: string | null;
    eligible_at: string | null;
  };
  captured: boolean; next_step: number | null;
  items: {
    request_id: string;
    directory: { step_index: number; directory_id: string; name: string; absolute_path: string };
    task: { task_id: string; root_id: string; root_path: string; relative_path: string } | null;
    status: "PENDING" | "ACCEPTED" | "SKIPPED" | "NO_MATCH" | "NEEDS_REVIEW";
    issue_code: string | null;
    sync_run: { id: string; status: string; archived?: boolean } | null;
    library_request?: { state: string; issue: string | null; cancel_requested: boolean } | null;
  }[];
};
export const organizerStatuses: Record<string, string> = {
  READY: "预演就绪",
  SKIP_NAMING_REQUIRED: "未满足命名方案要求",
  SKIP_UNCHANGED: "名称未变化",
  SKIP_DOWNLOADING: "下载待确认",
  SKIP_ISOLATED: "已隔离",
  SKIP_UNMATCHED: "未命中管道规则",
  SKIP_AMBIGUOUS_FOLDER: "文件夹名有歧义",
  SKIP_FILENAME_CONFLICT: "视频名无法唯一区分",
  SKIP_AMBIGUOUS_SUBTITLES: "字幕冲突",
  SKIP_TARGET_EXISTS: "目标已存在",
  SKIP_PLAN_CONFLICT: "计划内目标冲突",
  SKIP_INVALID_NAME: "目标名称无效",
};

export const organizerExecutionBlockReasons: Record<string, string> = {
  DELETE_UNSUPPORTED: "云端删除模式仅支持预演，请改用保留杂项或移到杂项回收目录",
  TRASH_DIR_REQUIRED: "请先在规则中配置杂项回收目录",
  TRASH_NAME_CONFLICT: "杂项回收目录中已存在同名目录，请先清理回收目录",
  UNSUPPORTED_FILE_TYPE: "文件须匹配预演的视频或字幕类型，并保留原扩展名",
  MISSING_FILE_IDENTITY: "所选视频和字幕都须非空并具有 SHA1",
  SOURCE_NAME_CONFLICT: "源文件名在同一归档目录中重名，无法安全移动",
  RENAME_CYCLE: "文件改名形成循环，请调整命名规则后重新预演",
  INVALID_SELECTION: "当前计划无法执行，请检查计划范围后重新预演",
};

/** Local sample transport only; naming decisions always come from vane-core. */
export function organizerSamples(text: string, minimum: number): OrganizerEntry[] {
  const entries = new Map<string, OrganizerEntry>();
  const explicit = new Set<string>();
  const add = (path: string, isDir: boolean, size: string): OrganizerEntry => {
    const found = entries.get(path);
    if (found) {
      if (!found.is_dir || !isDir) throw new Error("样本路径重复或文件与目录重名");
      return found;
    }
    const slash = path.lastIndexOf("/");
    const parent = slash < 0 ? null : add(path.slice(0, slash), true, "0");
    const entry: OrganizerEntry = {
      file_id: String(entries.size + 100), parent_id: parent?.file_id || "99",
      name: path.slice(slash + 1), relative_path: path, is_dir: isDir,
      size_bytes: size, sha1: null, mtime: null,
    };
    entries.set(path, entry);
    if (entries.size > 256) throw new Error("样本最多 256 个文件及目录");
    return entry;
  };
  for (const line of text.split("\n").map((s) => s.trim()).filter(Boolean)) {
    const parts = line.split("|");
    if (parts.length > 2) throw new Error("每行使用 路径|字节数 格式");
    const isDir = parts[0].endsWith("/");
    const path = isDir ? parts[0].slice(0, -1) : parts[0];
    if (path.length > 4096 || path.split("/").length > (isDir ? 8 : 9))
      throw new Error("样本目录最多 8 层、路径最多 4096 字符");
    if (!path || path.startsWith("/") || path.split("/").some((p) => !p || p === "." || p === ".."))
      throw new Error("样本须为收件箱内的相对路径");
    if (explicit.has(path)) throw new Error("样本路径重复");
    explicit.add(path);
    const size = isDir ? "0" : parts[1]?.trim() || String(Math.max(minimum, 104857600));
    if (!/^\d{1,20}$/.test(size) || BigInt(size) > 18446744073709551615n) throw new Error("字节数须为 u64 范围的十进制整数");
    add(path, isDir, size);
  }
  if (!entries.size) throw new Error("请先输入样本");
  return [...entries.values()];
}

// The final handoff rechecks the archive path after all writes are verified.
export function archiveSummary(tasks: Task[] | undefined, draft: OrganizerDraft, path = draft.target_dir_path) {
  if (!path) return "选择归档目标后显示入库范围";
  if (!draft.auto_trigger_sync) return "仅整理 · 未开启入库";
  if (!tasks) return "尚未核实入库范围";
  return syncSummary(tasks, draft.account_id, path, !!draft.config.append_folder) ?? "仅整理 · 归档目标不在同步范围内";
}

export function renameSummary(tasks: Task[] | undefined, draft: OrganizerDraft, path: string) {
  if (!draft.auto_trigger_sync) return "仅改名 · 未开启入库";
  if (!tasks || !path) return "尚未核实入库范围";
  return syncSummary(tasks, draft.account_id, path) ?? "仅改名 · 所在目录不在同步范围内";
}

export function syncSummary(tasks: Task[], accountId: string, path: string, append = false) {
  const roots = tasks.filter(t => t.account_id === accountId && !t.source_task_id &&
    (path === t.remote_root_path || path.startsWith(t.remote_root_path === "/" ? "/" : t.remote_root_path + "/")))
    .sort((a,b) => b.remote_root_path.length - a.remote_root_path.length);
  const root = roots[0];
  if (!root) return null;
  if (roots[1]?.remote_root_path === root.remote_root_path) return "同步范围重复，需复核";
  if (append && root.remote_root_path === path) return "追加目录与同步根相同，入库需复核";
  if (!root.enabled) return `同步任务「${root.name}」已停用，入库需等待`;
  const outputs = [root, ...tasks.filter(t => t.source_task_id === root.id && t.account_id === root.account_id)];
  const destinations = outputs.map(t => {
    const servers = t.summary?.bound_servers;
    const refresh = !t.enabled ? "输出已停用" : !servers ? "刷新去向待核实" : !servers.length ? "仅生成 STRM" :
      servers.map(s => s.enabled === false ? `${s.name} 已停用` :
        `刷新 ${s.name}${s.library_id ? " · 库 " + s.library_id : "（未指定库）"}`).join("、");
    return `${t.local_root} → ${refresh}`;
  });
  return `预计入库 · ${root.name}（${root.remote_root_path}） · ${destinations.join("，")}`;
}
