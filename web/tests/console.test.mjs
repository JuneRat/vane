import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { test } from "node:test";
import { chromium } from "playwright-core";

test("restored database admission stays blocked until review and explicit confirmation", async (t) => {
  const epoch = "018f1c72-0000-7000-8000-000000000001";
  const recovery = { epoch, held: true, evidence_hash: null };
  const calls = [];
  let blocked = true;
  const page = await consolePage(t, {
    viewport: { width: 390, height: 844 },
    extra: { "/api/v1/overview": { recovery } },
    handle: (req) => {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/recovery/review") {
        calls.push("review");
        return { json: { epoch, ready: !blocked, blockers: { sync_runs: blocked ? 1 : 0 }, issues: [], root_changes: blocked ? [] : [{ local_root: "/media/Movies", previous: ["1", "23"], observed: { task: epoch, device: "5", inode: "18446744073709551615" } }], evidence_hash: blocked ? null : "c".repeat(64) } };
      }
      if (path === "/api/v1/recovery/admit") {
        calls.push(req.postDataJSON());
        recovery.held = false;
        return { status: 204 };
      }
    },
  });
  await go(page, "overview");
  await page.getByText("旧备份恢复保护", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "确认开放后台写入", exact: true }).count(), 0);
  await page.getByRole("button", { name: "核验恢复状态", exact: true }).click();
  await page.getByText("未结束的同步运行：1", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "确认开放后台写入", exact: true }).count(), 0);
  blocked = false;
  await page.getByRole("button", { name: "核验恢复状态", exact: true }).click();
  await page.getByText("当前绑定已通过核验，未发现阻止开放的旧任务。", { exact: true }).waitFor();
  await page.getByText("1 / 23 → 5 / 18446744073709551615", { exact: false }).waitFor();
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  await page.screenshot({ path: new URL("../../target/web-console-review/recovery-admission.png", import.meta.url).pathname, fullPage: true, animations: "disabled" });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  await page.getByRole("button", { name: "确认开放后台写入", exact: true }).click();
  assert.equal(calls.length, 2);
  const dialog = page.getByRole("dialog");
  await dialog.getByText(/同意登记列出的目录身份/).waitFor();
  await dialog.getByRole("checkbox").check();
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("旧备份恢复保护", { exact: true }).waitFor({ state: "detached" });
  assert.deepEqual(calls, ["review", "review", { epoch, evidence_hash: "c".repeat(64), acknowledge_current_state: true }]);
});

const task = (id, name, fields = {}) => ({
  id,
  name,
  account_id: "acct",
  remote_root_id: "1234567890123456789",
  remote_root_path: "/Movies",
  local_root: "/media/" + id,
  enabled: true,
  has_records: true,
  cron_expr: null,
  incremental_cron_expr: null,
  incremental_watermark: null,
  delete_budget: {
    video: { max_count: 50, min_count: 5, percent: 1 },
    meta: { max_count: 200, min_count: 20, percent: 5 },
  },
  soft_delete_scans: 2,
  max_component_bytes: 240,
  fsync_files: false,
  sync_options: {
    exclude_dirs: [],
    exclude_files: [],
    min_video_bytes: 10485760,
    download_nfo: true,
    download_subtitles: true,
    download_images: true,
  },
  summary: {
    active_run: null,
    server_count: "1",
    bound_servers: [{ id: "srv-1", name: "nas-emby", server_kind: "EMBY" }],
    conflict_count: "0",
    pending_delete_count: "0",
    events_pending: "0",
    events_needs_review: "0",
    prewarm_enabled: false,
    prewarm_auto_new: false,
    prewarm_manual_requested: false,
    prewarm_status: "IDLE",
    prewarm_automatic_pending: "0",
  },
  ...fields,
});

const account = (id, name, fields = {}) => ({
  id,
  name,
  status: "ACTIVE",
  ip_scope: "GLOBAL",
  token_version: 1,
  refresh_token_expires_at: "2027-12-03T00:00:00Z",
  limits: {
    list_qps: 1,
    downurl_qps: 1,
    qpm: 120,
    qph: 1200,
    p0_reserve_ratio: 0.35,
    p2_max_hour_utilization: 0.5,
    sync_cooldown_secs: 1800,
    playback_cooldown_secs: 60,
  },
  quota_state: {
    window_snapshot: {
      windows: { minute: 5, hour: 42 },
      breakers: {
        sync: { state: "closed", effective_factor: 1 },
        playback: { state: "closed", effective_factor: 1 },
      },
    },
    refresh_cooldown_until: null,
    sync_cooldown_until: null,
    playback_cooldown_until: null,
  },
  events: {
    configured: true,
    enabled: true,
    coverage_gap: false,
    last_success_at: "2026-12-06T01:00:00Z",
    issue_code: null,
    pending: "0",
    needs_review: "0",
  },
  ...fields,
});

const server = (id, name, fields = {}) => ({
  id,
  name,
  server_kind: "EMBY",
  upstream_url: "http://10.0.0.10:8096",
  route_host: "10.0.0.60",
  resolver_host: null,
  resolver_allow_cidrs: [],
  listen_port: null,
  path_prefix_map: [{ container: "/media", host: "/media" }],
  enabled: true,
  bound_tasks: ["a"],
  ...fields,
});

const prewarm = (fields = {}) => ({
  automatic_pending: 0,
  manual_requested: false,
  config: {
    enabled: false,
    auto_new: false,
    cron_expr: "0 0 18 * * *",
    interval_secs: 60,
    max_items: 100,
  },
  next_run_at: null,
  state: {
    status: "IDLE",
    checked: 0,
    warmed: 0,
    skipped: 0,
    failed: 0,
    message: null,
  },
  ...fields,
});

const policySettings = (fields = {}) => ({
  revision: "9007199254740993",
  notifications: {
    source: "startup",
    version: null,
    value: {
      enabled: false,
      format: "webhook",
      url_configured: false,
      recipient_configured: false,
    },
  },
  playback_rules: { source: "startup", version: null, value: [] },
  direct_link_rewrites: { source: "startup", version: null, value: [] },
  retention: { source: "startup", version: null, value: { days: 0, count: 0 } },
  resources: { source: "startup", version: null, value: {
    cloud_qps: 8, playback_reserve: 0.35, read_qps: 2, downurl_qps: 4, write_qps: 1, auth_qps: 2, event_qps: 0.2, content_qps: 2,
    cloud_background_in_flight: 4, cloud_playback_in_flight: 2, sync_running: 2, organizer_running: 1, organizer_waiting: 8,
    organizer_unfinished: 32, organizer_wait_secs: 10, prewarm_running: 2, refresh_running: 1,
  } },
  resource_usage: Object.fromEntries(["sync", "organizer", "prewarm", "refresh"].map(key => [key,{running:0,waiting:0,limit:2,waiting_limit:8,closed:false}])),
  organizer_backlog: { used: 3, limit: 32 },

  effect: { core_applied: true, core_revision: "9007199254740993", proxies: [] },
  ...fields,
});

const managedFile = (id, fields = {}) => ({
  id,
  task_id: "a",
  file_id: "9223372036854775800",
  category: "VIDEO",
  status: "ACTIVE",
  remote_rel_path: id + ".mkv",
  local_rel_path: id + ".strm",
  pending_target_path: null,
  size_bytes: "1073741824",
  sha1: null,
  remote_mtime: null,
  last_seen_at: "2026-12-03T00:00:00Z",
  row_version: "9007199254740993",
  delete_protected: false,
  can_retry: true,
  can_rebuild_strm: true,
  ...fields,
});

const offlineTask = (n, name, fields = {}) => ({
  info_hash: n.toString(16).padStart(40, "0"),
  name,
  status: "DOWNLOADING",
  percent_done: 42.5,
  size_bytes: "9007199254740993",
  file_id: "9007199254740995",
  wp_path_id: "9007199254740997",
  added_at: "2026-12-05T01:00:00Z",
  updated_at: "2026-12-05T01:00:00Z",
  ...fields,
});

const offlinePage = (tasks, page = 1, fields = {}) => ({
  page,
  page_count: "2",
  count: "31",
  next_page: page === 1 ? "2" : null,
  tasks,
  updated_at: "2026-12-05T01:00:00Z",
  error: null,
  ...fields,
});

async function go(page, route) {
  await page.evaluate((hash) => {
    window.location.hash = "#/" + hash;
  }, route);
}

async function consolePage(
  t,
  {
    runs = [],
    pending = [],
    handle,
    extra = {},
    clock = false,
    autoLogin = true,
    hasTouch = false,
    viewport = { width: 1280, height: 860 },
    sessionHandle,
  } = {},
) {
  const browser = await chromium.launch({
    channel: process.env.PLAYWRIGHT_CHANNEL,
  });
  const context = await browser.newContext({ viewport, hasTouch });
  const page = await context.newPage();
  page.setDefaultTimeout(5000);
  const pageErrors = [];
  page.on("pageerror", (error) => pageErrors.push(error.message));
  await page.addInitScript(() => {
    window.cspViolations = [];
    document.addEventListener("securitypolicyviolation", (e) =>
      window.cspViolations.push(e.violatedDirective),
    );
  });
  t.after(async () => {
    try {
      assert.deepEqual(pageErrors, [], "no uncaught browser errors");
      assert.deepEqual(
        await page.evaluate(() => window.cspViolations),
        [],
        "strict CSP is respected",
      );
    } finally {
      await browser.close();
    }
  });
  if (clock)
    await page.clock.install({ time: new Date("2026-12-06T04:00:00Z") });

  const tasks = [task("a", "电影"), task("b", "剧集")];
  const data = {
    "/healthz": { status: "ok", database: "ok", version: "0.5.0-beta.5", uptime_secs: 3661 },
    "/api/v1/accounts": [account("acct", "主 115")],
    "/api/v1/organizer/rules": { rules: [], write_enabled: false, write_block_reason: "driver_write_unsupported" },
    "/api/v1/settings/nas": {ip:"192.168.1.10",base:"http://192.168.1.10:19798",strict:false,proxy_port:8097},
    "/api/v1/settings/115": { app_id: "100197369", source: "database" },
    "/api/v1/settings/policies": policySettings(),
    "/api/v1/media-servers": [server("srv-1", "nas-emby")],
    "/api/v1/media-servers/srv-1/libraries": [],
    "/api/v1/sync-tasks": tasks,
    "/api/v1/sync-runs": runs,
    "/api/v1/pending-deletes": pending,
    "/api/v1/nodes": [],
    "/api/v1/playback-stats": { items: [] },
    "/api/v1/playback-failures": {
      items: [],
      next_before: null,
      sources: [],
      scope: "recent_memory",
      as_of: "2026-12-06T04:00:00Z",
      window_start: "2026-12-06T03:00:00Z",
      summary: { failures: 0, affected_nodes: 0, affected_servers: 0, affected_tasks: 0, by_stage: {}, by_status: {}, latest_at: null },
    },
    "/api/v1/logs": { items: [], next_before: null, scope: "recent_memory", sources: [] },
    "/api/v1/media-files/recent": [],
    "/api/v1/media-files": { items: [], next: null },
    "/api/v1/recovery/credentials": { epoch: extra["/api/v1/overview"]?.recovery?.epoch, accounts: [], records: [] },
    "/api/v1/sync-tasks/a/servers": [{ media_server_id: "srv-1", library_id: null }],
    "/api/v1/sync-tasks/a/media-refresh": { items: [], next: null },
    "/api/v1/sync-tasks/a/prewarm": prewarm(),
    "/api/v1/sync-tasks/a/events": { items: [] },
    "/api/v1/sync-tasks/a/library-requests": { items: [], next_cursor: null },
    "/api/v1/sync-tasks/a/diagnostic-samples": [],
    ...extra,
  };
  data["/api/v1/overview"] = {
    health: data["/healthz"],
    counts: {
      accounts_total: String(data["/api/v1/accounts"].length),
      accounts_reauth_required: "0",
      accounts_expiring_soon: "0",
      servers_total: String(data["/api/v1/media-servers"].length),
      tasks_total: String(data["/api/v1/sync-tasks"].length),
      active_runs: "0",
      pending_deletes: String(pending.length),
      conflict_files: "0",
      events_pending: "0",
      events_needs_review: "0",
      events_coverage_gap: "0",
    },
    alerts: [],
    recent_runs: runs,
    ...(extra["/api/v1/overview"] || {}),
  };

  const files = {
    "/": ["index.html", "text/html"],
    "/assets/app.js": ["assets/app.js", "text/javascript"],
    "/assets/app.css": ["assets/app.css", "text/css"],
  };
  const session = {
    active: false,
    serial: 0,
    csrf: "",
    cookie: "",
    expires_at: "2099-12-06T16:00:00Z",
  };

  await context.route("**/*", async (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/session") {
      const override = await sessionHandle?.(req, session);
      if (override) {
        await route.fulfill(override);
        return;
      }
      if (
        req.method() === "POST" &&
        req.headers().authorization === "Bearer test" &&
        req.headers()["x-vane-client"] === "browser"
      ) {
        session.active = true;
        session.serial++;
        session.cookie = session.serial.toString(16).padStart(64, "0");
        session.csrf = (session.serial + 100).toString(16).padStart(64, "0");
        await route.fulfill({
          json: { csrf_token: session.csrf, expires_at: session.expires_at },
          headers: {
            "set-cookie": `vane_admin_session=${session.cookie}; Path=/api/v1; HttpOnly; SameSite=Strict`,
          },
        });
        return;
      }
      const cookies = (await req.allHeaders()).cookie || "";
      const matchesCookie = cookies
        .split(";")
        .some((pair) => pair.trim() === `vane_admin_session=${session.cookie}`);
      if (session.active && matchesCookie && req.method() === "GET") {
        await route.fulfill({
          json: { csrf_token: session.csrf, expires_at: session.expires_at },
        });
        return;
      }
      if (
        req.method() === "DELETE" &&
        (!session.active || req.headers()["x-vane-csrf"] === session.csrf)
      ) {
        session.active = false;
        await route.fulfill({
          status: 204,
          headers: {
            "set-cookie":
              "vane_admin_session=; Path=/api/v1; HttpOnly; SameSite=Strict; Max-Age=0",
          },
        });
        return;
      }
      await route.fulfill({
        status: 401,
        json: { error: { code: "unauthorized", message: "session expired" } },
      });
      return;
    }

    if (handle) {
      const response = await handle(req);
      if (response) {
        await route.fulfill(response);
        return;
      }
    }

    if (files[path]) {
      const [file, contentType] = files[path];
      await route.fulfill({
        body: await readFile(new URL("../dist/" + file, import.meta.url)),
        contentType,
        headers:
          path === "/"
            ? {
                "Content-Security-Policy":
                  "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
              }
            : {},
      });
      return;
    }

    if (path in data) {
      await route.fulfill({ json: data[path] });
      return;
    }
    if (/^\/api\/v1\/accounts\/[^/]+\/offline-quota$/.test(path)) {
      await route.fulfill({ json: { quota: null, updated_at: null, error: null } });
      return;
    }
    if (/^\/api\/v1\/accounts\/[^/]+\/offline-tasks$/.test(path)) {
      await route.fulfill({ json: offlinePage([offlineTask(1, "示例离线任务")], 1) });
      return;
    }
    if (/^\/api\/v1\/accounts\/[^/]+\/profile$/.test(path)) {
      await route.fulfill({ json: { user: null, updated_at: null, error: null } });
      return;
    }
    const match = path.match(
      /^\/api\/v1\/(accounts|media-servers|sync-tasks|sync-runs)\/([^/]+)$/,
    );
    const entity =
      match && data["/api/v1/" + match[1]]?.find((item) => item.id === match[2]);
    if (entity) {
      await route.fulfill({ json: entity });
      return;
    }
    await route.fulfill({ status: 404, json: { error: { message: "not found" } } });
  });

  await page.goto("http://127.0.0.1/");
  if (autoLogin) {
    await page.getByLabel("管理员令牌", { exact: true }).fill("test");
    await page.getByRole("button", { name: "进入控制台" }).click();
    await page.getByRole("heading", { name: "近期同步运行", exact: true }).waitFor();
  }
  return page;
}

test("login exchanges session, restores on reload, logs out and never persists tokens", async (t) => {
  const page = await consolePage(t, { autoLogin: false });
  await page.getByLabel("管理员令牌", { exact: true }).fill("wrong");
  await page.getByRole("button", { name: "进入控制台" }).click();
  await page.getByRole("alert").filter({ hasText: "管理员令牌无效" }).waitFor();

  await page.getByLabel("管理员令牌", { exact: true }).fill("test");
  await page.getByRole("button", { name: "进入控制台" }).click();
  await page.getByRole("heading", { name: "近期同步运行", exact: true }).waitFor();

  await page.reload();
  await page.getByRole("heading", { name: "近期同步运行", exact: true }).waitFor();
  const keys = await page.evaluate(() => ({
    local: Object.keys(localStorage),
    session: Object.keys(sessionStorage),
  }));
  assert.ok(keys.local.every((k) => k === "vane_theme"));
  assert.deepEqual(keys.session, []);

  await page.getByRole("button", { name: "退出" }).click();
  await page.getByRole("heading", { name: "登录控制台", exact: true }).waitFor();
});

test("Daily navigation, account tabs, current routes and Cmd+K palette work cleanly", async (t) => {
  const page = await consolePage(t);
  const navButtons = await page.locator("nav[aria-label='主导航'] button").allTextContents();
  assert.deepEqual(navButtons.map(s => s.replace(/[0-9!]+$/, "")), [
    "首页", "云下载", "整理归档", "同步目录", "连接管理", "播放与诊断", "文件与记录", "系统设置",
  ]);
  const nav = page.getByRole("navigation", { name: "主导航" });
  for (const [name, heading] of [["整理归档", "整理归档规则"], ["云下载", "下载账号"]]) {
    const button = nav.getByRole("button", { name, exact: true });
    await button.click();
    await page.getByRole("heading", { name: heading }).waitFor();
    assert.equal(await button.getAttribute("aria-current"), "page");
  }

  // Current workspace routes are the only navigation entrypoints.
  for (const [route, expectedHeading] of [
    ["storage/sources", "已连接的网盘账号"],
    ["storage/downloads/acct", "下载账号"],
    ["storage/downloads", "下载账号"],
    ["storage/drivers", "存储驱动配置"],
    ["media/servers", "媒体服务器实例"],
    ["media/diagnostics", "近期播放失败诊断"],
    ["activity/files", "托管文件管理"],
    ["activity/runs", "运行历史"],
    ["activity/logs", "实时服务与播放日志"],
    ["settings/diagnostics", "部署与播放自检"],
  ]) {
    await go(page, route);
    await page.getByRole("heading", { name: expectedHeading }).waitFor();
  }

  // Command palette jump from overview
  await go(page, "overview");
  await page.getByRole("heading", { name: "近期同步运行" }).waitFor();
  await page.keyboard.press("Control+k");
  const palette = page.getByRole("dialog", { name: "快捷命令面板" });
  await palette.waitFor();
  await palette.getByPlaceholder("搜索页面、操作、任务或外观…").fill("部署自检");
  await page.keyboard.press("Enter");
  await page.getByRole("heading", { name: "部署与播放自检" }).waitFor();
});

test("effective routing table highlights Host precedence over port fallback", async (t) => {
  const page = await consolePage(t, {
    extra: {
      "/api/v1/media-servers": [
        server("srv-emby", "nas-emby", { route_host: "10.0.0.60", listen_port: null }),
        server("srv-jf", "jf-e2e", { server_kind: "JELLYFIN", upstream_url: "http://jellyfin:8096", route_host: null, listen_port: 8097 }),
      ],
    },
  });
  await go(page, "media/servers");
  await page.getByRole("heading", { name: "生效代理路由预览" }).waitFor();
  await page.getByText("存在 Host 优先命中覆盖端口兜底").waitFor();
  await page.getByText("10.0.0.60 会优先路由到 nas-emby").waitFor();
});

test("single-page task form chains task creation, media bindings and prewarm", async (t) => {
  const calls = [];
  const page = await consolePage(t, {
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (["POST", "PUT"].includes(req.method()) && path.startsWith("/api/v1/sync-tasks")) {
        calls.push([req.method(), path, req.postDataJSON()]);
        if (path === "/api/v1/sync-tasks") {
          return { status: 201, json: task("new-id", req.postDataJSON().name, { has_records: false }) };
        }
        return { json: req.postDataJSON() };
      }
    },
  });
  await go(page, "tasks/new");
  await page.getByLabel("同步目录名称", { exact: true }).fill("新电影库");
  await page.getByLabel("本地输出目录（容器内路径）", { exact: true }).fill("/media/NewMovies");
  await page.getByText(/当前选择整个网盘/).waitFor();
  await page.getByRole("button", { name: "创建同步目录" }).click();
  await page.getByRole("status").filter({ hasText: "同步目录已创建" }).waitFor();

  assert.equal(calls.length, 3);
  assert.equal(calls[0][1], "/api/v1/sync-tasks");
  assert.equal(calls[1][1], "/api/v1/sync-tasks/new-id/servers");
  assert.deepEqual(calls[1][2], [{ media_server_id: "srv-1", library_id: null }]);
  assert.equal(calls[2][1], "/api/v1/sync-tasks/new-id/prewarm");
  assert.equal(calls[2][2].auto_new, true);
  assert.equal(calls[2][2].enabled, false);
});

test("mobile task form keeps binding changes when leaving is cancelled", async (t) => {
  const page = await consolePage(t, { viewport: { width: 390, height: 844 } });
  await go(page, "tasks/new");
  const toggle = page.getByRole("switch", { name: /nas-emby/ });
  await toggle.waitFor();
  assert.equal(await toggle.isChecked(), true);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  await page.screenshot({ path: new URL("../../target/web-console-review/create-390.png", import.meta.url).pathname, fullPage: true, animations: "disabled" });
  await toggle.click();
  await page.getByRole("button", { name: "返回同步目录列表" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "取消" }).click();
  assert.equal(await toggle.isChecked(), false);
});

test("disabled sole server is not preselected for new tasks", async (t) => {
  const page = await consolePage(t, { extra: { "/api/v1/media-servers": [server("off", "未启用服务器", { enabled: false })] } });
  await go(page, "tasks/new");
  const toggle = page.getByRole("switch", { name: /未启用服务器/ });
  await toggle.waitFor();
  assert.equal(await toggle.isChecked(), false);
  assert.equal(await page.getByLabel("绑定媒体库 未启用服务器").count(), 0);
});

test("opening custom filters leaves the task unsaved until explicit creation", async (t) => {
  const created = [];
  const page = await consolePage(t, {
    handle(req) {
      const url = new URL(req.url());
      if (url.pathname === "/api/v1/accounts/acct/directories") {
        const root = { id: "0", name: "", path: "/" };
        const movies = { id: "9007199254740993", name: "Movies", path: "/Movies" };
        const atRoot = url.searchParams.get("parent_id") === "0";
        return { json: { current: atRoot ? root : movies, breadcrumbs: atRoot ? [root] : [root, movies], directories: atRoot ? [movies] : [], next_offset: null } };
      }
      if (req.method() === "POST" && new URL(req.url()).pathname === "/api/v1/sync-tasks") {
        created.push(req.postDataJSON());
        return { status: 201, json: task("new-id", req.postDataJSON().name, { has_records: false }) };
      }
      if (req.method() === "PUT" && new URL(req.url()).pathname.startsWith("/api/v1/sync-tasks/new-id/")) {
        return { json: req.postDataJSON() };
      }
    },
  });
  await go(page, "tasks/new");
  assert.equal(await page.getByLabel("远端根目录 ID").count(), 0);
  await page.getByRole("button", { name: "浏览目录", exact: true }).click();
  await page.getByRole("button", { name: "Movies", exact: true }).click();
  await page.getByRole("button", { name: "选择当前目录", exact: true }).click();
  assert.equal(await page.getByLabel("远端根路径", { exact: true }).inputValue(), "/Movies");
  await page.getByLabel("本地输出目录（容器内路径）", { exact: true }).fill("/media/NewMovies");
  assert.equal(await page.getByLabel("同步目录名称", { exact: true }).inputValue(), "Movies");
  await page.locator("summary").filter({ hasText: "自定义过滤" }).click();
  await page.getByRole("button", { name: "创建同步目录", exact: true }).waitFor();
  assert.deepEqual(created, []);
  await page.getByLabel("排除目录名（每行一条）", { exact: true }).fill("Extras");
  await page.getByRole("button", { name: "创建同步目录", exact: true }).click();
  await page.getByRole("status").filter({ hasText: "同步目录已创建" }).waitFor();
  assert.equal(created.length, 1);
  assert.equal(created[0].name, "Movies");
  assert.equal(Object.hasOwn(created[0], "cron_expr"), false);
  assert.equal(created[0].incremental_cron_expr, null);
  assert.equal(created[0].remote_root_path, "/Movies");
  assert.equal(created[0].remote_root_id, "9007199254740993");
  assert.deepEqual(created[0].sync_options.exclude_dirs, ["Extras"]);
});

test("task list prioritizes actionable warnings and opens quick scan drawer", async (t) => {
  const started = [];
  const page = await consolePage(t, {
    extra: {
      "/api/v1/sync-tasks": [
        task("a", "电影库", {
          summary: {
            active_run: null,
            server_count: "1",
            bound_servers: [{ id: "srv-1", name: "nas-emby", server_kind: "EMBY" }],
            conflict_count: "1",
            pending_delete_count: "2",
            events_pending: "0",
            events_needs_review: "0",
            prewarm_enabled: true,
            prewarm_auto_new: true,
            prewarm_manual_requested: false,
            prewarm_status: "COMPLETED",
            prewarm_automatic_pending: "3",
          },
        }),
      ],
    },
    handle(req) {
      if (req.method() === "POST" && req.url().endsWith("/sync-tasks/a/run")) {
        started.push(req.postDataJSON());
        return { status: 202, json: { request_id: "r-new", run_id: "r-new", task_id: "a", mode: "FULL" } };
      }
    },
  });
  await go(page, "tasks");
  await page.getByText("冲突 1").waitFor();
  assert.equal(await page.getByText(/nas-emby \(EMBY\)|预热 自动|水印/).count(), 0);
  await page.getByText("待审删除 2").waitFor();

  await page.getByRole("button", { name: "手动扫描" }).click();
  const drawer = page.getByRole("dialog");
  await drawer.getByLabel("相对目录路径").fill("2026");
  await drawer.getByRole("button", { name: "扫描所选目录" }).click();
  assert.equal(started.length, 1);
  assert.match(started[0].idempotency_key, /^[0-9a-f-]{36}$/);
  assert.deepEqual({ ...started[0], idempotency_key: undefined }, { mode: "FULL", directory: "2026", idempotency_key: undefined });
});

test("task diagnostics keep event review visible and only load playback stats on demand", async (t) => {
  let reads = 0;
  const page = await consolePage(t, {
    extra: { "/api/v1/sync-tasks/a/events": {
      metrics: { pending: "0", needs_review: "1", directory_requests: "7", batches: "3", merged_reconciliations: "1" },
      items: [{ id: "j", name: "待核对影片", file_id: "9007199254740993", parent_id: "9", pending: false, needs_review: true }],
    } },
    handle(req) { if (new URL(req.url()).pathname === "/api/v1/playback-stats") reads++; },
  });
  await go(page, "tasks/a/sync");
  await page.getByRole("checkbox", { name: "选择 待核对影片" }).waitFor();
  assert.equal(await page.getByText("累计目录请求").isVisible(), false);
  await page.locator("summary").filter({ hasText: "事件统计" }).click();
  await page.getByText("累计目录请求").waitFor();
  await page.getByText("查看标识").click();
  await page.getByText(/文件 ID 9007199254740993/).waitFor();
  await go(page, "tasks/a/media");
  const stats = page.getByText("查看播放分流统计");
  await stats.waitFor();
  assert.equal(reads, 0);
  await Promise.all([page.waitForRequest(req => new URL(req.url()).pathname === "/api/v1/playback-stats"), stats.click()]);
  await stats.click();
  await page.getByRole("heading", { name: "当前目录播放分流" }).waitFor({ state: "detached" });
});

test("notification settings require saving before testing and keep secrets out of the UI", async t => {
  const calls = [];
  let settings = policySettings({ notifications: {
    source:"database", version:"v1", value:{enabled:false,format:"telegram",url_configured:true,recipient_configured:true},
  }});
  const page = await consolePage(t,{handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/settings/policies") return {json:settings};
    if (path === "/api/v1/settings/policies/notifications" && req.method()==="PUT") {
      calls.push({path,body:req.postDataJSON()});
      settings = policySettings({notifications:{source:"database",version:"v2",value:{enabled:true,format:"telegram",url_configured:true,recipient_configured:true}}});
      return {json:settings};
    }
    if (path === "/api/v1/settings/notifications/test") {
      calls.push({path,body:req.postDataJSON()});
      return {json:{success:true,message:"接收端已确认",http_status:200,settings_version:"v2",tested_at:"2026-12-17T00:00:00Z"}};
    }
  }});
  await go(page,"settings/notifications");
  const save = page.getByRole("button",{name:"保存通知设置",exact:true});
  const send = page.getByRole("button",{name:"发送测试通知",exact:true});
  assert.equal(await send.isDisabled(),true);
  await page.getByRole("switch",{name:"启用通知"}).click();
  await page.getByLabel("通知格式").selectOption("telegram");
  await page.getByLabel("Telegram 聊天 ID").fill("-100123");
  assert.equal(await send.isDisabled(),true);
  await save.click();
  await page.getByText("通知设置已保存",{exact:true}).waitFor();
  assert.equal(await send.isEnabled(),true);
  await send.click();
  await page.getByRole("status").filter({hasText:"接收端已确认（HTTP 200）"}).waitFor();
  assert.deepEqual(calls.map(call=>call.path),[
    "/api/v1/settings/policies/notifications",
    "/api/v1/settings/notifications/test",
  ]);
  assert.equal(calls[0].body.value.url,undefined);
  assert.equal(calls[0].body.value.recipient,"-100123");
  assert.equal(calls[1].body.expected_version,"v2");
  assert.equal(await page.getByLabel("Telegram 聊天 ID").inputValue(),"");
  assert.equal(await page.evaluate(()=>document.body.innerText.includes("notify.example")),false);
});

test("settings omit empty proxy panel and reveal individual maintenance instructions", async (t) => {
  const page = await consolePage(t, { viewport: { width: 390, height: 844 } });
  await go(page, "settings/notifications");
  const nav = page.getByRole("navigation", { name: "系统设置导航" });
  const nodes = nav.getByRole("button", { name: "服务与代理节点" });
  await nav.getByText("运维工具").waitFor();
  assert.equal(await nodes.isVisible(), false);
  await nav.getByText("运维工具").click();
  await nodes.click();
  await page.waitForURL("**/#/settings/nodes");
  await page.getByText("活跃代理", { exact: true }).waitFor();
  await page.getByText("活跃代理", { exact: true }).locator("..").getByText("0", { exact: true }).waitFor();
  assert.equal(await page.getByRole("heading", { name: "活跃代理节点" }).count(), 0);
  await go(page, "settings/reference");
  await nav.getByRole("button", { name: "运维与备份参考" }).waitFor();
  await page.getByText("隔离恢复演练", { exact: true }).click();
  await page.locator("code").filter({hasText:/python3 deploy.*drill/}).waitFor();
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
});

test("sync filter preview and MediaInfo prewarm switches work cleanly without unintended writes", async (t) => {
  const previews = [], writes = [];
  const warm = prewarm();
  const page = await consolePage(t, {
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/previews/sync-filter") {
        const body = req.postDataJSON();
        previews.push(body);
        return {
          json: {
            included: false,
            category: body.sample.kind === "file" ? "VIDEO" : null,
            decision: { reason: "excluded_directory", pattern: "Extras", component: "Extras" },
          },
        };
      }
      if (req.method() === "PUT" && path.endsWith("/prewarm")) {
        warm.config = req.postDataJSON();
        writes.push(path);
        return { json: warm };
      }
      if (req.method() === "POST" && path.endsWith("/prewarm/run")) {
        warm.manual_requested = true;
        writes.push(path);
        return { status: 202, json: warm };
      }
    },
  });

  await go(page, "tasks/a/settings");
  await page.getByLabel("排除目录名（每行一条）", { exact: true }).fill(" Extras ");
  await page.getByLabel("样例目录（相对任务根）", { exact: true }).fill("Movie/Extras");
  await page.getByLabel("样例大小（字节）", { exact: true }).fill("18446744073709551615");
  await page.getByRole("button", { name: "试跑同步过滤", exact: true }).click();
  await page.getByRole("status").filter({ hasText: "目录「Extras」命中排除规则「Extras」" }).waitFor();
  assert.equal(previews[0].sample.size_bytes, "18446744073709551615");
  assert.equal(writes.length, 0);

  // Abandon unsaved task edit via StickySaveBar before leaving
  await page.getByRole("button", { name: "放弃" }).click();

  await go(page, "tasks/a/media");
  const auto = page.getByRole("switch", { name: /新入库视频自动预热/ });
  await auto.waitFor();
  assert.equal(await page.locator('[name="cron"]').count(), 0);
  const advanced = page.getByText("探测频率与每轮上限");
  await advanced.click();
  await page.getByLabel("探测间隔（秒，10–3600）").fill("75");
  await advanced.click();
  await auto.click();
  await page.getByRole("button", { name: "保存预热设置" }).click();
  await page.getByRole("status").filter({ hasText: "预热设置已保存" }).waitFor();
  assert.equal(warm.config.auto_new, true);
  assert.equal(warm.config.interval_secs, 75);
  assert.equal(warm.config.cron_expr, "0 0 18 * * *");
  assert.equal(warm.config.enabled, false);

  await page.getByRole("button", { name: "立即预热一次" }).click();
  await page.getByRole("status").filter({ hasText: "单次预热已排队" }).waitFor();
});

test("115 driver App ID lives in Storage -> Drivers and supports quick setup inside Add Storage Source modal", async (t) => {
  let appSetting = { app_id: null, source: "unconfigured" };
  const page = await consolePage(t, {
    extra: { "/api/v1/settings/115": appSetting },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/settings/115") {
        if (req.method() === "GET") return { json: appSetting };
        if (req.method() === "PUT") {
          appSetting = { app_id: req.postDataJSON().app_id, source: "database" };
          return { json: appSetting };
        }
        if (req.method() === "DELETE") {
          appSetting = { app_id: null, source: "unconfigured" };
          return { json: appSetting };
        }
      }
    },
  });
  // Unconfigured: Storage Sources list stays clean, Add Storage Source modal offers quick inline fallback
  await go(page, "storage/sources");
  await page.getByRole("heading", { name: "已连接的网盘账号" }).waitFor();
  assert.equal(await page.getByLabel("115 App ID").count(), 0);
  await page.getByRole("button", { name: "添加网盘账号" }).click();
  const modal = page.getByRole("dialog");
  assert.equal(await modal.getByText("选择存储驱动", { exact: true }).count(), 0);
  await modal.getByLabel("115 App ID").fill("100197369");
  await modal.getByRole("button", { name: "保存 App ID" }).click();
  await page.getByRole("status").filter({ hasText: "115 驱动 App ID 已保存" }).waitFor();
  await modal.getByText("100197369").waitFor();
  assert.equal(appSetting.app_id, "100197369");
  await modal.getByRole("button", { name: "关闭" }).click();

  // Official management tab in Storage -> Drivers
  await page.getByRole("tab", { name: "驱动配置" }).click();
  await page.getByRole("heading", { name: "存储驱动配置" }).waitFor();
  await page.getByText("驱动已就绪").waitFor();
  await page.getByText("100197369").waitFor();
});

test("Storage -> Cloud Downloads switches sources, opens API helper drawer, picks sync task root and handles partial delete", async (t) => {
  let items = [offlineTask(1, "电影甲"), offlineTask(2, "电影乙", { status: "FAILED", percent_done: 0 })];
  const writes = [];
  const page = await consolePage(t, {
    extra: {
      "/api/v1/accounts": [
        account("acct", "主 115", { driver_kind: "115" }),
        account("acct-2", "备用 115", { driver_kind: "115" }),
      ],
    },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path.endsWith("/offline-tasks") && req.method() === "GET")
        return { json: offlinePage(items, 1) };
      if (path.endsWith("/offline-tasks") && req.method() === "POST") {
        writes.push([path, req.postDataJSON()]);
        return {
          json: {
            results: [{ index: 0, success: true, code: 0, message: "已添加", info_hash: offlineTask(3).info_hash }],
          },
        };
      }
      if (path.includes("/offline-tasks/") && req.method() === "DELETE") {
        if (path.endsWith(offlineTask(2).info_hash))
          return { status: 502, json: { error: { message: "结果不确定" } } };
        items = items.filter((x) => !path.endsWith(x.info_hash));
        return { status: 204 };
      }
    },
  });
  await go(page, "storage/downloads");
  await page.getByRole("heading", { name: "下载账号" }).waitFor();
  await page.getByLabel("选择下载账号").selectOption("acct");
  await page.getByText("电影甲", { exact: true }).waitFor();

  // Open API / Userscript helper drawer and verify account_id, task wp_path_id and redacted token placeholder
  await page.getByRole("button", { name: "脚本接入参数" }).click();
  const drawer = page.getByRole("dialog");
  await drawer.getByText("http://127.0.0.1/api/v1/accounts/acct/offline-tasks", { exact: true }).waitFor();
  await drawer.getByText("1234567890123456789").first().waitFor();
  await drawer.getByText("Bearer <VANE_ADMIN_TOKEN>").waitFor();
  await drawer.getByRole("button", { name: "关闭" }).click();

  await page.getByRole("button", { name: "添加云下载" }).click();
  const modal = page.getByRole("dialog");
  // Quick-pick existing sync task remote directory
  await modal.getByRole("button", { name: /电影/ }).click();
  await modal.getByPlaceholder("magnet:?xt=urn:btih:...").fill("magnet:?xt=urn:btih:abc");
  await modal.getByRole("button", { name: "提交添加（1）" }).click();
  await page.getByRole("status").filter({ hasText: "已添加 1 项，失败 0 项" }).waitFor();
  assert.equal(writes[0][0], "/api/v1/accounts/acct/offline-tasks");
  assert.deepEqual(writes[0][1].urls, ["magnet:?xt=urn:btih:abc"]);
  assert.equal(writes[0][1].wp_path_id, "1234567890123456789");

  await page.getByLabel("全选本页云下载").check();
  await page.getByRole("button", { name: "删除选中记录" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "确认" }).click();
  await page.getByRole("status").filter({ hasText: "已删除 1 项任务记录，1 项未确认删除" }).waitFor();
});

test("managed file drawer checks local disk state and deletion approval requires danger confirmation", async (t) => {
  const approved = [];
  const page = await consolePage(t, {
    pending: [{ id: "p1", task_id: "a", local_rel_path: "Old/Movie.strm", file_id: "9007199254740993" }],
    extra: {
      "/api/v1/media-files": { items: [managedFile("f1")], next: null },
    },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/media-files/f1") {
        return {
          json: {
            file: managedFile("f1"),
            task: { id: "a", name: "电影", remote_root_path: "/Movies", local_root: "/media/a" },
            local: { state: "MISSING", checked_at: "2026-12-06T04:00:00Z" },
          },
        };
      }
      if (path === "/api/v1/pending-deletes/approve") {
        approved.push(req.postDataJSON());
        return { json: { resolved: ["p1"], cancelled_reappeared: [], skipped_stale: [], left_pending: 0, aborted: null } };
      }
    },
  });

  await go(page, "activity/files?task_id=a");
  await page.getByText("f1.mkv", { exact: true }).click();
  const drawer = page.getByRole("dialog");
  await drawer.getByText("本地缺失", {exact: true}).waitFor();
  assert.equal(await drawer.getByText("网盘文件 ID").isVisible(), false);
  await drawer.getByText("网盘文件技术详情").click();
  await drawer.getByText("网盘文件 ID").waitFor();
  await drawer.getByRole("button", { name: "关闭" }).click();

  await go(page, "activity/approvals");
  await page.getByText("Old/Movie.strm").click();
  assert.equal(await page.getByLabel("跳过远端复核").count(), 0);
  await page.getByRole("button", { name: "批准删除 (1)" }).click();
  const dialog = page.getByRole("dialog");
  assert.equal(await dialog.getByRole("button", { name: "确认" }).isDisabled(), true);
  await dialog.getByRole("checkbox").check();
  await dialog.getByRole("button", { name: "确认" }).click();
  await page.getByRole("status").filter({ hasText: "已批准删除 1" }).waitFor();
  assert.deepEqual(approved, [{ task_id: "a", ids: ["p1"] }]);
});

test("playback failure drawer, playback rule preview and webhook 401 keep admin session alive", async (t) => {
  const previews = [];
  const page = await consolePage(t, {
    extra: {
      "/api/v1/playback-failures": {
        items: [{
          id: "fail-1", node_id: "core-local", at: "2026-12-06T03:55:00Z", status: 404,
          stage: "routing", reason: "unknown_server", action: "reject", listener: "client",
          kind: "stream", method: "GET", server_id: "srv-1", task_id: "a", elapsed_ms: 1.4,
        }],
        next_before: null,
        sources: [{ node_id: "core-local", local: true, stale: false, capacity: 2000, last_report_at: null }],
        scope: "recent_memory",
        as_of: "2026-12-06T04:00:00Z",
        window_start: "2026-12-06T03:00:00Z",
        summary: { failures: 1, affected_nodes: 1, affected_servers: 1, affected_tasks: 1, by_stage: { routing: 1 }, by_status: { "404": 1 }, latest_at: "2026-12-06T03:55:00Z" },
      },
    },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/previews/playback-rules") {
        previews.push(req.postDataJSON());
        return { json: { action: "origin", matched_rule_index: 0 } };
      }
      if (path === "/api/v1/library/requests") {
        return { status: 401, json: { error: { code: "unauthorized", message: "invalid credential" } } };
      }
    },
  });

  await go(page, "media/diagnostics");
  const help = page.getByRole("button",{name:"说明"}).last();
  await help.click();
  await page.getByRole("tooltip").waitFor();
  await help.press("Escape");
  assert.equal(await page.getByRole("tooltip").count(),0);
  await page.getByRole("button", { name: /没有匹配到可用媒体服务器/ }).press("Enter");
  const drawer = page.getByRole("dialog");
  await drawer.getByText("检查请求 Host、监听端口").waitFor();
  await drawer.getByRole("button", { name: "关闭" }).click();

  await go(page, "media/rules");
  await page.getByRole("button", { name: "添加规则" }).click();
  await page.getByLabel("规则 1 播放方式", { exact: true }).selectOption("origin");
  await page.getByText("匹配所有请求", { exact: true }).waitFor();
  await page.getByText("模拟播放请求", { exact: true }).click();
  await page.getByRole("button", { name: "试跑播放规则", exact: true }).click();
  await page.getByRole("status").filter({ hasText: "首条命中规则 #1" }).waitFor();
  assert.equal(previews.length, 1);

  // Navigating away with unsaved rule triggers discard confirmation
  await go(page, "settings/webhook");
  await page.getByRole("dialog").getByRole("button", { name: "确认" }).click();
  await page.getByLabel("远端目录路径").fill("/Movies/Test");
  await page.getByLabel("幂等键").fill("saved-event-key");
  await page.getByLabel("任务专用调用凭据").fill("wrong-scoped-token");
  await page.getByRole("button", { name: "提交目录入库请求" }).click();
  await page.getByRole("alert").filter({ hasText: "任务专用调用凭据无效" }).waitFor();
  assert.equal(await page.getByLabel("任务专用调用凭据").inputValue(), "");
  assert.equal(await page.getByLabel("幂等键").inputValue(), "saved-event-key");
  assert.equal(await page.getByLabel("管理员令牌").count(), 0, "webhook 401 must not log out admin");
});

test("all workspaces and storage destinations fit 390px and 1440px in light and dark themes under strict CSP", async (t) => {
  const page = await consolePage(t, {
    runs: [{
      id: "r1", task_id: "a", mode: "EVENT", status: "COMPLETED", run_seq: 12,
      failed_dirs: 0, stats: { dirs: 2, created: 1 },
      started_at: "2026-12-06T03:50:00Z", finished_at: "2026-12-06T03:50:04Z", error_summary: null,
    }],
  });
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  const routes = ["overview", "tasks", "tasks/new", "tasks/a/sync", "tasks/a/media", "storage/sources", "storage/downloads", "storage/organizer", "storage/drivers", "media/servers", "activity/runs", "settings/notifications"];
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
    for (const theme of ["light", "dark"]) {
      await page.evaluate((next) => {
        localStorage.setItem("vane_theme", next);
        document.documentElement.dataset.theme = next;
      }, theme);
      for (const route of routes) {
        await go(page, route);
        await page.waitForTimeout(120);
        if (route === "tasks" || route === "tasks/new" || route === "settings/notifications") {
          await page.screenshot({ path: new URL(`../../target/web-console-review/${route.replace("/", "-")}-${width}-${theme}.png`, import.meta.url).pathname, fullPage: true, animations: "disabled" });
        }
        assert.equal(
          await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth),
          false,
          `no horizontal overflow on ${route} (${width}px ${theme})`,
        );
      }
      await go(page, "overview");
      await page.waitForTimeout(120);
      await page.screenshot({
        path: new URL(`../../target/web-console-review/overview-${width}-${theme}.png`, import.meta.url).pathname,
        fullPage: true,
        animations: "disabled",
      });
    }
  }
});

const regexStep = (name, pattern, replacement) => ({ name, enabled: true, operation: { kind: "REPLACE", pattern, replacement, replace_all: true, require_match: false } });
const organizerConfig = {
  version: 2, min_video_bytes: 104857600, cleanup_mode: "KEEP", folder_fallback_to_directory: true,
  folder_pipeline: { input: "VIDEO_STEM", steps: [regexStep("去广告", "^ad-", ""), { name: "编号", enabled: true, operation: { kind: "EXTRACT", pattern: String.raw`(?i)\b([a-z]+-[0-9]+)\b`, replacement: "${1}" } }, { name: "大写", enabled: true, operation: { kind: "UPPERCASE" } }] },
  filename_pipeline: { input: "MATCHED_SOURCE", steps: [regexStep("去广告", "^ad-", ""), regexStep("中文标记", "-ch$", "-C"), { name: "大写", enabled: true, operation: { kind: "UPPERCASE" } }] },
};
const organizerTraces = [{ source_id: "100", source_name: "ABP-123-ch.mp4", target: "FILENAME", input_source: "VIDEO_STEM", input: "ABP-123-ch", output: "ABP-123-C", status: "READY", steps: [{ index: 1, name: "中文标记", input: "ABP-123-ch", output: "ABP-123-C", status: "APPLIED" }, { index: 2, name: "停用示例", input: "ABP-123-C", output: "ABP-123-C", status: "DISABLED" }] }];
const organizerRule = {
  id: "org1", name: "下载收件箱", account_id: "acct", source_dir_id: "10", source_dir_path: "/Inbox",
  target_dir_id: "20", target_dir_path: "/Archive", trash_dir_id: null, trash_dir_path: null,
  config: { ...organizerConfig, cleanup_mode: "DELETE" }, auto_trigger_sync: true, latest_run: null,
};
const organizerPlan = {
  run_id: "op1", rule_id: "org1", plan_hash: "a".repeat(64), write_enabled: false,
  items: [
    { item_id: "ready", source: { source_id: "90", source_name: "ABP-123-ch", is_dir: true }, status: "READY", folder_name: "ABP-123", files: [{ source: { file_id: "100", relative_path: "ABP-123-ch/ABP-123-ch.mp4", size_bytes: "9007199254740993" }, target_name: "ABP-123-C.mp4", subtitle: false }], cleanup: [{ file_id: "101", relative_path: "ABP-123-ch/readme.txt", is_dir: false, size_bytes: "100" }], remove_source_dir: true },
    { item_id: "skip", source: { source_id: "102", source_name: "MUKD-586.mp4", is_dir: false }, status: "SKIP_TARGET_EXISTS", folder_name: "MUKD-586", files: [], cleanup: [], remove_source_dir: false },
  ],
};

test("new organizer rules summarize defaults and keep management separate", async (t) => {
  const page = await consolePage(t, {
    viewport: { width: 390, height: 844 },
    extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false } },
  });
  await go(page, "storage/organizer");
  await page.getByText("管理规则", { exact: true }).waitFor();
  const retire = page.getByRole("button", { name: "退役规则", exact: true });
  assert.equal(await retire.isVisible(), false);
  await page.getByText("管理规则", { exact: true }).click();
  await retire.waitFor();
  await page.getByRole("button", { name: "新增规则", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "新增收件箱规则" });
  const movie = editor.getByRole("button", { name: "电影多版本" });
  assert.equal(await movie.getAttribute("aria-pressed"), "true");
  assert.equal(await editor.getByRole("button", { name: "按编号整理" }).count(), 0);
  await editor.locator("summary").filter({hasText:"用样本测试"}).click();
  const sample = editor.getByLabel("样本文件列表");
  assert.match(await sample.inputValue(), /Film.2024/);
  await editor.getByRole("button", { name: "剧集 / 动漫" }).click();
  assert.match(await sample.inputValue(), /S1E2/);
  await sample.fill("My.File.mkv");
  await movie.click();
  assert.equal(await sample.inputValue(), "My.File.mkv");
  const summary = editor.getByText("视频筛选 · 100 MiB · 保留杂项", { exact: true });
  const schedule = editor.getByRole("switch", { name: /定时检查收件箱/ });
  const automatic = editor.getByRole("switch", { name: /自动归档/ });
  assert.equal(await schedule.isChecked(), false);
  await schedule.check();
  assert.equal(await editor.getByLabel("检查间隔（分钟）").inputValue(), "30");
  assert.equal(await automatic.isChecked(), false);
  await automatic.check();
  await schedule.uncheck();
  assert.equal(await automatic.count(), 0);
  await schedule.check();
  assert.equal(await automatic.isChecked(), false);
  await summary.waitFor();
  assert.equal(await editor.getByLabel("最小主视频大小").isVisible(), false);
  await summary.click();
  await editor.getByLabel("最小主视频大小").selectOption({ label: "50 MiB" });
  await editor.getByText("视频筛选 · 50 MiB · 保留杂项", { exact: true }).waitFor();
});

test("organizer draft preview is local, invalidates stale results, saves validated transport and keeps cloud execution disabled", async (t) => {
  const requests = [];
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false, write_block_reason: "driver_write_unsupported" } },
    handle: async (req) => {
      const path = new URL(req.url()).pathname;
      if (req.method() !== "GET") requests.push({ path, method: req.method(), body: req.postDataJSON(), headers: req.headers() });
      if (path === "/api/v1/previews/organizer-rule") return { json: { ...organizerPlan, run_id: undefined, traces: organizerTraces } };
      if (path === "/api/v1/organizer/rules/org1" && req.method() === "PATCH") return { json: { ...organizerRule, ...req.postDataJSON() } };
      if (path === "/api/v1/organizer/rules/org1/plan") return { json: organizerPlan };
    },
  });
  await go(page, "storage/organizer");
  await page.getByRole("heading", { name: "整理归档规则" }).waitFor();
  await page.getByRole("button", { name: "编辑", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "编辑收件箱规则" });
  await editor.waitFor();
  await editor.locator("summary").filter({ hasText: "用样本测试" }).click();
  await editor.getByLabel("样本文件列表").fill("SSIS-001/SSIS-001-ch-cd1.mp4|9007199254740993\nSSIS-001/SSIS-001-ch-cd2.mp4|4294967296\nSSIS-001/SSIS-001-ch-cd1.chs.srt|100");
  const preview = editor.getByRole("button", { name: "样本即时试跑", exact: true });
  await preview.click();
  await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
  assert.equal(requests.length, 1);
  assert.equal(requests[0].path, "/api/v1/previews/organizer-rule");
  assert.equal(requests[0].body.entries.find((e) => e.name.endsWith("cd1.mp4")).size_bytes, "9007199254740993");
  assert.equal(requests[0].body.entries[0].is_dir, true);
  assert.equal(requests[0].headers["x-vane-csrf"], "65".padStart(64, "0"));
  await editor.locator("summary").filter({ hasText: "每步改名结果" }).click();
  await editor.getByLabel("管道逐步结果").getByText("1. 中文标记 · 已应用", { exact: true }).waitFor();
  await editor.getByLabel("管道逐步结果").getByText("2. 停用示例 · 已停用", { exact: true }).waitFor();
  await editor.locator("summary").filter({ hasText: "自定义改名规则" }).click();
  await editor.getByLabel("编辑视频名管道步骤 2", { exact: true }).click();
  await editor.getByLabel("视频名管道步骤 2替换内容", { exact: true }).fill("-字幕");
  assert.equal(await editor.getByText("ABP-123-C.mp4", { exact: true }).count(), 0);
  await editor.getByLabel("最小主视频大小").selectOption({ label: "50 MiB" });
  await editor.getByLabel("规则名称", { exact: true }).fill("新的收件箱");
  await editor.getByLabel("杂项清理方式", { exact: true }).selectOption("KEEP");
  await editor.getByRole("button", { name: "保存规则" }).click();
  await editor.waitFor({ state: "hidden" });
  assert.equal(requests[1].path, "/api/v1/organizer/rules/org1");
  assert.equal(requests[1].body.config.min_video_bytes, 52428800);
  assert.equal(requests[1].body.config.cleanup_mode, "KEEP");
  assert.equal(requests[1].body.config.version, 2);
  assert.equal(requests[1].body.config.filename_pipeline.steps[1].operation.replacement, "-字幕");
  assert.equal("preserve_suffixes" in requests[1].body.config, false);
  await page.getByRole("button", { name: "预演整理计划" }).click();
  await page.getByRole("heading", { name: "预演整理计划" }).waitFor();
  const panel = page.getByRole("region", { name: "预演结果" });
  await page.locator('[aria-label="预演结果"]:focus').waitFor();
  assert.equal(await panel.getByText("命名候选", { exact: true }).count(), 0);
  assert.equal(await panel.getByText(/计划 ID：/).isVisible(), false);
  await panel.getByText("计划标识").click();
  await panel.getByText(/计划 ID：/).waitFor();
  const selection = page.getByLabel("选择 ABP-123-ch", { exact: true });
  assert.equal(await selection.isDisabled(), true);
  assert.equal(await page.getByLabel("选择 MUKD-586.mp4").isDisabled(), true);
  assert.equal(await page.getByRole("button", { name: "执行选中整理（0）" }).isDisabled(), true);
  await page.getByRole("button", { name: "查看杂项" }).click();
  await page.getByRole("dialog", { name: "拟清理的杂项" }).waitFor();
  await page.getByText("ABP-123-ch/readme.txt", { exact: true }).waitFor();
  assert.equal(requests.some((r) => r.path.endsWith("/execute")), false);
});

test("organizer editor and populated plan fit mobile and desktop themes under CSP", async (t) => {
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false } },
    handle: async (req) => { const path = new URL(req.url()).pathname; return path.endsWith("/plan") ? { json: organizerPlan } : path.endsWith("/organizer-rule") ? { json: { ...organizerPlan, traces: organizerTraces } } : undefined; },
  });
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: width === 390 ? 844 : 900 });
    for (const theme of ["light", "dark"]) {
      await page.evaluate((next) => { document.documentElement.dataset.theme = next; }, theme);
      await go(page, "storage/organizer");
      await page.getByRole("button", { name: "预演整理计划" }).click();
      await page.getByRole("heading", { name: "预演整理计划" }).waitFor();
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
      await page.screenshot({ path: new URL(`../../target/web-console-review/organizer-${width}-${theme}.png`, import.meta.url).pathname, fullPage: false, animations: "disabled" });
      await page.getByRole("button", { name: "编辑", exact: true }).click();
      const editor = page.getByRole("dialog", { name: "编辑收件箱规则" });
      await editor.waitFor();
      assert.equal(await editor.evaluate((el) => el.scrollWidth > el.clientWidth), false);
      await page.screenshot({ path: new URL(`../../target/web-console-review/organizer-editor-${width}-${theme}.png`, import.meta.url).pathname, fullPage: true, animations: "disabled" });
      await editor.locator("summary").filter({ hasText: "自定义改名规则" }).click();
      await editor.getByLabel("编辑视频名管道步骤 2", { exact: true }).click();
      await editor.getByLabel("视频名管道步骤 2正则", { exact: true }).scrollIntoViewIfNeeded();
      assert.equal(await editor.evaluate((el) => el.scrollWidth > el.clientWidth), false);
      await page.screenshot({ path: new URL(`../../target/web-console-review/organizer-pipeline-${width}-${theme}.png`, import.meta.url).pathname, fullPage: true, animations: "disabled" });
      await editor.locator("summary").filter({ hasText: "用样本测试" }).click();
      await editor.getByRole("button", { name: "样本即时试跑", exact: true }).click();
      await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
      await editor.locator("summary").filter({ hasText: "每步改名结果" }).click();
      await editor.getByLabel("管道逐步结果").scrollIntoViewIfNeeded();
      assert.equal(await editor.evaluate((el) => el.scrollWidth > el.clientWidth), false);
      await page.screenshot({ path: new URL(`../../target/web-console-review/organizer-traces-${width}-${theme}.png`, import.meta.url).pathname, fullPage: true, animations: "disabled" });
      await editor.getByRole("button", { name: "取消", exact: true }).click();
      await editor.waitFor({ state: "hidden" });
    }
  }
});


test("organizer pipeline steps can be added reordered disabled deleted and reset without evaluating regex in the browser", async (t) => {
  const requests = [];
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false } },
    handle: async (req) => {
      const path = new URL(req.url()).pathname;
      if (req.method() === "POST" && path.endsWith("/organizer-rule")) { requests.push(req.postDataJSON()); return { json: { ...organizerPlan, traces: organizerTraces } }; }
    },
  });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "编辑", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "编辑收件箱规则" });
  await editor.locator("summary").filter({ hasText: "自定义改名规则" }).click();
  await editor.locator("summary").filter({ hasText: "用样本测试" }).click();
  await editor.getByRole("button", { name: "添加视频名管道步骤", exact: true }).click();
  await editor.getByLabel("视频名管道步骤 4名称", { exact: true }).fill("捕获组重排");
  await editor.getByLabel("视频名管道步骤 4正则", { exact: true }).fill(String.raw`(?P<title>.+)_(\d{4})`);
  await editor.getByLabel("视频名管道步骤 4替换内容", { exact: true }).fill("${2}-${title}-$$");
  await editor.getByLabel("视频名管道步骤 4操作", { exact: true }).selectOption("EXTRACT");
  await editor.getByRole("button", { name: "视频名管道步骤 4上移", exact: true }).click();
  await editor.getByRole("switch", { name: "视频名管道步骤 3启用", exact: true }).uncheck();
  await editor.getByRole("button", { name: "样本即时试跑", exact: true }).click();
  await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
  assert.equal(requests[0].config.filename_pipeline.steps[2].name, "捕获组重排");
  assert.equal(requests[0].config.filename_pipeline.steps[2].operation.kind, "EXTRACT");
  assert.equal(requests[0].config.filename_pipeline.steps[2].operation.replacement, "${2}-${title}-$$");
  assert.equal(requests[0].config.filename_pipeline.steps[2].enabled, false);
  await editor.getByRole("button", { name: "视频名管道步骤 3删除", exact: true }).click();
  assert.equal(await editor.getByText("ABP-123-C.mp4", { exact: true }).count(), 0);
  await editor.getByText("更多模板与原名保留").click();
  await editor.getByRole("button", { name: "沿用目录名和视频名", exact: true }).click();
  await editor.getByRole("button", { name: "样本即时试跑", exact: true }).click();
  await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
  assert.deepEqual(requests[1].config.filename_pipeline, { input: "VIDEO_STEM", steps: [] });
  assert.deepEqual(requests[1].config.folder_pipeline, { input: "DIRECTORY_NAME", steps: [] });
  assert.equal(requests[1].config.folder_fallback_to_directory, false);
  await editor.getByRole("button", { name: "按编号整理", exact: true }).click();
  await editor.getByRole("button", { name: "样本即时试跑", exact: true }).click();
  await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
  assert.equal(requests[2].config.filename_pipeline.steps.length, 11);
  assert.equal(requests[2].config.folder_pipeline.steps.length, 4);
  assert.equal(requests[2].config.cleanup_mode, "DELETE");
  assert.equal(requests[2].config.folder_fallback_to_directory, true);
  await editor.getByRole("button", { name: "番号多版本", exact: true }).click();
  await editor.getByRole("button", { name: "样本即时试跑", exact: true }).click();
  await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
  assert.equal(requests[3].config.filename_pipeline.steps.at(-1).name, "分隔版本");
  assert.equal(requests[3].config.cleanup_mode, "DELETE");
  for (const [label, layout] of [["剧集 / 动漫", "SEASONS"], ["原名直通", "PRESERVE"], ["轻度清洗", "PRESERVE"], ["电影多版本", undefined]]) {
    await editor.getByRole("button", { name: label, exact: true }).click();
    await editor.getByRole("button", { name: "样本即时试跑", exact: true }).click();
    await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
    assert.equal(requests.at(-1).config.layout, layout);
    assert.equal(requests.at(-1).config.ai_fallback_enabled ?? false, false);
  }
});

test("organizer KEEP execution confirms only selected items, persists cancel, resumes explicitly and shows audit", async (t) => {
  const requests = [];
  let current = {
    execution_id: "exec1", preview_run_id: "op1", rule_id: "org1", environment: "OPEN115", revision: "3", status: "RUNNING",
    plan_hash: "a".repeat(64), selected_item_ids: ["ready"], cancel_requested: false, failure: null, write_enabled: true,
    commands: [{ kind: "CREATE_DIRECTORY", parent_id: "20", name: "ABP-123" }, { kind: "MOVE_FILE", file_id: "100", directory_step: 0 }, { kind: "RENAME_FILE", file_id: "100", directory_step: 0, name: "ABP-123-C.mp4" }],
    steps: [{ status: "VERIFIED", accepted: true, created_id: "9007199254740993", observed_mtime: null }, { status: "PENDING", accepted: false, created_id: null, observed_mtime: null }, { status: "PENDING", accepted: false, created_id: null, observed_mtime: null }],
  };
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [{ ...organizerRule, config: organizerConfig }], write_enabled: true } },
    handle: async (req) => {
      const path = new URL(req.url()).pathname;
      if (req.method() !== "GET") requests.push({ path, body: req.postDataJSON() });
      if (path.endsWith("/plan")) return { json: { ...organizerPlan, write_enabled: true, cleanup_mode: "KEEP", execution_supported_item_ids: ["ready"], items: organizerPlan.items.map((i) => ({ ...i, remove_source_dir: false, cleanup: [] })) } };
      if (path.endsWith("/execute")) return { status: 202, json: current };
      if (path.endsWith("/cancel")) { current = { ...current, status: "CANCELLED", cancel_requested: true }; return { json: current }; }
      if (path.endsWith("/resume")) { current = { ...current, status: "COMPLETED", cancel_requested: false, steps: current.steps.map((s) => ({ ...s, status: "VERIFIED" })) }; return { status: 202, json: current }; }
      if (path.endsWith("/audit")) return { json: { checkpoints: [{ revision: "0", status: "PENDING", recorded_at: "2026-12-07T00:00:00Z", detail: { step_changes: [] } }], controls: [{ kind: "CANCEL_REQUESTED", recorded_at: "2026-12-07T00:01:00Z" }], next_revision: "0" } };
      if (path.endsWith("/sync")) return { json: current.status === "COMPLETED" ? { captured: true, next_step: null, items: [
        { request_id: "request1", directory: { step_index: 0, directory_id: "9007199254740993", name: "ABP-123", absolute_path: "/Archive/ABP-123" }, task: { task_id: "a", root_id: "20", root_path: "/Archive", relative_path: "ABP-123" }, status: "ACCEPTED", issue_code: null, sync_run: { id: "sync1", status: "COMPLETED" } },
        { request_id: "request2", directory: { step_index: 3, directory_id: "9007199254740994", name: "MUKD-586", absolute_path: "/Archive/MUKD-586" }, task: { task_id: "a", root_id: "20", root_path: "/Archive", relative_path: "MUKD-586" }, status: "PENDING", issue_code: "task_disabled", sync_run: null },
      ] } : { captured: false, next_step: null, items: [] } };
      if (path === "/api/v1/organizer/executions/exec1") return { json: current };
    },
  });
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"预演整理计划"}).click();
  await page.getByLabel("选择 ABP-123-ch",{exact:true}).check();
  const execute=page.getByRole("button",{name:"执行选中整理（1）"});
  assert.equal(await execute.isEnabled(),true);
  await execute.click();
  let dialog=page.getByRole("dialog",{name:"确认操作"});
  await dialog.getByRole("button",{name:"取消",exact:true}).click();
  assert.equal(requests.some((r)=>r.path.endsWith("/execute")),false);
  await execute.click();
  dialog=page.getByRole("dialog",{name:"确认操作"});
  await dialog.getByRole("button",{name:"确认",exact:true}).click();
  await page.getByRole("heading",{name:"整理执行记录",exact:true}).waitFor();
  await page.getByText("已核验 1 / 3 步 · 修订 3",{exact:true}).waitFor();
  assert.deepEqual(requests.find((r)=>r.path.endsWith("/execute")).body,{plan_hash:"a".repeat(64),selected_item_ids:["ready"]});
  assert.equal(await execute.isDisabled(),true);
  await page.getByRole("button",{name:"请求取消整理",exact:true}).click();
  await page.getByText("已取消",{exact:true}).waitFor();
  assert.deepEqual(requests.find((r)=>r.path.endsWith("/cancel")).body,{});
  await page.getByRole("button",{name:"核对并继续",exact:true}).click();
  await page.getByRole("dialog",{name:"确认操作"}).getByRole("button",{name:"确认",exact:true}).click();
  await page.getByText("已完成",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"核对并继续",exact:true}).count(),0);
  const sync = page.getByLabel("归档后的同步状态", { exact: true });
  await sync.getByRole("button", { name: "刷新同步状态", exact: true }).click();
  await sync.getByText("同步已受理", { exact: true }).waitFor();
  await sync.getByText("任务停用，等待启用", { exact: true }).waitFor();
  assert.equal(await sync.getByRole("link", { name: "同步已完成 · 查看同步运行" }).getAttribute("href"), "#/activity/runs?run_id=sync1");
  await page.getByRole("button",{name:"查看逐步审计",exact:true}).click();
  await page.getByLabel("整理逐步审计").getByText("2026-12-07T00:01:00Z · 请求取消",{exact:true}).waitFor();
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  for (const width of [390,1440]) {
    await page.setViewportSize({width,height:width===390?844:900});
    await page.evaluate(()=>window.scrollTo(0,0));
    for (const theme of ["light","dark"]) {
      await page.evaluate((next)=>{document.documentElement.dataset.theme=next;},theme);
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
      await page.screenshot({path:new URL(`../../target/web-console-review/organizer-execution-${width}-${theme}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
    }
  }
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
});


test("organizer mixed video and subtitle plans show counts and enforce server eligibility", async (t) => {
  let enabled = false;
  const requests = [];
  const files = [
    ["100", "part1-old.MKV", "part1.MKV", false],
    ["101", "part1-old.chs.SRT", "part1.chs.SRT", true],
    ["102", "part2-old.mp4", "part2.mp4", false],
    ["103", "part2-old.en.ass", "part2.en.ass", true],
  ].map(([id, name, target, subtitle]) => ({ source: { file_id: id, relative_path: `collection/${name}`, size_bytes: subtitle ? "128" : "104857600" }, target_name: target, subtitle }));
  const page = await consolePage(t, {
    handle: async (req) => {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/organizer/rules") return { json: { rules: [{ ...organizerRule, config: organizerConfig }], write_enabled: enabled } };
      if (path.endsWith("/plan")) return { json: { ...organizerPlan, cleanup_mode: "KEEP", write_enabled: enabled,
        execution_supported_item_ids: ["mixed"], execution_block_reasons: { missing: "MISSING_FILE_IDENTITY" },
        items: [
          { item_id: "mixed", source: { source_id: "50", source_name: "collection", is_dir: true }, status: "READY", folder_name: "collection", files, cleanup: [], remove_source_dir: false },
          { item_id: "missing", source: { source_id: "51", source_name: "missing-identity", is_dir: true }, status: "READY", folder_name: "missing-identity", files: [], cleanup: [], remove_source_dir: false },
        ] } };
      if (path.endsWith("/execute")) requests.push(req.postDataJSON());
    },
  });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "预演整理计划" }).click();
  await page.getByText("所选视频和字幕都须非空并具有 SHA1", { exact: true }).waitFor();
  await page.getByLabel("选择 collection", { exact: true }).check();
  await page.getByText("已选 1 项，拟移动 2 个视频、2 个字幕。杂项与原目录全部保留。", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "执行选中整理（1）" }).isDisabled(), true);
  assert.equal(requests.length, 0);
  enabled = true;
  await page.reload();
  await page.getByText("允许整理写入", { exact: true }).waitFor();
  await page.getByRole("button", { name: "预演整理计划" }).click();
  await page.getByLabel("选择 collection", { exact: true }).check();
  assert.equal(await page.getByRole("button", { name: "执行选中整理（1）" }).isEnabled(), true);
  assert.equal(await page.getByLabel("选择 missing-identity", { exact: true }).isDisabled(), true);
  await page.getByRole("button", {name:"清空选择", exact:true}).click();
  assert.equal(await page.getByLabel("选择 collection", { exact:true }).isChecked(), false);
  await page.getByRole("button", {name:"全选可执行项（1）"}).click();
  assert.equal(await page.getByLabel("选择 collection", { exact:true }).isChecked(), true);
  await page.getByText("collection/part1.MKV", {exact:true}).waitFor();
  for (const target of ["part1.MKV", "part1.chs.SRT", "part2.mp4", "part2.en.ass"]) {
    await page.getByText(target, { exact: true }).waitFor();
  }
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: width === 390 ? 844 : 1000 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
    await page.screenshot({ path: new URL(`../../target/web-console-review/organizer-formats-${width}.png`, import.meta.url).pathname, fullPage: true, animations: "disabled" });
  }
  await page.getByRole("button", { name: "执行选中整理（1）" }).click();
  await page.getByText("执行选中的 1 项整理，移动 2 个视频、2 个字幕并按预演改名？杂项和原目录全部保留。", { exact: true }).waitFor();
  await page.getByRole("dialog", { name: "确认操作" }).getByRole("button", { name: "取消", exact: true }).click();
  assert.equal(requests.length, 0);
});

test("organizer sync status paginates readonly requests and keeps review separate from archive success", async (t) => {
  const queries = [];
  const e = { execution_id: "sync-exec", preview_run_id: "op1", rule_id: "org1", environment: "OPEN115", revision: "10", status: "COMPLETED", plan_hash: "a".repeat(64), selected_item_ids: ["ready"], cancel_requested: false, failure: null, write_enabled: false, commands: [{ kind: "CREATE_DIRECTORY", parent_id: "20", name: "ABP-123" }], steps: [{ status: "VERIFIED", accepted: true, created_id: "9007199254740993", observed_mtime: null }] };
  const item = (request_id, status, issue_code, sync_run = null) => ({ request_id, status, issue_code, sync_run, directory: { step_index: 0, directory_id: "9007199254740993", name: "ABP-123", absolute_path: "/Archive/ABP-123" }, task: { task_id: "a", root_id: "20", root_path: "/Archive", relative_path: "ABP-123" } });
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [{ ...organizerRule, config: organizerConfig }], write_enabled: false } },
    handle: async (req) => {
      const url = new URL(req.url());
      if (url.pathname.endsWith("/plan")) return { json: { ...organizerPlan, execution: e, cleanup_mode: "KEEP" } };
      if (url.pathname.endsWith("/sync")) {
        assert.equal(req.method(), "GET");
        queries.push(url.searchParams.get("after_step"));
        return { json: url.searchParams.get("after_step") === "-1" ? { captured: true, next_step: 5, notifications_enabled:true,
        notification:{active:true,outcome:"deferred",rounds:1,last_attempt:"2026-12-15T01:00:00Z",eligible_at:"2026-12-15T01:15:00Z"},
        items: [item("pending", "PENDING", "task_busy"), item("skip", "SKIPPED", "auto_sync_disabled")] } : { captured: true, next_step: null, notifications_enabled:true,
        notification:{active:true,outcome:"acknowledged",rounds:2,last_attempt:"2026-12-15T01:15:00Z",eligible_at:"2026-12-16T01:15:00Z"},
        items: [item("review", "NEEDS_REVIEW", "archive_root_changed", { id: "retained-run", status: "ABORTED_ERROR" }), item("no-match", "NO_MATCH", null)] } };
      }
      if (url.pathname === "/api/v1/organizer/executions/sync-exec") return { json: e };
    },
  });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "预演整理计划", exact: true }).click();
  await page.getByRole("button", { name: "查看此计划的执行", exact: true }).click();
  const sync = page.getByLabel("归档后的同步状态", { exact: true });
  await sync.getByText("任务忙，等待下次派发", { exact: true }).waitFor();
  await sync.getByText(/第 1 轮 · 投递未获确认/).waitFor();
  await sync.getByText(/通知重试不会重新整理或同步/).waitFor();
  await sync.getByText("完成时未启用自动同步", { exact: true }).waitFor();
  await sync.getByRole("button", { name: "下一页同步", exact: true }).click();
  await sync.getByText(/第 2 轮 · 接收端已确认/).waitFor();
  await sync.getByText(/整理已完成 · 入库失败/).waitFor();
  await sync.getByText("同步待人工核对", { exact: true }).waitFor();
  await sync.getByText("没有匹配的同步任务", { exact: true }).waitFor();
  assert.equal(await sync.getByRole("link", { name: "同步已中止 · 查看同步运行" }).getAttribute("href"), "#/activity/runs?run_id=retained-run");
  assert.equal(await sync.getByRole("button", { name: "下一页同步", exact: true }).isDisabled(), true);
  await page.getByText("已完成", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "核对并继续", exact: true }).count(), 0);
  await sync.getByRole("button", { name: "同步第一页", exact: true }).click();
  await sync.getByText("等待同步", { exact: true }).waitFor();
  assert.ok(queries.includes("-1") && queries.includes("5"));
});

test("organizer disposition keeps original steps visible and permanently removes resume and cancel controls", async (t) => {
  const e = { execution_id: "closed-exec", preview_run_id: "op1", rule_id: "org1", environment: "OPEN115", revision: "6", status: "CANCELLED", plan_hash: "a".repeat(64), selected_item_ids: ["ready"], cancel_requested: true, failure: null, write_enabled: true, disposition: { kind: "abandon_remaining", closed_revision: 6 }, commands: [{ kind: "CREATE_DIRECTORY", parent_id: "20", name: "ABP-123" }, { kind: "MOVE_FILE", file_id: "100", directory_step: 0 }], steps: [{ status: "VERIFIED", accepted: true, created_id: "900", observed_mtime: null }, { status: "PENDING", accepted: false, created_id: null, observed_mtime: null }] };
  const writes = [];
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [{ ...organizerRule, config: organizerConfig }], write_enabled: true } },
    handle: async (req) => {
      const url = new URL(req.url());
      if (req.method() !== "GET") writes.push(url.pathname);
      if (url.pathname.endsWith("/plan")) return { json: { ...organizerPlan, execution: e, cleanup_mode: "KEEP" } };
      if (url.pathname === "/api/v1/organizer/executions/closed-exec") return { json: e };
      if (url.pathname.endsWith("/sync")) return { json: { captured: false, next_step: null, items: [] } };
    },
  });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "预演整理计划", exact: true }).click();
  await page.getByRole("button", { name: "查看此计划的执行", exact: true }).click();
  await page.getByText("剩余计划已显式终止，占用已解除。已核验的云端效果保留，此执行不能恢复。", { exact: true }).waitFor();
  await page.getByText("已取消", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "核对并继续", exact: true }).count(), 0);
  assert.equal(await page.getByRole("button", { name: "请求取消整理", exact: true }).count(), 0);
  assert.equal(await page.getByText("取消请求已保存，当前安全步骤核对后停止。停止的执行可显式恢复。", { exact: true }).count(), 0);
  await page.getByText("新建目录 ABP-123", { exact: false }).waitFor();
  await page.getByText("移动文件 100", { exact: false }).waitFor();
  assert.deepEqual(writes, ["/api/v1/organizer/rules/org1/plan"]);
});

test("retired task history paginates and hides every task write action", async (t) => {
  const retiredTask = task("retired-a", "退役电影", {enabled: false, retired_at: "2026-12-07T00:00:00Z"});
  const historyReads = [];
  const page = await consolePage(t, {handle: (req) => {
    const url=new URL(req.url()); const method=req.method();
    if (url.pathname === "/api/v1/sync-tasks" && url.searchParams.get("retired") === "true") {
      historyReads.push(url.searchParams.get("after"));
      return {json: {items: url.searchParams.has("after") ? [task("retired-b", "退役剧集", {enabled:false,retired_at:retiredTask.retired_at})] : [retiredTask], next: url.searchParams.has("after") ? null : "retired-a"}};
    }
    if (url.pathname === "/api/v1/sync-tasks/retired-a" && method === "GET") return {json:retiredTask};
  }});
  await go(page,"tasks");
  await page.getByRole("button",{name:"退役历史",exact:true}).click();
  await page.getByText("退役电影",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"首次扫描",exact:true}).count(),0);
  assert.equal(await page.getByRole("button",{name:"增量",exact:true}).count(),0);
  await page.getByRole("button",{name:"下一页",exact:true}).click();
  await page.getByText("退役剧集",{exact:true}).waitFor();
  await page.getByRole("button",{name:"第一页",exact:true}).click();
  await page.getByText("退役电影",{exact:true}).click();
  await page.getByText("同步目录已退役",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"保存同步目录设置",exact:true}).count(),0);
  assert.equal(await page.getByRole("button",{name:"增量",exact:true}).count(),0);
  assert.ok(historyReads.includes("retired-a"));
  await page.screenshot({path:new URL("../../target/web-console-review/lifecycle-retired-task.png",import.meta.url).pathname,fullPage:true,animations:"disabled"});
});

test("retired rule history keeps execution access and disables editing planning and reactivation", async (t) => {
  const retiredRule={...organizerRule,config:organizerConfig,enabled:false,retired_at:"2026-12-07T00:00:00Z"};
  const page = await consolePage(t,{handle:(req) => {
    const url=new URL(req.url());
    if (url.pathname === "/api/v1/organizer/rules" && url.searchParams.get("retired") === "true") return {json:{rules:[retiredRule],next:null,write_enabled:true}};
  }});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"退役历史",exact:true}).click();
  await page.getByText("已退役",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"编辑",exact:true}).isDisabled(),true);
  assert.equal(await page.getByRole("button",{name:"预演整理计划",exact:true}).isDisabled(),true);
  assert.equal(await page.getByRole("button",{name:"退役规则",exact:true}).count(),0);
  assert.equal(await page.getByRole("button",{name:"启用规则",exact:true}).count(),0);
  assert.equal(await page.getByRole("button",{name:"执行记录",exact:true}).isEnabled(),true);
  await page.screenshot({path:new URL("../../target/web-console-review/lifecycle-retired-rule.png",import.meta.url).pathname,fullPage:true,animations:"disabled"});
});

test("explicit disposition submits the displayed revision and hash and unknown writes remain protected", async (t) => {
  const e={execution_id:"close-ui",preview_run_id:"p1",rule_id:"org1",plan_hash:organizerPlan.plan_hash,environment:"OPEN115",revision:"7",journal_hash:"a".repeat(64),status:"CANCELLED",cancel_requested:true,selected_item_ids:["i1"],failure:null,write_enabled:false,rule_active:false,steps:[{status:"VERIFIED",created_id:"90"},{status:"PENDING",created_id:null}],commands:[{kind:"CREATE_DIRECTORY",parent_id:"20",name:"ABP-123"},{kind:"MOVE_FILE",file_id:"100",directory_step:0}]};
  const posts=[];
  const page=await consolePage(t,{extra:{"/api/v1/organizer/rules":{rules:[{...organizerRule,config:organizerConfig}],write_enabled:false}},handle:(req)=>{
    const url=new URL(req.url()); const method=req.method(); const body=method === "GET" ? null : req.postDataJSON();
    if(url.pathname.endsWith("/plan")) return {json:{...organizerPlan,execution:e,cleanup_mode:"KEEP"}};
    if(url.pathname === "/api/v1/organizer/executions/close-ui/disposition" && method === "POST") {posts.push(body);e.disposition={kind:"abandon_remaining",closed_revision:8};e.revision="8";return {json:e};}
    if(url.pathname === "/api/v1/organizer/executions/close-ui") return {json:e};
  }});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"预演整理计划",exact:true}).click();
  await page.getByRole("button",{name:"查看此计划的执行",exact:true}).click();
  await page.getByRole("button",{name:"终止剩余计划",exact:true}).click();
  await page.getByRole("button",{name:"确认",exact:true}).click();
  await page.getByText("剩余计划已显式终止，占用已解除。已核验的云端效果保留，此执行不能恢复。",{exact:true}).waitFor();
  assert.deepEqual(posts,[{kind:"abandon_remaining",expected_revision:7,expected_journal_hash:"a".repeat(64)}]);
  assert.equal(await page.getByRole("button",{name:"终止剩余计划",exact:true}).count(),0);
});

test("unknown organizer review keeps explicit identity and confirms the observed hash without continuing writes", async (t) => {
  const e = {execution_id:"review-ui",preview_run_id:"p1",rule_id:"org1",plan_hash:organizerPlan.plan_hash,environment:"OPEN115",revision:"7",journal_hash:"a".repeat(64),status:"NEEDS_REVIEW",cancel_requested:false,selected_item_ids:["i1"],failure:"uncertain_write",write_enabled:false,rule_active:false,steps:[{status:"IN_FLIGHT",created_id:null},{status:"PENDING",created_id:null}],commands:[{kind:"CREATE_DIRECTORY",parent_id:"20",name:"ABP-123"},{kind:"MOVE_FILE",file_id:"100",directory_step:0}]};
  const calls=[];
  const review={version:1,execution_id:e.execution_id,revision:7,journal_hash:e.journal_hash,step:0,position:"after",directory:{id:"1234567890123456789",source:"operator"},observed_started_at:"2026-12-08T01:00:00Z",observed_finished_at:"2026-12-08T01:00:01Z"};
  const page=await consolePage(t,{viewport:{width:430,height:932},extra:{"/api/v1/organizer/rules":{rules:[{...organizerRule,config:organizerConfig}],write_enabled:false}},handle:(req)=>{
    const url=new URL(req.url());const method=req.method();
    if(url.pathname.endsWith("/plan"))return {json:{...organizerPlan,execution:e,cleanup_mode:"KEEP"}};
    if(url.pathname === "/api/v1/organizer/executions/review-ui")return {json:e};
    if(url.pathname === "/api/v1/organizer/executions/review-ui/sync")return {json:{captured:false,items:[],next_step:null}};
    if(method === "POST" && url.pathname.startsWith("/api/v1/organizer/executions/review-ui/")){
      const body=req.postDataJSON();calls.push({path:url.pathname,body});
      if(url.pathname.endsWith("/review"))return {json:{review,review_hash:"b".repeat(64)}};
      if(url.pathname.endsWith("/disposition")){e.disposition={kind:"abandon_reviewed",closed_revision:8,review};e.revision="8";return {json:e};}
    }
  }});
  await go(page,"storage/organizer");await page.getByRole("button",{name:"预演整理计划",exact:true}).click();await page.getByRole("button",{name:"查看此计划的执行",exact:true}).click();
  assert.equal(await page.getByRole("button",{name:"终止剩余计划",exact:true}).count(),0);
  await page.getByLabel("核对的目录 ID",{exact:true}).fill("1234567890123456789");
  await page.getByRole("button",{name:"只读核验未知写入",exact:true}).click();
  await page.getByText("第 1 步：当前布局与动作后效果一致",{exact:true}).waitFor();
  assert.equal(calls.length,1);
  await page.getByLabel("核对的目录 ID",{exact:true}).fill("1234567890123456788");
  assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
  await page.getByLabel("核对的目录 ID",{exact:true}).fill("1234567890123456789");
  await mkdir(new URL("../../target/web-console-review/",import.meta.url),{recursive:true});
  await page.screenshot({path:new URL("../../target/web-console-review/organizer-unknown-review.png",import.meta.url).pathname,fullPage:true,animations:"disabled"});
  await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).click();await page.getByRole("button",{name:"确认",exact:true}).click();
  await page.getByText("剩余计划已显式终止，占用已解除。已核验的云端效果保留，此执行不能恢复。",{exact:true}).waitFor();
  assert.deepEqual(calls,[{path:"/api/v1/organizer/executions/review-ui/review",body:{expected_revision:7,expected_journal_hash:"a".repeat(64),directory_id:"1234567890123456789"}},{path:"/api/v1/organizer/executions/review-ui/disposition",body:{expected_revision:7,expected_journal_hash:"a".repeat(64),directory_id:"1234567890123456789",kind:"abandon_reviewed",expected_review_hash:"b".repeat(64)}}]);
  assert.equal(await page.getByRole("button",{name:"只读核验未知写入",exact:true}).count(),0);
  assert.equal(await page.getByText("规则已停用或退役，不能继续写入；原执行与占用仍保留。",{exact:true}).count(),0);
  assert.equal(await page.getByRole("button",{name:"核对并继续",exact:true}).count(),0);
  await page.getByText("已派发，待核对",{exact:false}).waitFor();
});


test("unknown file location review clears old modes, preserves cancellation and requires fresh confirmation after failure", async (t) => {
  for (const kind of ["MOVE_FILE", "RENAME_FILE"]) {
    const e = {execution_id:"review-location",preview_run_id:"p1",rule_id:"org1",plan_hash:organizerPlan.plan_hash,environment:"OPEN115",revision:"7",journal_hash:"a".repeat(64),status:"NEEDS_REVIEW",cancel_requested:true,selected_item_ids:["i1"],failure:"uncertain_write",write_enabled:false,rule_active:false,steps:[{status:"VERIFIED",created_id:"900"},{status:"IN_FLIGHT",created_id:null},{status:"PENDING",created_id:null}],commands:[{kind:"CREATE_DIRECTORY",parent_id:"20",name:"ABP-123"},{kind,file_id:"100",directory_step:0,name:"ABP-123.mp4"}]};
    const calls=[]; let fail=true;
    const current={version:2,execution_id:e.execution_id,revision:7,journal_hash:e.journal_hash,step:1,position:"current_location",directory:null,location:{parent_id:"1234567890123456789",name:"管理员保留的原文件.mp4"},observed_started_at:"2026-12-10T01:00:00Z",observed_finished_at:"2026-12-10T01:00:01Z"};
    const page=await consolePage(t,{viewport:{width:390,height:844},extra:{"/api/v1/organizer/rules":{rules:[{...organizerRule,config:organizerConfig}],write_enabled:false}},handle:req=>{
      const path=new URL(req.url()).pathname;
      if(path === "/api/v1/organizer/executions/review-location")return {json:e};
      if(path.endsWith("/sync"))return {json:{captured:false,items:[],next_step:null}};
      if(req.method() === "POST" && path.startsWith("/api/v1/organizer/executions/review-location/")) {
        const body=req.postDataJSON(); calls.push({path,body});
        if(path.endsWith("/review"))return {json:{review:body.mode === "current_location"?current:{...current,version:1,position:"before",location:null},review_hash:(body.mode === "current_location"?"c":"b").repeat(64)}};
        if(path.endsWith("/disposition")) {
          if(fail){fail=false;return {status:409,json:{error:{code:"organizer_review_changed",message:"布局已变化，请重新核验"}}};}
          e.disposition={kind:"abandon_reviewed",closed_revision:8,review:current};e.revision="8";return {json:e};
        }
      }
    }});
    await go(page,"storage/organizer?execution_id=review-location");
    const select=page.getByLabel("未知写入核验范围",{exact:true});
    await page.getByRole("button",{name:"只读核验未知写入",exact:true}).click();
    await page.getByText("第 2 步：当前布局与动作前一致",{exact:true}).waitFor();
    await select.selectOption("current_location");
    assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
    await select.selectOption("planned_layout");
    assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
    await select.selectOption("current_location");
    await page.getByRole("button",{name:"只读核验未知写入",exact:true}).click();
    await page.getByText("第 2 步：原文件身份和内容一致，接受当前位置",{exact:true}).waitFor();
    await page.getByText("当前父目录 ID：1234567890123456789 · 文件名：管理员保留的原文件.mp4",{exact:true}).waitFor();
    assert.equal(await page.getByText("第 2 步：当前布局与动作后效果一致",{exact:true}).count(),0);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth > innerWidth),false);
    await mkdir(new URL("../../target/web-console-review/",import.meta.url),{recursive:true});
    await page.screenshot({path:new URL(`../../target/web-console-review/organizer-current-${kind}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
    await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).click();
    await page.getByRole("dialog").getByRole("button",{name:"取消",exact:true}).click();
    assert.equal(calls.length,2);
    await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).click();
    await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
    await page.getByRole("alert").filter({hasText:"布局已变化，请重新核验"}).waitFor();
    assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
    await page.getByRole("button",{name:"只读核验未知写入",exact:true}).click();
    await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).click();
    await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
    await page.getByText("剩余计划已显式终止，占用已解除。已核验的云端效果保留，此执行不能恢复。",{exact:true}).waitFor();
    assert.equal(await page.getByRole("button",{name:"只读核验未知写入",exact:true}).count(),0);
    assert.deepEqual(calls.map(c=>c.body.mode),[undefined,"current_location","current_location","current_location","current_location"]);
    assert.equal(calls[2].body.expected_review_hash,"c".repeat(64));
    assert.equal(calls[4].body.expected_review_hash,"c".repeat(64));
    assert.equal(calls.filter(c=>!c.path.endsWith("/review")&&!c.path.endsWith("/disposition")).length,0);
  }
});

test("unknown directory reviews clear old modes, preserve cancellation and require fresh confirmation after failure", async (t) => {
  for (const mode of ["current_directory","current_directory_location","current_directory_contents"]) {
  for (const receipt of [false,true]) {
    const e = {execution_id:"review-directory",preview_run_id:"p1",rule_id:"org1",plan_hash:organizerPlan.plan_hash,environment:"OPEN115",revision:"7",journal_hash:"a".repeat(64),status:"NEEDS_REVIEW",cancel_requested:true,selected_item_ids:["i1"],failure:"uncertain_write",write_enabled:false,rule_active:false,steps:[{status:"IN_FLIGHT",created_id:receipt?"1234567890123456789":null},{status:"PENDING",created_id:null}],commands:[{kind:"CREATE_DIRECTORY",parent_id:"20",name:"ABP-123"},{kind:"MOVE_FILE",file_id:"100",directory_step:0}]};
    const calls=[]; let fail=true;
    const contents=mode === "current_directory_contents";
    const current={version:contents?5:mode === "current_directory"?3:4,execution_id:e.execution_id,revision:7,journal_hash:e.journal_hash,step:0,position:mode,directory:{id:"1234567890123456789",source:receipt?"receipt":"operator"},location:{parent_id:contents?"20":"1234567890123456789",name:contents?"ABP-123":"管理员保留的目录"},...(contents?{files:[{id:"100",name:"ABP-123.mp4",size_bytes:"9007199254740993",sha1:"a".repeat(40),mtime:"2026-12-10T01:00:00Z"}]}:{}),observed_started_at:"2026-12-10T01:00:00Z",observed_finished_at:"2026-12-10T01:00:01Z"};
    const page=await consolePage(t,{viewport:{width:390,height:844},extra:{"/api/v1/organizer/rules":{rules:[{...organizerRule,config:organizerConfig}],write_enabled:false}},handle:req=>{
      const path=new URL(req.url()).pathname;
      if(path === "/api/v1/organizer/executions/review-directory")return {json:e};
      if(path.endsWith("/sync"))return {json:{captured:false,items:[],next_step:null}};
      if(req.method() === "POST" && path.startsWith("/api/v1/organizer/executions/review-directory/")) {
        const body=req.postDataJSON(); calls.push({path,body});
        if(path.endsWith("/review"))return {json:{review:body.mode === mode?current:{...current,version:1,position:"before",location:null,files:undefined},review_hash:(body.mode === mode?"c":"b").repeat(64)}};
        if(path.endsWith("/disposition")) {
          if(fail){fail=false;return {status:409,json:{error:{code:"organizer_review_changed",message:"布局已变化，请重新核验"}}};}
          e.disposition={kind:"abandon_reviewed",closed_revision:8,review:current};e.revision="8";return {json:e};
        }
      }
    }});
    await go(page,"storage/organizer?execution_id=review-directory");
    const select=page.getByLabel("未知写入核验范围",{exact:true});
    await page.getByRole("button",{name:"只读核验未知写入",exact:true}).click();
    await page.getByText("第 1 步：当前布局与动作前一致",{exact:true}).waitFor();
    await select.selectOption(mode);
    assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
    await select.selectOption("planned_layout");
    assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
    await select.selectOption(mode);
    const identity=page.getByLabel("核对的目录 ID",{exact:true});
    if (!receipt) {
      assert.equal(await page.getByRole("button",{name:"只读核验未知写入",exact:true}).isEnabled(),false);
      await identity.fill("0123");
      assert.equal(await page.getByRole("button",{name:"只读核验未知写入",exact:true}).isEnabled(),false);
      await identity.fill("1234567890123456789");
    } else assert.equal(await identity.count(),0);
    await page.getByRole("button",{name:"只读核验未知写入",exact:true}).click();
    await page.getByText(contents ? "第 1 步：目录位置与原命令一致，接受原计划文件的有限非空内容" : mode === "current_directory" ? "第 1 步：目录身份与原父目录一致，接受当前名称" : "第 1 步：空目录身份与其余对象一致，接受受检范围内的当前位置",{exact:true}).waitFor();
    const locationText=`当前父目录 ID：${current.location.parent_id} · 目录名：${current.location.name}`;
    await page.getByText(locationText,{exact:true}).waitFor();
    if (contents) {
      await page.getByText("已核验目录内 1 个原计划文件：",{exact:true}).waitFor();
      await page.getByLabel("核验的目录文件",{exact:true}).getByText(/ABP-123\.mp4 · ID：100 · 9007199254740993 字节/).waitFor();
    }
    assert.equal(await page.getByText("第 1 步：当前布局与动作后效果一致",{exact:true}).count(),0);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth > innerWidth),false);
    await mkdir(new URL("../../target/web-console-review/",import.meta.url),{recursive:true});
    await page.screenshot({path:new URL(`../../target/web-console-review/organizer-directory-${mode}-${receipt}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
    await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).click();
    await page.getByRole("dialog").getByRole("button",{name:"取消",exact:true}).click();
    assert.equal(calls.length,2);
    await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).click();
    await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
    await page.getByRole("alert").filter({hasText:"布局已变化，请重新核验"}).waitFor();
    assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
    await page.getByRole("button",{name:"只读核验未知写入",exact:true}).click();
    await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).click();
    await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
    await page.getByText("剩余计划已显式终止，占用已解除。已核验的云端效果保留，此执行不能恢复。",{exact:true}).waitFor();
    assert.equal(await page.getByRole("button",{name:"只读核验未知写入",exact:true}).count(),0);
    assert.deepEqual(calls.map(c=>c.body.mode),[undefined,mode,mode,mode,mode]);
    assert.equal(calls[2].body.expected_review_hash,"c".repeat(64));
    assert.equal(calls[4].body.expected_review_hash,"c".repeat(64));
    for (const call of calls.slice(1)) assert.equal(call.body.directory_id,receipt?undefined:"1234567890123456789");
    await page.reload();
    await page.getByText(locationText,{exact:true}).waitFor();
    assert.equal(await page.getByRole("button",{name:"只读核验未知写入",exact:true}).count(),0);
    assert.equal(calls.filter(c=>!c.path.endsWith("/review")&&!c.path.endsWith("/disposition")).length,0);
  }
  }
});

test("resource limits preserve decimals and drafts, publish versions and show bounded capacity on mobile", async (t) => {
  let policy = policySettings();
  policy.effect.proxies = [{ node_id: "edge-a", applied: false }, { node_id: "edge-b", applied: true }];
  const writes = [];
  const resets = [];
  const page = await consolePage(t, { viewport: { width: 390, height: 844 }, handle: req => {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/settings/policies/resources" && req.method() === "PUT") {
      const body = req.postDataJSON(); writes.push(body);
      policy.resources = { source: "database", version: "resource-version-1", value: body.value };
      return { json: policy };
    }
    if (path === "/api/v1/settings/policies/resources" && req.method() === "DELETE") {
      resets.push(req.postDataJSON());
      policy = policySettings();
      return { json: policy };
    }
    if (path === "/api/v1/settings/policies") return { json: policy };
  } });
  await go(page, "settings/resources");
  await page.getByText("本机策略已生效", { exact: true }).waitFor();
  await page.getByText("edge-a 待确认").waitFor();
  assert.equal(await page.getByText("edge-b 已同步").isVisible(), false);
  const revision = page.getByText(/^修订 r/);
  assert.equal(await revision.isVisible(), false);
  await page.getByText("同步详情", { exact: true }).click();
  await revision.waitFor();
  await page.getByText("edge-b 已同步").waitFor();
  await page.getByText("同步详情", { exact: true }).click();
  await page.locator("summary").filter({ hasText: "调整限流与并发" }).click();
  assert.equal(await page.getByRole("spinbutton").count(), 2);
  const rates = page.getByText("各类网盘请求频率", { exact: true });
  await rates.click();
  const rate = page.getByRole("spinbutton", { name: "扫码、授权轮询、凭据刷新（次/秒）" });
  await rate.fill(""); assert.equal(await rate.inputValue(), "");
  await rates.click();
  await page.getByRole("button", { name: "保存限流与容量", exact: true }).click();
  await rate.waitFor();
  assert.equal(writes.length, 0);
  await rate.fill("0.25");
  await page.getByText("整理队列与等待时间", { exact: true }).click();
  await page.getByRole("spinbutton", { name: "整理等待队列上限" }).fill("0");
  await page.getByRole("button", { name: "保存限流与容量", exact: true }).click();
  await page.getByText("网盘限流与后台容量已保存", { exact: true }).waitFor();
  assert.equal(writes.length, 1);
  assert.equal(writes[0].expected_version, null);
  assert.equal(writes[0].value.auth_qps, 0.25);
  assert.equal(writes[0].value.organizer_waiting, 0);
  assert.equal(writes[0].value.playback_reserve, 0.35);
  await page.getByText("未结束整理记录：3 / 32", { exact: false }).waitFor();
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  await page.screenshot({ path: new URL("../../target/web-console-review/resources.png", import.meta.url).pathname, fullPage: true, animations: "disabled" });
  await rate.fill("0.5");
  await page.getByRole("button", { name: "保存限流与容量", exact: true }).click();
  await page.getByRole("button", { name: "保存限流与容量", exact: true }).isDisabled();
  assert.equal(writes[1].expected_version, "resource-version-1");
  await page.getByRole("button", { name: "恢复启动配置", exact: true }).click();
  let dialog = page.getByRole("dialog", { name: "确认操作" });
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  assert.equal(resets.length, 0);
  await page.getByRole("button", { name: "恢复启动配置", exact: true }).click();
  dialog = page.getByRole("dialog", { name: "确认操作" });
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("已恢复启动配置", { exact: true }).waitFor();
  assert.deepEqual(resets, [{ expected_version: "resource-version-1" }]);
  assert.equal(await rate.inputValue(), "2");
});


test("manual requests survive lost acknowledgements and show waiting, cancellation and results", async (t) => {
  const request = { request_id: "018f1c72-0000-7000-8000-000000000099", run_id: "018f1c72-0000-7000-8000-000000000099", task_id: "a", path: "", directory_id: "9007199254740993", source: "manual", scope: "subtree", actions: "upsert", manual: {mode:"FULL",force:false}, state: "waiting", issue: "busy", cancel_requested: false };
  const sent = [];
  let run = null;
  let reads = 0;
  const endpoint = `/api/v1/sync-tasks/a/library-requests/${request.request_id}`;
  const page = await consolePage(t, { viewport: { width: 390, height: 844 }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/sync-tasks/a/run") {
      sent.push(req.postDataJSON());
      if (sent.length === 1) return { status: 503, json: {error:{message:"acknowledgement lost"}} };
      return {status:202,json:request};
    }
    if (path === "/api/v1/sync-tasks/a/library-requests") return {json:{items:sent.length?[request]:[],next_cursor:null}};
    if (path === endpoint) { reads++; return {json:{request,run}}; }
    if (path === endpoint + "/cancel") { request.cancel_requested = true; return {status:202,json:request}; }
  }});
  await page.addInitScript(() => Object.defineProperty(crypto, "randomUUID", { value: undefined }));
  await page.reload();
  await go(page,"tasks/a/sync");
  await page.getByLabel("相对目录路径",{exact:true}).fill("/");
  await page.getByRole("button",{name:"扫描所选目录"}).click();
  await page.getByRole("alert").filter({hasText:"acknowledgement lost"}).waitFor();
  await page.reload();
  await page.getByLabel("相对目录路径",{exact:true}).fill("/");
  await page.getByRole("button",{name:"扫描所选目录"}).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByText("等待执行",{exact:true}).waitFor();
  assert.equal(sent[0].idempotency_key,sent[1].idempotency_key);
  await dialog.getByText("任务被其他工作占用，释放后继续",{exact:true}).waitFor();
  await dialog.getByText("技术详情",{exact:true}).click();
  await dialog.getByText("9007199254740993",{exact:true}).waitFor();
  assert.equal(await dialog.getByLabel("同步运行详情").count(),0);
  await page.reload();
  await dialog.getByText("等待执行",{exact:true}).waitFor();
  await dialog.getByRole("button",{name:"取消请求",exact:true}).click();
  await dialog.getByText("正在取消",{exact:true}).waitFor();
  assert.equal(await dialog.getByRole("button",{name:"取消请求",exact:true}).isDisabled(),true);
  request.state = "cancelled"; request.issue = null;
  await page.evaluate(() => dispatchEvent(new Event("vane:refresh")));
  await dialog.getByText("已取消",{exact:true}).waitFor();
  assert.equal(await dialog.getByRole("button",{name:"取消请求",exact:true}).count(),0);
  request.cancel_requested = false; request.state = "needs_review"; request.issue = "incomplete";
  run = {id:request.run_id,task_id:"a",mode:"FULL",status:"COMPLETED",request_owned:true,scope_path:"",run_seq:1,failed_dirs:0,stats:{created:2,conflicts_create:1},started_at:"2026-12-08T01:00:00Z",finished_at:"2026-12-08T01:00:01Z",error_summary:null};
  await page.evaluate(() => dispatchEvent(new Event("vane:refresh")));
  await dialog.getByText("需要核对",{exact:true}).waitFor();
  await dialog.getByLabel("同步运行详情").waitFor();
  await dialog.getByRole("button",{name:"关闭",exact:true}).click();
  await page.clock.install();
  for (let i = 0; i < 5 && await page.getByRole("button",{name:"已暂停",exact:true}).count() === 0; i++) {
    await page.getByTitle(/点击切换自动刷新间隔/).click();
  }
  await page.getByRole("button",{name:"已暂停",exact:true}).waitFor();
  await page.getByRole("button",{name:"查看请求",exact:true}).click();
  await dialog.getByLabel("同步运行详情").waitFor();
  const pausedReads = reads;
  await page.clock.runFor(30_000);
  assert.equal(reads, pausedReads, "global pause stops request detail polling");
  await Promise.all([
    page.waitForResponse(response => new URL(response.url()).pathname === endpoint),
    page.evaluate(() => dispatchEvent(new Event("vane:refresh"))),
  ]);
  assert.ok(reads > pausedReads, "manual refresh remains available");
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  await page.screenshot({path:new URL("../../target/web-console-review/manual-request.png",import.meta.url).pathname,fullPage:true,animations:"disabled"});
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  assert.deepEqual(await page.evaluate(() => Object.keys(sessionStorage)),[]);
});

test("cron requests display their independent source and use durable cancellation", async (t) => {
  const request = {request_id:"018f1c72-0000-7000-8000-000000000098",run_id:"018f1c72-0000-7000-8000-000000000098",task_id:"a",path:"",directory_id:"0",source:"cron",scope:"subtree",actions:"upsert",manual:null,cron:{generation:"018f1c72-0000-7000-8000-000000000097",expression:"0 */30 * * * *",due_at:1800000000},state:"waiting",issue:"rate_limited",cancel_requested:false};
  let cancelled = 0;
  const endpoint = `/api/v1/sync-tasks/a/library-requests/${request.request_id}`;
  const page = await consolePage(t,{viewport:{width:390,height:844},handle(req) {
    const path = new URL(req.url()).pathname;
    if(path === "/api/v1/sync-tasks/a/library-requests") return {json:{items:[request],next_cursor:null}};
    if(path === endpoint) return {json:{request,run:null}};
    if(path === endpoint+"/cancel") { cancelled++; request.cancel_requested=true; return {status:202,json:request}; }
  }});
  await go(page,"tasks/a/sync");
  await page.getByText("增量定时 · 增量扫描 · /",{exact:true}).waitFor();
  await page.getByRole("button",{name:"查看请求",exact:true}).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByText("增量定时",{exact:true}).waitFor();
  assert.equal(await dialog.getByLabel("同步运行详情").count(),0);
  await dialog.getByRole("button",{name:"取消请求",exact:true}).click();
  await dialog.getByText("正在取消",{exact:true}).waitFor();
  assert.equal(cancelled,1);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
});

test("event batch requests show precise selection and keep cancellation durable", async (t) => {
  const request = {request_id:"018f1c72-0000-7000-8000-000000000096",run_id:"018f1c72-0000-7000-8000-000000000096",task_id:"a",path:"",directory_id:"0",source:"event_batch",scope:"selection",actions:"upsert",manual:null,events:{source_generation:2,members:[{job_id:"job-a",generation:1,file_id:"9223372036854775800",directory_id:"9223372036854775801",recursive:true,requires_review:false,known:true},{job_id:"job-b",generation:3,file_id:"103",directory_id:"0",recursive:false,requires_review:true,known:true}]},state:"waiting",issue:"capacity",cancel_requested:false};
  let cancelled = 0;
  const endpoint = `/api/v1/sync-tasks/a/library-requests/${request.request_id}`;
  const page = await consolePage(t,{viewport:{width:390,height:844},handle(req) {
    const path = new URL(req.url()).pathname;
    if(path === "/api/v1/sync-tasks/a/library-requests") return {json:{items:[request],next_cursor:null}};
    if(path === endpoint) return {json:{request,run:null}};
    if(path === endpoint+"/cancel") { cancelled++; request.cancel_requested=true; return {status:202,json:request}; }
  }});
  await go(page,"tasks/a/sync");
  await page.getByText("事件批次 · 2 条定点提示 · /",{exact:true}).waitFor();
  await page.getByRole("button",{name:"查看请求",exact:true}).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByText("文件 ID 9223372036854775800 → 目录 ID 9223372036854775801 · 子树",{exact:true}).waitFor();
  await dialog.getByText("文件 ID 103 → 目录 ID 0 · 单层 · 位置不确定，需核对",{exact:true}).waitFor();
  await dialog.getByRole("button",{name:"取消请求",exact:true}).click();
  await dialog.getByText("正在取消",{exact:true}).waitFor();
  assert.equal(cancelled,1);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
});

test("webhook requests reuse a saved key, omit admin credentials and open durable request details", async (t) => {
  const request = {request_id:"018f1c72-0000-7000-8000-000000000095",run_id:"018f1c72-0000-7000-8000-000000000095",task_id:"a",path:"Movie",directory_id:"9223372036854775800",source:"webhook",scope:"subtree",actions:"upsert",manual:null,state:"waiting",issue:"busy",cancel_requested:false};
  const sent = [];
  let legacy = 0;
  const endpoint = `/api/v1/sync-tasks/a/library-requests/${request.request_id}`;
  const page = await consolePage(t,{viewport:{width:390,height:844},handle(req) {
    const path = new URL(req.url()).pathname;
    if(path === "/api/v1/sync/trigger-path") { legacy++; return {status:410,json:{error:{code:"webhook_retired"}}}; }
    if(path === "/api/v1/library/requests") {
      sent.push({body:req.postDataJSON(),headers:req.headers()});
      if(sent.length===1) return {status:503,json:{error:{message:"receipt unavailable"}}};
      return {status:202,json:request};
    }
    if(path === "/api/v1/sync-tasks/a/library-requests") return {json:{items:[request],next_cursor:null}};
    if(path === endpoint) return {json:{request,run:null}};
  }});
  await go(page,"settings/webhook");
  assert.equal(await page.getByLabel("目标任务（可选）").count(),0);
  await page.getByLabel("幂等键").fill("saved-before-submit");
  await page.getByLabel("远端目录路径").fill("Movie");
  await page.getByLabel("任务专用调用凭据").fill("scoped-test-token");
  await page.getByRole("button",{name:"提交目录入库请求"}).click();
  await page.getByRole("alert").filter({hasText:"receipt unavailable"}).waitFor();
  assert.equal(await page.getByLabel("幂等键").inputValue(),"saved-before-submit");
  assert.equal(await page.getByLabel("远端目录路径").inputValue(),"Movie");
  assert.equal(await page.getByLabel("任务专用调用凭据").inputValue(),"");
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
  await mkdir(new URL("../../target/web-console-review/",import.meta.url),{recursive:true});
  await page.screenshot({path:new URL("../../target/web-console-review/webhook-request.png",import.meta.url).pathname,fullPage:true,animations:"disabled"});
  await page.getByLabel("任务专用调用凭据").fill("scoped-test-token");
  await page.getByRole("button",{name:"提交目录入库请求"}).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByText("等待执行",{exact:true}).waitFor();
  assert.equal(await dialog.getByLabel("同步运行详情").count(),0);
  assert.equal(sent.length,2);
  assert.deepEqual(sent.map(x=>x.body),[{path:"Movie"},{path:"Movie"}]);
  assert.deepEqual(sent.map(x=>x.headers["idempotency-key"]),["saved-before-submit","saved-before-submit"]);
  for(const {headers} of sent) {
    assert.equal(headers.authorization,"Bearer scoped-test-token");
    assert.equal(headers.cookie,undefined);
    assert.equal(headers["x-vane-csrf"],undefined);
  }
  assert.equal(legacy,0);
  assert.equal(await page.getByLabel("管理员令牌").count(),0);
  assert.equal(await page.evaluate(()=>[...Object.values(sessionStorage),...Object.values(localStorage)].some(x=>x.includes("scoped-test-token"))),false);
});

test("exact target retries retain their key after a lost acknowledgement and reload", async (t) => {
  const old = {request_id:"retry-old",run_id:"retry-old",task_id:"a",path:"Movie",directory_id:"9007199254740993",source:"manual",scope:"subtree",actions:"upsert",manual:{mode:"FULL",force:false},state:"cancelled",issue:null,cancel_requested:true,retry_supported:true};
  const next = {...old,request_id:"retry-new",run_id:"retry-new",state:"waiting",issue:"busy",cancel_requested:false};
  const base="/api/v1/sync-tasks/a/library-requests";
  const sent=[];
  const page=await consolePage(t,{viewport:{width:390,height:844},handle(req){
    const path=new URL(req.url()).pathname;
    if(path===base)return {json:{items:[old],next_cursor:null}};
    if(path===`${base}/retry-old`)return {json:{request:old,run:null,retry_of:null}};
    if(path===`${base}/retry-new`)return {json:{request:next,run:null,retry_of:old.request_id}};
    if(path===`${base}/retry-old/retry`){sent.push(req.postDataJSON());return sent.length===1?{status:503,json:{error:{message:"retry acknowledgement lost"}}}:{status:202,json:next};}
  }});
  await go(page,"tasks/a/sync?request_id=retry-old");
  const dialog=page.getByRole("dialog");
  await dialog.getByRole("button",{name:"按原目标重试",exact:true}).click();
  await page.getByRole("alert").filter({hasText:"retry acknowledgement lost"}).waitFor();
  await page.reload();
  await dialog.getByText(/取消仅停止后续工作/).waitFor();
  await dialog.getByRole("button",{name:"按原目标重试",exact:true}).click();
  await dialog.getByText("等待执行",{exact:true}).waitFor();
  assert.equal(sent.length,2);assert.deepEqual(sent[0],sent[1]);assert.deepEqual(Object.keys(sent[0]),["key"]);
  await dialog.getByRole("link",{name:"retry-old",exact:true}).waitFor();
  await page.reload();await dialog.getByText("技术详情",{exact:true}).click();
  await dialog.getByText("9007199254740993",{exact:true}).waitFor();
  assert.equal(await page.evaluate(()=>location.hash),"#/tasks/a/sync?request_id=retry-new");
  assert.deepEqual(await page.evaluate(()=>Object.keys(sessionStorage)),[]);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
  await mkdir(new URL("../../target/web-console-review/",import.meta.url),{recursive:true});
  await page.screenshot({path:new URL("../../target/web-console-review/library-retry-mobile.png",import.meta.url).pathname,fullPage:true,animations:"disabled"});
});

test("request pagination returns to prior pages and resets when switching tasks",async(t)=>{
  const calls=[];
  const entry=(task,id)=>({request_id:id,run_id:id,task_id:task,path:id,directory_id:"10",source:"manual",scope:"subtree",actions:"upsert",manual:{mode:"FULL",force:false},state:"succeeded",issue:null,cancel_requested:false});
  let release;
  const late=new Promise(resolve=>{release=resolve;});
  let delay=false;
  const page=await consolePage(t,{viewport:{width:390,height:844},async handle(req){
    const url=new URL(req.url());const match=url.pathname.match(/^\/api\/v1\/sync-tasks\/(a|b)\/library-requests$/);
    if(!match)return;
    const task=match[1],after=url.searchParams.get("after");calls.push({task,after});
    if(delay&&task==="a"&&after)await late;
    return {json:{items:[entry(task,task+(after?"-older":"-latest"))],next_cursor:after?null:"older-cursor"}};
  }});
  await go(page,"tasks/a/sync");
  await page.getByText("手动 · 递归扫描 · a-latest",{exact:true}).waitFor();
  await page.getByRole("button",{name:"更早请求",exact:true}).click();
  await page.getByText("手动 · 递归扫描 · a-older",{exact:true}).waitFor();
  await page.getByRole("button",{name:"上一页请求",exact:true}).click();
  await page.getByText("手动 · 递归扫描 · a-latest",{exact:true}).waitFor();
  delay=true;
  const started=page.waitForRequest(req=>new URL(req.url()).searchParams.get("after")==="older-cursor");
  await page.getByRole("button",{name:"更早请求",exact:true}).click();await started;
  await go(page,"tasks/b/sync");
  await page.getByText("手动 · 递归扫描 · b-latest",{exact:true}).waitFor();release();
  await page.getByText("第 1 页",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"上一页请求",exact:true}).isDisabled(),true);
  assert.equal(await page.getByText("手动 · 递归扫描 · a-older",{exact:true}).count(),0);
  assert.ok(calls.filter(c=>c.task==="b").every(c=>c.after===null));
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
});

test("review actions keep effects and claims visible and never retry before cancellation settles",async(t)=>{
  const request={request_id:"review",run_id:"review",task_id:"a",path:"Movie",directory_id:"10",source:"manual",scope:"subtree",actions:"upsert",manual:{mode:"FULL",force:false},state:"needs_review",issue:"incomplete",cancel_requested:false,retry_supported:true};
  const endpoint="/api/v1/sync-tasks/a/library-requests/review";
  const page=await consolePage(t,{viewport:{width:390,height:844},handle(req){const path=new URL(req.url()).pathname;
    if(path===endpoint)return {json:{request,run:null}};
    if(path===endpoint+"/cancel"){request.cancel_requested=true;return {status:202,json:request};}
  }});
  await go(page,"tasks/a/sync?request_id=review");const dialog=page.getByRole("dialog");
  await dialog.getByText(/不会自动更换目标或重试/).waitFor();
  assert.equal(await dialog.getByRole("button",{name:"按原目标重试",exact:true}).count(),0);
  await dialog.getByRole("button",{name:"取消请求",exact:true}).click();
  await dialog.getByText("等待执行器释放后结算，结算前不能创建重试。",{exact:true}).waitFor();
  assert.equal(await dialog.getByRole("button",{name:"按原目标重试",exact:true}).count(),0);
  request.state="cancelled";await page.evaluate(()=>dispatchEvent(new Event("vane:refresh")));
  await dialog.getByRole("button",{name:"按原目标重试",exact:true}).waitFor();
  request.source="event_batch";request.retry_supported=false;
  await page.evaluate(()=>dispatchEvent(new Event("vane:refresh")));
  await dialog.getByRole("link",{name:"事件队列",exact:true}).waitFor();
  assert.equal(await dialog.getByRole("button",{name:"按原目标重试",exact:true}).count(),0);
  request.source="organizer";await page.evaluate(()=>dispatchEvent(new Event("vane:refresh")));
  await dialog.getByRole("link",{name:"整理归档",exact:true}).waitFor();
  await dialog.getByText(/取消入库请求不会解除整理的持久占用/).waitFor();
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
});

test("local intent recovery shows allowed actions, cancels without submitting and requires a new review after conflict", async (t) => {
  const epoch = "018f1c72-0000-7000-8000-000000000001";
  const id = "018f1c72-0000-7000-8000-000000000002";
  const file = { id, task_id: "a", remote_rel_path: "Movie.mkv", status: "MOVING" };
  let settled = false, checks = 0;
  const submissions = [], admissions = [];
  const page = await consolePage(t, { viewport: { width: 390, height: 844 }, extra: { "/api/v1/overview": { recovery: { epoch, held: true } } }, handle(req) {
    const url = new URL(req.url());
    if (url.pathname === "/api/v1/recovery/review") return { json: { epoch, ready: false, evidence_hash: null, blockers: { local_intents: settled ? 0 : 1, credential_journal: 1 }, issues: [] } };
    if (url.pathname === "/api/v1/media-files") {
      assert.equal(url.searchParams.get("status"), "WRITING,MOVING");
      return { json: { items: settled ? [] : [file], next: null } };
    }
    if (url.pathname === `/api/v1/recovery/files/${id}/review`) {
      checks++;
      return { json: { review: { epoch, file_id: id, source_path: "Movie.strm", target_path: "Target.strm", source: { state: "foreign" }, target: { state: "owned" } }, evidence_hash: String(checks).repeat(64), actions: ["retain_target"] } };
    }
    if (url.pathname === `/api/v1/recovery/files/${id}/disposition`) {
      submissions.push(req.postDataJSON());
      if (submissions.length === 1) return { status: 409, json: { error: { message: "本地意向已变化，请重新核验" } } };
      settled = true;
      return { json: { disposition: {} } };
    }
    if (url.pathname === "/api/v1/recovery/admit") { admissions.push(req.postDataJSON()); return { status: 409 }; }
  } });
  await go(page, "overview");
  await page.getByRole("button", { name: "核验恢复状态", exact: true }).click();
  const check = page.getByRole("button", { name: "核验本地意向 Movie.mkv", exact: true });
  await check.click();
  const action = page.getByRole("button", { name: "保留目标路径登记", exact: true });
  await action.waitFor();
  assert.equal(await page.getByRole("button", { name: "保留原路径登记", exact: true }).count(), 0);
  assert.equal(await page.getByRole("button", { name: "放弃未决登记并保留现存文件", exact: true }).count(), 0);
  await action.click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  assert.equal(submissions.length, 0);
  await action.click();
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await page.getByRole("alert").filter({ hasText: "本地意向已变化，请重新核验" }).waitFor();
  assert.equal(await action.count(), 0, "old evidence cannot be reused from the UI");
  await check.click();
  await action.click();
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("本地意向已处置，请重新核验整体恢复状态", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "确认开放后台写入", exact: true }).count(), 0);
  await page.getByRole("button", { name: "核验恢复状态", exact: true }).click();
  await page.getByText("待核对的凭据恢复记录：1", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "确认开放后台写入", exact: true }).count(), 0);
  assert.equal(admissions.length, 0);
  assert.deepEqual(submissions.map(x => ({ ...x, evidence_hash: undefined })), [1, 2].map(() => ({ epoch, evidence_hash: undefined, action: "retain_target", acknowledge_current_state: true })));
  assert.deepEqual(submissions.map(x => x.evidence_hash), ["1".repeat(64), "2".repeat(64)]);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
});

test("credential recovery reviews account logs without consuming or opening them", async (t) => {
  const epoch = "018f1c72-0000-7000-8000-000000000001";
  const account = "018f1c72-0000-7000-8000-000000000002";
  let checks = 0;
  const admissions = [];
  const page = await consolePage(t, { viewport: { width: 390, height: 844 }, extra: { "/api/v1/overview": { recovery: { epoch, held: true } } }, handle(req) {
    const url = new URL(req.url());
    if (url.pathname === "/api/v1/recovery/review") return { json: { epoch, ready: false, evidence_hash: null, blockers: { credential_journal: 1 }, issues: [] } };
    if (url.pathname === "/api/v1/recovery/credentials") return { json: { epoch, accounts: [account], records: [{ account_id: account, pending: true, preparation_id: null, completion_id: null, source_count: 0, attempt_count: 0 }] } };
    if (url.pathname === `/api/v1/recovery/credentials/${account}/review`) {
      checks++;
      if (checks === 1) return { status: 409, json: { error: { message: "current same-identity reauthorization is required" } } };
      return { json: { review: { epoch, account_id: account, authorization_evidence: { user_id: "90071992547409931234", token_version: "2" }, observation: { sources: [{ name: `${account}.pending`, expected_version: "9007199254740993", object: { size: "512" } }] } }, evidence_hash: "a".repeat(64) } };
    }
    if (url.pathname === "/api/v1/recovery/admit") { admissions.push(req.postDataJSON()); return { status: 409 }; }
  } });
  await go(page, "overview");
  await page.getByRole("button", { name: "核验恢复状态", exact: true }).click();
  const check = page.getByRole("button", { name: `核验凭据日志 ${account}`, exact: true });
  await check.click();
  await page.getByRole("alert").filter({ hasText: "current same-identity reauthorization is required" }).waitFor();
  assert.equal(await page.getByRole("link", { name: "查看账号并重新授权", exact: true }).getAttribute("href"), "#/storage/sources");
  await check.click();
  await page.getByText("当前身份：90071992547409931234；本次授权版本：2", { exact: true }).waitFor();
  await page.getByText(new RegExp("原输入版本：9007199254740993")).waitFor();
  await page.getByText("只读核验已完成。原日志仍保留并阻断开放，请保持恢复保护。", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "确认开放后台写入", exact: true }).count(), 0);
  assert.equal(admissions.length, 0);
  await page.getByRole("button", { name: "刷新凭据恢复记录", exact: true }).click();
  await page.getByText("凭据恢复记录已刷新", { exact: true }).waitFor();
  assert.equal(await page.getByText("当前身份：90071992547409931234；本次授权版本：2", { exact: true }).count(), 0);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
});

test("credential management confirms each phase and resumes a lost completion while whole review conflicts", async (t) => {
  const epoch = "018f1c72-0000-7000-8000-000000000001";
  const account = "018f1c72-0000-7000-8000-000000000002";
  const preparation = "018f1c72-0000-7000-8000-000000000003";
  const completion = "018f1c72-0000-7000-8000-000000000004";
  const attempt = "018f1c72-0000-7000-8000-000000000005";
  let stage = "active", checks = 0;
  const submissions = [], admissions = [];
  const identity = { epoch, account_id: account, authorization_evidence: { user_id: "90071992547409931234", token_version: "2" } };
  const base = `/api/v1/recovery/credentials/${account}/`;
  const page = await consolePage(t, { viewport: { width: 390, height: 844 }, extra: { "/api/v1/overview": { recovery: { epoch, held: true } } }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/recovery/review") return { status: 409, json: { error: { message: "credential memory settlement is pending" } } };
    if (path === "/api/v1/recovery/credentials") return { json: { epoch, accounts: stage === "completed" ? [] : [account], records: [{ account_id: account, pending: stage !== "completed", preparation_id: stage === "active" ? null : preparation, completion_id: stage === "completed" ? completion : null, source_count: stage === "active" ? 0 : 1, attempt_count: stage === "active" || stage === "prepared" ? 0 : 1 }] } };
    if (path === base + "review") return { json: { review: { ...identity, observation: { sources: [{ name: `${account}.pending`, expected_version: "99", object: { size: "512" } }] } }, evidence_hash: String(++checks).repeat(64) } };
    if (path === base + "copy-review" || path === base + "settlement-review") return { json: { review: { ...identity, preparation_id: preparation, ...(stage === "completed" ? { completion_id: completion } : {}), layout: { sources: [{ index: 0, object: { size: "512" } }], attempts: stage === "prepared" ? [] : [{ attempt_id: attempt, copies: [{ index: 0, object: { size: "512" } }] }] } }, evidence_hash: String(++checks).repeat(64), actions: stage === "prepared" ? ["copy"] : ["complete"] } };
    if (path.startsWith(base)) {
      const phase = path.slice(base.length);
      submissions.push({ phase, body: req.postDataJSON() });
      if (phase === "prepare") {
        if (submissions.length === 1) return { status: 409, json: { error: { message: "confirmation changed" } } };
        stage = "prepared";
      } else if (phase === "copy") stage = "copied";
      else if (phase === "complete") {
        stage = "completed";
        return { status: 409, json: { error: { message: "completion saved; settlement response lost" } } };
      }
      return { json: { receipt_hash: "a".repeat(64) } };
    }
    if (path === "/api/v1/recovery/admit") { admissions.push(req.postDataJSON()); return { status: 409 }; }
  } });
  await go(page, "overview");
  await page.getByRole("button", { name: "核验恢复状态", exact: true }).click();
  await page.getByRole("alert").filter({ hasText: "credential memory settlement is pending" }).waitFor();
  const review = page.getByRole("button", { name: `核验凭据日志 ${account}`, exact: true });
  await review.click();
  const prepare = page.getByRole("button", { name: "登记归档准备", exact: true });
  await prepare.click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  assert.equal(submissions.length, 0);
  async function confirm(button) {
    await button.click();
    await dialog.getByRole("checkbox").check();
    await dialog.getByRole("button", { name: "确认", exact: true }).click();
  }
  await confirm(prepare);
  await page.getByRole("alert").filter({ hasText: "confirmation changed" }).waitFor();
  assert.equal(await prepare.count(), 0);
  await review.click(); await confirm(prepare);
  const copyReview = page.getByRole("button", { name: `核验归档复制 ${preparation}`, exact: true });
  await copyReview.click();
  assert.equal(await page.getByRole("button", { name: "确认归档完成", exact: true }).count(), 0);
  await confirm(page.getByRole("button", { name: "创建整套归档副本", exact: true }));
  await page.getByText("创建整套归档副本已受理，请重新核验下一阶段及整体恢复状态", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "创建整套归档副本", exact: true }).count(), 0);
  await copyReview.click();
  assert.equal(await page.getByRole("button", { name: "创建整套归档副本", exact: true }).count(), 0);
  await confirm(page.getByRole("button", { name: "确认归档完成", exact: true }));
  await page.getByRole("alert").filter({ hasText: "completion saved; settlement response lost" }).waitFor();
  assert.equal(await page.getByRole("button", { name: "确认归档完成", exact: true }).count(), 0);
  await page.getByRole("button", { name: `核验终态结算 ${preparation}`, exact: true }).click();
  await confirm(page.getByRole("button", { name: "接续终态结算", exact: true }));
  await page.getByText("接续终态结算已受理，请重新核验下一阶段及整体恢复状态", { exact: true }).waitFor();
  assert.equal(admissions.length, 0);
  assert.equal(await page.getByRole("button", { name: "确认开放后台写入", exact: true }).count(), 0);
  assert.deepEqual(submissions.map(x => x.phase), ["prepare", "prepare", "copy", "complete", "settle"]);
  assert.deepEqual(submissions.map(x => x.body.evidence_hash), [1, 2, 3, 4, 5].map(x => String(x).repeat(64)));
  for (const { phase, body } of submissions) assert.deepEqual(body, { epoch, evidence_hash: body.evidence_hash, action: "supersede_by_reauthorization", acknowledge_current_state: true, ...(phase === "settle" ? { preparation_id: preparation } : {}) });
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  await page.screenshot({ path: new URL("../../target/web-console-review/credential-management.png", import.meta.url).pathname, fullPage: true, animations: "disabled" });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
});

test("credential history paginates preparations and rejects stale epochs or mismatched completions", async (t) => {
  const epoch = "018f1c72-0000-7000-8000-000000000001";
  const account = "018f1c72-0000-7000-8000-000000000002";
  const rows = Array.from({ length: 21 }, (_, i) => ({ account_id: account, pending: false, preparation_id: `018f1c72-0000-7000-8000-${String(i + 10).padStart(12, "0")}`, completion_id: `018f1c72-0000-7000-8000-${String(i + 100).padStart(12, "0")}`, source_count: 1, attempt_count: 1 }));
  let wrongEpoch = true;
  const page = await consolePage(t, { extra: { "/api/v1/overview": { recovery: { epoch, held: true } } }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/recovery/credentials") return { json: { epoch, accounts: [], records: rows } };
    if (path.endsWith("/settlement-review")) return { json: { review: { epoch: wrongEpoch ? account : epoch, account_id: account, preparation_id: rows[20].preparation_id, completion_id: rows[0].completion_id, authorization_evidence: { user_id: "12345", token_version: "2" }, layout: { sources: [{ index: 0, object: null }], attempts: [] } }, evidence_hash: "a".repeat(64) } };
  } });
  await go(page, "overview");
  await page.getByRole("button", { name: `核验终态结算 ${rows[0].preparation_id}`, exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: /^核验终态结算 / }).count(), 20);
  await page.getByRole("button", { name: "下一页凭据记录", exact: true }).click();
  const check = page.getByRole("button", { name: `核验终态结算 ${rows[20].preparation_id}`, exact: true });
  await check.click();
  await page.getByRole("alert").filter({ hasText: "凭据日志核验结果不匹配" }).waitFor();
  assert.equal(await page.getByRole("button", { name: "接续终态结算", exact: true }).count(), 0);
  wrongEpoch = false; await check.click();
  await page.getByRole("alert").filter({ hasText: "归档核验结果不匹配" }).waitFor();
  assert.equal(await page.getByRole("button", { name: "接续终态结算", exact: true }).count(), 0);
  await page.getByRole("button", { name: "上一页凭据记录", exact: true }).click();
  assert.equal(await page.getByRole("button", { name: /^核验终态结算 / }).count(), 20);
});

test("local intent management remains available when whole recovery conflicts and drops prior epoch evidence", async (t) => {
  const oldEpoch = "018f1c72-0000-7000-8000-000000000001";
  const newEpoch = "018f1c72-0000-7000-8000-000000000002";
  const id = "018f1c72-0000-7000-8000-000000000003";
  const account = "018f1c72-0000-7000-8000-000000000004";
  const recovery = { epoch: oldEpoch, held: true };
  const file = { id, task_id: "a", remote_rel_path: "Retained.mkv", status: "WRITING" };
  const submissions = [], admissions = [];
  let returnOldEpoch = false, settled = false;
  const page = await consolePage(t, { viewport: { width: 390, height: 844 }, extra: { "/api/v1/overview": { recovery } }, handle(req) {
    const url = new URL(req.url());
    if (url.pathname === "/api/v1/recovery/review") return { status: 409, json: { error: { message: "credential memory settlement is pending" } } };
    if (url.pathname === "/api/v1/media-files") {
      assert.equal(url.searchParams.get("status"), "WRITING,MOVING");
      assert.equal(url.searchParams.get("limit"), "20");
      return { json: { items: settled ? [] : [file], next: null } };
    }
    if (url.pathname === "/api/v1/recovery/credentials") return { json: { epoch: recovery.epoch, accounts: [account], records: [{ account_id: account, pending: true, preparation_id: null, completion_id: null, source_count: 0, attempt_count: 0 }] } };
    if (url.pathname === `/api/v1/recovery/files/${id}/review`) return { json: { review: { epoch: returnOldEpoch ? oldEpoch : recovery.epoch, file_id: id, source_path: "Retained.strm", target_path: null, source: { state: "owned" }, target: null }, evidence_hash: recovery.epoch === oldEpoch ? "a".repeat(64) : "b".repeat(64), actions: ["retain_source"] } };
    if (url.pathname === `/api/v1/recovery/files/${id}/disposition`) {
      submissions.push(req.postDataJSON()); settled = true;
      return { json: { disposition: {} } };
    }
    if (url.pathname === "/api/v1/recovery/admit") { admissions.push(req.postDataJSON()); return { status: 409 }; }
  } });
  await go(page, "overview");
  await page.getByRole("button", { name: "核验恢复状态", exact: true }).click();
  await page.getByRole("alert").filter({ hasText: "credential memory settlement is pending" }).waitFor();
  const check = page.getByRole("button", { name: "核验本地意向 Retained.mkv", exact: true });
  const action = page.getByRole("button", { name: "保留原路径登记", exact: true });
  await check.click(); await action.waitFor();
  assert.equal(await page.getByRole("button", { name: `核验凭据日志 ${account}`, exact: true }).count(), 1);
  assert.equal(await page.getByRole("button", { name: "确认开放后台写入", exact: true }).count(), 0);
  recovery.epoch = newEpoch;
  await page.evaluate(() => dispatchEvent(new Event("vane:refresh")));
  await action.waitFor({ state: "detached" });
  await check.waitFor();
  returnOldEpoch = true;
  await check.click();
  await page.getByRole("alert").filter({ hasText: "本地意向核验结果不匹配，请刷新后重新核验" }).waitFor();
  assert.equal(await action.count(), 0);
  assert.equal(submissions.length, 0);
  returnOldEpoch = false;
  await check.click(); await action.click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  assert.equal(submissions.length, 0);
  await action.click();
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("本地意向已处置，请重新核验整体恢复状态", { exact: true }).waitFor();
  await page.getByText("此页没有未决本地意向，请重新核验整体恢复状态。", { exact: true }).waitFor();
  assert.deepEqual(submissions, [{ epoch: newEpoch, evidence_hash: "b".repeat(64), action: "retain_source", acknowledge_current_state: true }]);
  assert.equal(admissions.length, 0);
  assert.equal(await page.getByRole("button", { name: "确认开放后台写入", exact: true }).count(), 0);
  await page.getByRole("button", { name: `核验凭据日志 ${account}`, exact: true }).waitFor();
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  await page.screenshot({ path: new URL("../../target/web-console-review/local-intent-independent.png", import.meta.url).pathname, fullPage: true, animations: "disabled" });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
});

const refreshStatus = (id, name, state, fields = {}) => ({
  media_server_id: id, server_name: name, server_kind: "JELLYFIN", library_id: "9007199254740993",
  state, last_result: state === "pending" || state === "sending" ? null : state,
  blocked_by: [], waiting_since: null, sending_at: null, next_attempt_at: null, newer_pending: false,
  ...fields,
});

test("media refresh shows per-instance results, durable deadlines and guidance at mobile and desktop sizes", async (t) => {
  const writes = [];
  const snapshot = { items: [
    refreshStatus("srv-1", "已受理的媒体库", "accepted"),
    refreshStatus("retry", "暂时失败的媒体库", "retry", { waiting_since: "2026-12-11T03:00:00Z", next_attempt_at: "2026-12-11T03:05:00Z" }),
    refreshStatus("unknown", "未知结果的媒体库", "unknown"),
    refreshStatus("rejected", "拒绝刷新的媒体库", "rejected"),
    refreshStatus("pending", "新批次的媒体库", "pending", { last_result: "accepted", next_attempt_at: "2026-12-11T03:00:45Z" }),
    refreshStatus("sending", "在途的媒体库", "sending", { newer_pending: true, sending_at: "2026-12-11T03:00:00Z" }),
  ], next: null };
  const page = await consolePage(t, {
    extra: { "/api/v1/sync-tasks/a/media-refresh": snapshot },
    handle(req) { if (req.method() !== "GET" && !req.url().endsWith("/session")) writes.push(req.url()); },
  });
  await go(page, "tasks/a/media");
  const accepted = page.getByRole("article", { name: "媒体刷新 已受理的媒体库", exact: true });
  await accepted.getByText("已受理", { exact: true }).waitFor();
  const retry = page.getByRole("article", { name: "媒体刷新 暂时失败的媒体库", exact: true });
  await retry.getByText("等待重试", { exact: true }).waitFor();
  const deadline = await retry.locator("dd").filter({ hasText: /2026/ }).allTextContents();
  assert.equal(deadline.length, 2);
  const unknown = page.getByRole("article", { name: "媒体刷新 未知结果的媒体库", exact: true });
  await unknown.getByText(/此批次不会自动重发/).waitFor();
  assert.equal(await unknown.getByText("最早尝试时间", { exact: true }).count(), 0);
  assert.equal(await unknown.getByRole("button").count(), 0);
  assert.equal(await unknown.getByRole("link", { name: "查看媒体服务器", exact: true }).getAttribute("href"), "#/media/servers/unknown");
  assert.match(await unknown.getByRole("link", { name: "查看播放诊断", exact: true }).getAttribute("href"), /task_id=a/);
  await page.getByRole("article", { name: "媒体刷新 新批次的媒体库", exact: true }).getByText("最近一次结果", { exact: true }).waitFor();
  await page.getByText(/另有新的入库更新等待处理/).waitFor();
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: 900 });
    for (const theme of ["light", "dark"]) {
      await page.evaluate((next) => { document.documentElement.dataset.theme = next; }, theme);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
      await page.locator("section").filter({ has: page.getByRole("heading", { name: "入库后的媒体刷新", exact: true }) }).screenshot({
        path: new URL(`../../target/web-console-review/media-refresh-${width}-${theme}.png`, import.meta.url).pathname,
        animations: "disabled",
      });
    }
  }
  await page.reload();
  await retry.getByText("等待重试", { exact: true }).waitFor();
  assert.deepEqual(await retry.locator("dd").filter({ hasText: /2026/ }).allTextContents(), deadline);
  assert.deepEqual(writes, [], "reading, reloading and guidance cannot replay refresh POSTs");
});

test("media refresh pagination isolates old snapshots, preserves errors and links to current blockers", async (t) => {
  let fail = false;
  const first = { items: [refreshStatus("srv-1", "第一页媒体库", "accepted")], next: "cursor-1" };
  const last = { items: [refreshStatus("srv-2", "受保护的媒体库", "pending", { blocked_by: ["recovery_held", "task_disabled", "server_disabled", "invalid_configuration"] })], next: null };
  const page = await consolePage(t, { handle(req) {
    const url = new URL(req.url());
    if (url.pathname === "/api/v1/sync-tasks/a/media-refresh") {
      if (fail) return { status: 503, json: { error: { message: "temporary status failure" } } };
      return { json: url.searchParams.has("after") ? last : first };
    }
    if (url.pathname === "/api/v1/sync-tasks/b/media-refresh") return { json: { items: [refreshStatus("idle", "剧集媒体库", "idle")], next: null } };
  } });
  await go(page, "tasks/a/media");
  await page.getByRole("button", { name: "下一页刷新记录", exact: true }).click();
  const row = page.getByRole("article", { name: "媒体刷新 受保护的媒体库", exact: true });
  await row.getByText(/恢复保护尚未解除/).waitFor();
  assert.equal(await page.getByText("第一页媒体库", { exact: true }).count(), 0);
  await page.getByText("翻页期间暂停自动刷新", { exact: true }).waitFor();
  assert.equal(await row.getByRole("link", { name: "查看恢复保护", exact: true }).getAttribute("href"), "#/overview");
  assert.equal(await row.getByRole("link", { name: "前往同步目录设置", exact: true }).getAttribute("href"), "#/tasks/a/settings");
  assert.equal(await row.getByText("最早尝试时间", { exact: true }).count(), 0);
  fail = true;
  await page.getByRole("button", { name: "更新媒体刷新状态", exact: true }).click();
  await page.getByRole("alert").filter({ hasText: "显示上次数据" }).waitFor();
  assert.equal(await row.count(), 1);
  await go(page, "tasks/b/media");
  await page.getByRole("article", { name: "媒体刷新 剧集媒体库", exact: true }).getByText("暂无记录", { exact: true }).waitFor();
  assert.equal(await row.count(), 0);
  assert.equal(await page.getByRole("alert").filter({ hasText: "显示上次数据" }).count(), 0);
  assert.equal(await page.getByRole("button", { name: "上一页刷新记录", exact: true }).count(), 0);
});

test("saving media bindings reloads refresh status without discarding an unfinished binding draft", async (t) => {
  let configured = false;
  const page = await consolePage(t, { handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/sync-tasks/a/media-refresh") return { json: { items: [refreshStatus("srv-1", "配置中的媒体库", "pending", { library_id: configured ? null : "42" })], next: null } };
    if (path === "/api/v1/sync-tasks/a/servers" && req.method() === "PUT") { configured = true; return { json: req.postDataJSON() }; }
  }, extra: { "/api/v1/sync-tasks/a/servers": [{ media_server_id: "srv-1", library_id: "42" }] } });
  await go(page, "tasks/a/media");
  const select = page.getByLabel("绑定媒体库 nas-emby", { exact: true });
  await select.selectOption("");
  await page.getByText("有未保存的绑定更改", { exact: true }).waitFor();
  await page.getByRole("button", { name: "更新媒体刷新状态", exact: true }).click();
  assert.equal(await select.inputValue(), "");
  await page.getByText("有未保存的绑定更改", { exact: true }).waitFor();
  await page.getByRole("button", { name: "保存绑定", exact: true }).click();
  await page.getByRole("article", { name: "媒体刷新 配置中的媒体库", exact: true }).getByText("整个服务器", { exact: true }).waitFor();
});

test("organizer AI provider settings never echo keys and preserve blank replacement", async (t) => {
  let settings = {version:null,endpoint:"",model:"",response_mode:"json_schema",api_key_configured:false};
  const writes=[];
  const page=await consolePage(t,{viewport:{width:390,height:844},handle:(req)=>{
    if(new URL(req.url()).pathname==="/api/v1/settings/organizer-ai") {
      if(req.method()==="PUT") {writes.push(req.postDataJSON());settings={version:"version1",endpoint:writes.at(-1).endpoint,model:writes.at(-1).model,response_mode:writes.at(-1).response_mode,api_key_configured:true};}
      return {json:settings};
    }
  }});
  await go(page,"storage/organizer");await page.getByRole("button",{name:"AI 接口设置",exact:true}).click();
  let dialog=page.getByRole("dialog",{name:"AI 命名接口",exact:true});
  await dialog.getByText("完整接口地址",{exact:true}).waitFor();
  await dialog.getByRole("textbox").nth(0).fill("https://example.test/v1/chat/completions");await dialog.getByRole("textbox").nth(1).fill("fixture-model");await dialog.locator('input[type="password"]').fill("PRIVATE-AI-KEY");
  await dialog.getByRole("button",{name:"保存接口",exact:true}).click();await dialog.waitFor({state:"detached"});
  assert.equal(writes[0].api_key,"PRIVATE-AI-KEY");
  await page.getByRole("button",{name:"AI 接口设置",exact:true}).click();dialog=page.getByRole("dialog",{name:"AI 命名接口",exact:true});await dialog.locator('input[type="password"]').waitFor();assert.equal(await dialog.locator('input[type="password"]').inputValue(),"");
  assert.equal(await page.evaluate(()=>JSON.stringify([localStorage,sessionStorage]).includes("PRIVATE-AI-KEY")),false);
  await dialog.getByRole("button",{name:"保存接口",exact:true}).click();await dialog.waitFor({state:"detached"});assert.equal(writes[1].api_key,null);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
});

test("organizer provider probe tests the draft explicitly without saving or automatic fallback", async (t) => {
  const settings = { version: null, endpoint: "", model: "", response_mode: "json_schema", api_key_configured: false };
  const probes = []; const writes = [];
  let release; const pending = new Promise((resolve) => { release = resolve; });
  const page = await consolePage(t, { viewport: {width:390,height:844}, handle: async (req) => {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/settings/organizer-ai/test") {
      probes.push(req.postDataJSON());
      if (probes.length === 1) { await pending; return {json:{ok:true,response_mode:"json_object",http_status:200,issue:null}}; }
      return {json:{ok:false,response_mode:"json_schema",http_status:400,issue:{code:"provider_bad_request",http_status:400}}};
    }
    if (path === "/api/v1/settings/organizer-ai") {
      if (req.method() === "PUT") writes.push(req.postDataJSON());
      return {json:settings};
    }
  }});
  await go(page, "storage/organizer"); await page.getByRole("button",{name:"AI 接口设置",exact:true}).click();
  const dialog = page.getByRole("dialog",{name:"AI 命名接口",exact:true});
  const testButton = dialog.getByRole("button",{name:"测试 AI 接口",exact:true});
  assert.equal(await testButton.isDisabled(),true);
  await dialog.getByRole("textbox").nth(0).fill("https://example.test/v1/chat/completions");
  await dialog.getByRole("textbox").nth(1).fill("fixture-model");
  await dialog.locator('input[type="password"]').fill("PRIVATE-AI-KEY");
  await dialog.getByRole("combobox",{name:"输出模式",exact:true}).selectOption("json_object");
  assert.equal(probes.length,0); assert.equal(writes.length,0);
  await testButton.click(); assert.equal(await testButton.isDisabled(),true);
  assert.equal(await dialog.getByRole("combobox",{name:"输出模式",exact:true}).isDisabled(),true);
  release(); await dialog.getByRole("status").getByText("接口测试通过",{exact:false}).waitFor();
  assert.equal(probes.length,1);assert.equal(writes.length,0);assert.equal(probes[0].response_mode,"json_object");assert.equal(probes[0].api_key,"PRIVATE-AI-KEY");
  assert.equal(await dialog.locator('input[type="password"]').inputValue(),"PRIVATE-AI-KEY");
  await dialog.getByRole("combobox",{name:"输出模式",exact:true}).selectOption("json_schema");assert.equal(await dialog.getByRole("status").count(),0);
  await testButton.click();await dialog.getByRole("status").getByText("HTTP 400",{exact:false}).waitFor();
  assert.equal(probes.length,2);assert.equal(await dialog.getByRole("combobox",{name:"输出模式",exact:true}).inputValue(),"json_schema");assert.equal(writes.length,0);
  await dialog.getByRole("textbox").nth(1).fill("changed-model");assert.equal(await dialog.getByRole("status").count(),0);
  await dialog.getByRole("button",{name:"保存接口",exact:true}).click();await dialog.waitFor({state:"detached"});
  assert.equal(probes.length,2);assert.deepEqual(writes,[{slot:1,expected_version:null,endpoint:"https://example.test/v1/chat/completions",model:"changed-model",response_mode:"json_schema",api_key:"PRIVATE-AI-KEY"}]);
  assert.equal(await page.evaluate(()=>JSON.stringify([localStorage,sessionStorage]).includes("PRIVATE-AI-KEY")),false);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
});

test("organizer naming failures display safe HTTP diagnostics", async (t) => {
  const video={file_id:"100",parent_id:"90",name:"unknown.mp4",relative_path:"download/unknown.mp4",size_bytes:"200000000",is_dir:false,sha1:null,mtime:null};
  const plan={...organizerPlan,items:[{...organizerPlan.items[0],source:{source_id:"90",source_name:"download",is_dir:true},status:"SKIP_UNMATCHED",folder_name:null,files:[]}],naming_groups:[{source_id:"90",source_name:"download",status:"SKIP_UNMATCHED",videos:[video]}],naming_candidates:[],naming_issues:{"90":{code:"provider_bad_request",http_status:400}},ai_fallback_enabled:true};
  const page=await consolePage(t,{extra:{"/api/v1/organizer/rules":{rules:[organizerRule],write_enabled:false}},handle:(req)=>{
    if(new URL(req.url()).pathname==="/api/v1/organizer/rules/org1/plan")return {json:plan};
  }});
  await go(page,"storage/organizer");await page.getByRole("button",{name:"预演整理计划",exact:true}).click();
  await page.getByText("AI 接口不接受请求，请检查地址、模型和输出模式（HTTP 400）",{exact:false}).waitFor();
  assert.equal(await page.getByRole("textbox",{name:"目标文件夹 unknown.mp4",exact:true}).isEnabled(),true);
});

test("organizer manual naming creates a new preview and sends its original hash", async (t) => {
  const video={file_id:"100",parent_id:"90",name:"unknown.mp4",relative_path:"download/unknown.mp4",size_bytes:"200000000",is_dir:false,sha1:null,mtime:null};
  const initial={...organizerPlan,items:[{...organizerPlan.items[0],source:{source_id:"90",source_name:"download",is_dir:true},status:"SKIP_UNMATCHED",folder_name:null,files:[]}],naming_groups:[{source_id:"90",source_name:"download",status:"SKIP_UNMATCHED",videos:[video]}],naming_candidates:[],naming_issues:{"90":{code:"unknown"}},ai_fallback_enabled:true};
  const edits=[];
  const page=await consolePage(t,{extra:{"/api/v1/organizer/rules":{rules:[organizerRule],write_enabled:false}},handle:(req)=>{
    const path=new URL(req.url()).pathname;
    if(path==="/api/v1/organizer/rules/org1/plan") return {json:initial};
    if(path==="/api/v1/organizer/runs/op1/naming") {edits.push(req.postDataJSON());return {json:{...initial,run_id:"op2",plan_hash:"b".repeat(64),naming_candidates:[{...edits[0].edits[0],origin:"manual",fields:{}}]}};}
  }});
  await go(page,"storage/organizer");await page.getByRole("button",{name:"预演整理计划",exact:true}).click();
  await page.getByRole("textbox",{name:"目标文件夹 unknown.mp4",exact:true}).fill("影片");await page.getByRole("textbox",{name:"视频基名 unknown.mp4",exact:true}).fill("影片-CD1");
  await page.getByRole("button",{name:"保存为新预演",exact:true}).click();await page.getByText("人工修改（已锁定）",{exact:false}).waitFor();
  assert.deepEqual(edits,[{plan_hash:"a".repeat(64),edits:[{file_id:"100",folder_name:"影片",file_stem:"影片-CD1"}],retry_ai:false}]);
  assert.match(await page.getByText("计划 ID：",{exact:false}).textContent(),/op2/);assert.equal(await page.getByRole("button",{name:"执行选中整理（0）",exact:true}).isDisabled(),true);
});

test("organizer unsaved naming edits block execution of the displayed original preview", async (t) => {
  const file = { ...organizerPlan.items[0].files.find((f) => !f.subtitle).source, name: "ABP-123-ch.mp4" };
  const plan = { ...organizerPlan, cleanup_mode: "KEEP", write_enabled: true,
    execution_supported_item_ids: [organizerPlan.items[0].item_id],
    naming_groups: [{ ...organizerPlan.items[0].source, status: "READY", videos: [file] }],
    naming_candidates: [], naming_issues: {}, ai_fallback_enabled: false,
  };
  let executions = 0;
  const page = await consolePage(t, { extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: true } }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/organizer/rules/org1/plan") return { json: plan };
    if (path.endsWith("/execute")) { executions++; return { status: 500 }; }
  } });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "预演整理计划", exact: true }).click();
  await page.getByRole("checkbox", { name: `选择 ${plan.items[0].source.source_name}`, exact: true }).check();
  const execute = page.getByRole("button", { name: "执行选中整理（1）", exact: true });
  assert.equal(await execute.isEnabled(), true);
  await page.getByRole("textbox", { name: `视频基名 ${file.name}`, exact: true }).fill("ABC-123-CD2");
  await page.getByText("命名修改尚未保存，请先保存为新预演再执行。", { exact: true }).waitFor();
  assert.equal(await execute.isDisabled(), true);
  assert.equal(executions, 0);
});

test("changing organizer accounts clears all directory bindings and prevents incomplete saves", async (t) => {
  const writes = [];
  const page = await consolePage(t, {
    extra: {
      "/api/v1/accounts": [account("acct", "主账号"), account("other", "备用账号")],
      "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false },
    },
    handle(req) { if (req.method() === "PATCH") writes.push(req.postDataJSON()); },
  });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "编辑", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "编辑收件箱规则" });
  const source = editor.getByLabel("收件箱目录路径", { exact: true });
  assert.equal(await source.inputValue(), "/Inbox");
  assert.equal(await source.isEditable(), false);
  await editor.getByLabel("杂项清理方式").selectOption("MOVE_TO_TRASH_DIR");
  await editor.getByRole("button", { name: "保存规则" }).click();
  await editor.getByText("请选择杂项回收目录", { exact: true }).waitFor();
  await editor.getByLabel("115 账号").selectOption("other");
  assert.equal(await source.inputValue(), "");
  assert.equal(await editor.getByLabel("归档目标目录路径").inputValue(), "");
  await editor.getByRole("button", { name: "保存规则" }).click();
  await editor.getByText("请选择收件箱目录", { exact: true }).waitFor();
  assert.deepEqual(writes, []);
});

test("overview opens the original request for a managed run", async (t) => {
  const run = { id: "owned", task_id: "a", mode: "FULL", status: "COMPLETED", request_owned: true, run_seq: 1,
    stats: {}, started_at: "2026-12-08T01:00:00Z", finished_at: "2026-12-08T01:00:01Z" };
  const request = { request_id: run.id, run_id: run.id, task_id: "a", path: "Movies", directory_id: "9",
    source: "manual", scope: "subtree", actions: "upsert", state: "succeeded", cancel_requested: false };
  const page = await consolePage(t, { runs: [run], extra: {
    "/api/v1/sync-tasks/a/library-requests/owned": { request, run },
  } });
  await page.getByRole("button", { name: "电影", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("同步运行详情").waitFor();
  assert.equal(await dialog.getByText("请求编号").isVisible(), false);
  assert.equal(await dialog.getByText(/取消仅停止/).count(), 0);
  assert.equal(await dialog.getByRole("link", { name: "查看绑定与刷新" }).getAttribute("href"), "#/tasks/a/media");
  await dialog.getByRole("link", { name: "播放自检" }).click();
  await page.waitForURL("**/#/settings/diagnostics?task_id=a");
});

test("organizer naming profile accepts multiple required fields typed with a comma", async (t) => {
  const page = await consolePage(t, { extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false } } });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "编辑", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "编辑收件箱规则" });
  await editor.locator("summary").filter({ hasText: "命名验收 ·" }).click();
  await editor.getByRole("button", { name: "载入番号方案", exact: true }).click();
  await editor.locator("summary").filter({ hasText: "自定义命名方案" }).click();
  const fields = editor.getByRole("textbox", { name: "必填字段（逗号分隔）", exact: true });
  await fields.focus();
  await fields.press("End");
  await fields.pressSequentially(",part");
  assert.equal(await fields.inputValue(), "code,part");
  await fields.fill("");
  assert.equal(await fields.inputValue(), "");
});

test("empty download and organizer pages open account setup and return to their own page", async (t) => {
  const page = await consolePage(t, { viewport: { width: 390, height: 844 }, extra: {
    "/api/v1/accounts": [], "/api/v1/sync-tasks": [],
    "/api/v1/settings/115": { app_id: null, source: "unconfigured" },
  } });
  for (const source of ["downloads", "organizer"]) {
    await go(page, `storage/${source}`);
    const add = page.getByRole("link", { name: "添加网盘账号", exact: true });
    await add.waitFor();
    assert.equal(await page.getByRole("button", { name: "新增规则" }).count(), 0);
    await add.click();
    const dialog = page.getByRole("dialog", { name: "添加网盘账号" });
    await dialog.getByLabel("115 App ID").waitFor();
    const methods = dialog.getByRole("tablist", { name: "登录方式" });
    assert.equal(await methods.evaluate(el => el.scrollWidth <= el.clientWidth), true);
    if (source === "downloads") {
      await page.screenshot({ path: new URL("../../target/web-console-review/add-account-mobile.png", import.meta.url).pathname, animations: "disabled" });
    }
    await dialog.getByRole("button", { name: "关闭", exact: true }).click();
    await page.waitForURL(`**/#/storage/${source}`);
    await add.waitFor();
  }
});

test("empty setup offers a single next step and an account path from task creation", async (t) => {
  const page = await consolePage(t, { viewport: {width:390,height:844}, extra: {
    "/api/v1/accounts": [], "/api/v1/media-servers": [], "/api/v1/sync-tasks": [],
    "/api/v1/settings/115": { app_id: null, source: "unconfigured" },
  }});
  const guide = page.getByLabel("初始化向导");
  await guide.getByRole("link", {name:"配置 App ID"}).waitFor();
  assert.equal(await guide.getByRole("link").count(), 1);
  await page.screenshot({path: new URL("../../target/web-console-review/setup-mobile.png", import.meta.url).pathname});
  await guide.getByRole("link").click();
  const dialog = page.getByRole("dialog", { name: "添加网盘账号" });
  await dialog.getByLabel("115 App ID").waitFor();
  await dialog.getByRole("button", { name: "关闭", exact: true }).click();
  await dialog.waitFor({ state: "hidden" });
  await go(page,"tasks/new");
  await page.getByRole("link",{name:"添加网盘账号"}).click();
  await page.getByRole("dialog",{name:"添加网盘账号"}).waitFor();
});

test("first scan belongs to a bound task and does not borrow records from another task", async (t) => {
  const page = await consolePage(t, {extra: {"/api/v1/sync-tasks": [
    task("a","未绑定",{summary:{...task("a","").summary, server_count:"0", bound_servers:[]}}),
    task("b","已绑定",{has_records:false}),
  ]}});
  const scan = page.getByRole("link",{name:"前往扫描"});
  await scan.waitFor();
  assert.equal(await scan.getAttribute("href"), "#/tasks/b/sync");
});

test("run details link to task conflicts, approvals and global service warnings", async (t) => {
  const at = "2026-12-08T01:00:00Z";
  const page = await consolePage(t, {
    viewport: { width: 390, height: 844 },
    runs: [{ id: "aborted", task_id: "a", run_seq: 2, mode: "FULL", status: "ABORTED_ERROR",
      started_at: at, finished_at: at, failed_dirs: 0, scope_path: "", stats: { frozen: 1, dirs: 4 },
      progress: { total_files: null, issues: [{ code: "MOVE_CONFLICT", path: "Movie.strm", at }], dropped_issues: 0 } }],
    extra: { "/api/v1/logs": { items: [{ id: "1", kind: "service", level: "WARN", at, target: "sync",
      node_id: "core", message: "同步任务中止", fields: { stage: "scan" }, omitted_fields: 0 }],
      sources: [], next_before: null, scope: "recent_memory" } },
  });
  await page.getByRole("button", { name: "电影", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByText("移动冲突", { exact: true }).waitFor();
  const link = name => dialog.getByRole("link", { name });
  assert.equal(await link("查看任务冲突").getAttribute("href"), "#/activity/files?task_id=a&status=CONFLICT_CREATE%2CCONFLICT_MOVE");
  assert.equal(await link("查看待审批文件").getAttribute("href"), "#/activity/approvals?task_id=a");
  await page.screenshot({ path: new URL("../../target/web-console-review/run-actions.png", import.meta.url).pathname, animations: "disabled" });
  assert.equal(await dialog.getByText("扫描目录", { exact: true }).isVisible(), false);
  await dialog.getByText("执行统计").click();
  await dialog.getByText("扫描目录", { exact: true }).waitFor();
  await link("全局服务告警").click();
  await page.getByText("同步任务中止").waitFor();
  assert.equal(await page.getByLabel("日志类型").inputValue(), "service");
  assert.equal(await page.getByLabel("最低级别").inputValue(), "WARN");
  assert.equal(await page.getByText("stage=scan").isVisible(), false);
  await page.getByText("日志详情").click();
  await page.getByText("stage=scan").waitFor();
});

test("overview keeps summary actions alongside alerts and opens filtered run history", async (t) => {
  const page = await consolePage(t, {
    viewport: { width: 390, height: 844 },
    runs: [{ id: "failed", task_id: "a", status: "ABORTED_ERROR", mode: "FULL", run_seq: 1,
      started_at: "2026-12-08T01:00:00Z", finished_at: "2026-12-08T01:01:00Z", stats: {} }],
    extra: { "/api/v1/overview": {
      counts: { tasks_total: "2", pending_deletes: "3", conflict_files: "2", events_needs_review: "1" },
      alerts: [
        { kind: "pending_deletes", entity_type: "task", entity_id: "a", entity_name: "电影", count: "3" },
        { kind: "events_needs_review", entity_type: "task", entity_id: "b", entity_name: "剧集", count: "1" },
      ],
    } },
  });
  const link = name => page.getByRole("link", { name });
  assert.equal(await link(/查看冲突/).getAttribute("href"), "#/activity/files?status=CONFLICT_CREATE%2CCONFLICT_MOVE");
  assert.equal(await link(/查看审批/).getAttribute("href"), "#/activity/approvals?task_id=a");
  assert.equal(await link(/核对事件/).getAttribute("href"), "#/tasks/b/sync");
  await page.screenshot({ path: new URL("../../target/web-console-review/overview-actions.png", import.meta.url).pathname, fullPage: true });
  const filtered = page.waitForResponse(res => res.url().includes("/sync-runs?") && res.url().includes("status=ABORTED_ERROR"));
  await link(/查看异常中止/).click();
  const status = page.getByLabel("筛选状态", { exact: true });
  assert.equal(await status.inputValue(), "ABORTED_ERROR");
  await filtered;

  await status.selectOption("");
  assert.equal(await status.inputValue(), "");
});

test("account edits preserve concurrent quota changes and reset the draft baseline", async (t) => {
  const writes = [];
  const current = account("acct", "主 115");
  const page = await consolePage(t, { handle(req) {
    if (new URL(req.url()).pathname !== "/api/v1/accounts/acct") return;
    if (req.method() === "PATCH") {
      const body = req.postDataJSON();
      writes.push(body);
      const { name, ip_scope, ...limits } = body;
      current.name = name ?? current.name;
      current.ip_scope = ip_scope ?? current.ip_scope;
      Object.assign(current.limits, limits);
    }
    return { json: current };
  } });
  await go(page, "storage/sources/acct?tab=settings");
  await page.getByLabel("账号名称").fill("新名称");
  current.name = "外部更新";
  current.limits.qpm = 45;
  await page.evaluate(() => window.dispatchEvent(new Event("vane:refresh")));
  await page.getByRole("heading", { name: "外部更新" }).waitFor();
  const save = page.getByRole("button", { name: "保存设置" }).first();
  await save.click();
  await page.getByRole("heading", { name: "新名称" }).waitFor();
  assert.deepEqual(writes, [{ name: "新名称" }]);
  await page.getByText("缓存隔离、配额与冷却参数").click();
  const qpm = page.getByLabel("每分钟取链上限");
  assert.equal(await qpm.inputValue(), "45");
  await qpm.fill("30");
  await save.click();
  await page.getByText("有未保存的更改").waitFor({ state: "hidden" });
  assert.deepEqual(writes, [{ name: "新名称" }, { qpm: 30 }]);
});

test("account alerts and detail tabs use the storage workspace and preserve history", async (t) => {
  const page = await consolePage(t, {extra: {
    "/api/v1/overview": {alerts:[{kind:"reauth_required",entity_type:"account",entity_id:"acct",entity_name:"主 115",count:"1"}]},
    "/api/v1/sync-tasks": [task("a","电影"),task("b","剧集",{has_records:false})],
  }});
  await page.getByRole("link",{name:/主 115/}).first().click();
  const auth = page.getByRole("tab",{name:"登录与事件凭证"});
  await auth.waitFor();
  assert.equal(await auth.getAttribute("aria-selected"), "true");
  await page.getByRole("tab",{name:"限流与参数"}).click();
  await page.waitForURL("**/#/storage/sources/acct?tab=settings");
  await page.goBack();
  await page.waitForURL("**/#/storage/sources/acct?tab=auth");
  await page.goBack();
  await page.getByRole("heading",{name:"近期同步运行"}).waitFor();
  await page.getByText("正在检查入库配置…").waitFor({state:"hidden"});
  assert.equal(await page.getByLabel("初始化向导").count(),0);
});

test("notification channels only submit applicable recipient drafts", async (t) => {
  const writes = [];
  const page = await consolePage(t, { handle(req) {
    if (req.method() === "PUT" && req.url().endsWith("/settings/policies/notifications")) {
      writes.push(req.postDataJSON().value);
      return { json: policySettings() };
    }
  } });
  await go(page, "settings/notifications");
  const format = page.getByLabel("通知格式", { exact: true });
  await format.waitFor();
  assert.equal(await page.getByLabel("Telegram 聊天 ID").count(), 0);
  await format.selectOption("telegram");
  await page.getByLabel("Telegram 聊天 ID").fill("-123");
  await format.selectOption("feishu");
  await page.getByText(/此渠道不使用收件人/).waitFor();
  await format.selectOption("telegram");
  assert.equal(await page.getByLabel("Telegram 聊天 ID").inputValue(), "-123");
  await format.selectOption("webhook");
  await page.getByRole("button", { name: "保存通知设置" }).click();
  await page.getByText("通知设置已保存", { exact: true }).waitFor();
  assert.deepEqual(writes, [{ enabled: false, format: "webhook" }]);
});

test("media mapping shortcut fills both editable paths without saving", async (t) => {
  const page = await consolePage(t, { viewport: { width: 390, height: 844 } });
  await go(page, "media/servers/new");
  await page.getByRole("button", { name: "填入 /media → /media" }).click();
  assert.equal(await page.getByLabel("媒体服务容器路径").inputValue(), "/media");
  assert.equal(await page.getByLabel("Vane 本地路径").inputValue(), "/media");
  await page.getByLabel("Vane 本地路径").fill("/archive");
  assert.equal(await page.getByLabel("媒体服务容器路径").inputValue(), "/media");
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
});

test("catch-all rule warns when it blocks later rules", async (t) => {
  const page = await consolePage(t);
  await go(page, "media/rules");
  const add = page.getByRole("button", { name: "添加规则" });
  await add.click();
  await add.click();
  await page.getByText(/后面的规则不会生效/).waitFor();
  const summary = page.locator("summary").filter({ hasText: "匹配条件" }).first();
  await summary.click();
  await page.getByLabel("规则 1 客户端名称（每行一项）").fill("Infuse");
  await summary.click();
  assert.equal(await page.getByText(/后面的规则不会生效/).count(), 0);
  assert.match(await summary.innerText(), /客户端/);
});

test("setup returns from combined authorization to the next step", async (t) => {
  let connected = false;
  const page = await consolePage(t, { extra: { "/api/v1/media-servers": [], "/api/v1/sync-tasks": [] }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/accounts") return { json: connected ? [account("acct","测试账号")] : [] };
    if (path === "/api/v1/accounts/115/combined-auth") return { json: { session_id: "test", state: "pending" } };
    if (path === "/api/v1/accounts/115/combined-auth/test" && req.method() === "GET") {
      connected = true;
      return { json: { session_id: "test", state: "authorized", account_id: "acct" } };
    }
  } });
  await page.getByRole("link", { name: "前往添加账号" }).click();
  await page.getByLabel("账号名称").fill("测试账号");
  await page.getByRole("button", { name: "生成授权二维码" }).click();
  await page.getByLabel("初始化向导").getByRole("link", { name: "添加媒体服务器" }).waitFor();
});

test("first scan links to the active run and root selection never starts a scan", async (t) => {
  const active_run = { id: "active", status: "RUNNING" };
  const item = task("a", "电影", { has_records: true, summary: { ...task("a","").summary, active_run } });
  const writes = [];
  const page = await consolePage(t, { extra: { "/api/v1/sync-tasks": [item], "/api/v1/overview": { counts: { tasks_total: "1", active_runs: "1" }, alerts: [], recent_runs: [] } },
    handle(req) { if (req.method() === "POST" && req.url().endsWith("/run")) writes.push(req.url()); } });
  const progress = page.getByRole("link", { name: /1 个运行中 · 查看进度/ });
  await page.getByText("正在检查入库配置…").waitFor({ state: "hidden" });
  assert.equal(await progress.getAttribute("href"), "#/activity/runs?run_id=active");
  await go(page, "tasks/a/sync");
  await page.getByRole("button", { name: "选用任务根目录" }).click();
  assert.equal(await page.getByLabel("相对目录路径").inputValue(), "/");
  assert.deepEqual(writes, []);
});

test("mobile header keeps navigation, commands and refresh on a single row", async (t) => {
  const page = await consolePage(t, { viewport: { width: 390, height: 844 } });
  const header = page.locator("header").first();
  const box = await header.boundingBox();
  assert.equal(box.y, 0);
  assert.ok(box.height <= 60);
  for (const name of ["打开导航", "快捷命令", "刷新数据"]) {
    const control = await header.getByRole("button", { name, exact: true }).boundingBox();
    assert.ok(control.width >= 36 && control.height >= 36);
  }
  await header.getByRole("button", { name: "打开导航" }).click();
  await page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: "同步目录" }).click();
  await page.waitForURL("**/#/tasks");
  await page.getByRole("heading", { name: "2 个同步目录", exact: true }).waitFor();
  await header.getByRole("button", { name: "快捷命令" }).click();
  await page.getByRole("dialog", { name: "快捷命令面板" }).waitFor();
});

test("NAS address settings persist the resolver IP with its revision", async t => {
  let saved = { ip: null, version: null, base: "http://vane:19798" };
  const page = await consolePage(t, { handle(req) {
    if (new URL(req.url()).pathname !== "/api/v1/settings/nas") return;
    if (req.method() === "PUT") {
      assert.deepEqual(req.postDataJSON(), { ip: "192.168.1.21", resolver_port: 19798, version: null });
      saved = { ip: "192.168.1.21", version: "new", base: "http://192.168.1.21:19798" };
    }
    return { json: saved };
  }});
  await go(page, "settings/nas");
  await page.getByLabel("NAS IP").fill("192.168.1.21");
  await page.getByRole("button", { name: "保存 NAS 地址" }).click();
  await page.getByText("当前解析地址 http://192.168.1.21:19798").waitFor();
});

test("organizer inbox batches temporary skips and confirms source isolation against the current rule", async t => {
  const edits = [];
  const rule = {...organizerRule, rule_hash:"a".repeat(64), latest_run:{run_id:"op1",stats:{items:2,ready:1}}};
  const page = await consolePage(t, {viewport:{width:390,height:844},handle:req=>{
    const path = new URL(req.url()).pathname;
    if(path==="/api/v1/organizer/rules") return {json:{rules:[rule],write_enabled:false}};
    if(path==="/api/v1/organizer/runs/op1") return {json:organizerPlan};
    if(path==="/api/v1/organizer/rules/org1") {
      const {isolation} = req.postDataJSON();
      edits.push(isolation);
      rule.config={...rule.config, isolated_sources:isolation.isolate ? isolation.source_ids : []};
      rule.rule_hash="b".repeat(64);
      return {json:rule};
    }
  }});
  await go(page,"storage/organizer");
  const click = name => page.getByRole("button",{name,exact:true}).click();
  await click("待处理中心");
  await page.getByLabel("按异常原因筛选").selectOption("SKIP_TARGET_EXISTS");
  await page.getByText(/先检查归档目录中的同名文件/).waitFor();
  await page.getByText("/Archive/MUKD-586",{exact:true}).waitFor();
  await click("全选本页");
  await click("跳过所选（1）");
  await click("本次跳过（1）");
  await click("全选本页");
  await click("恢复所选（1）");
  await click("待处理（1）");
  assert.equal(edits.length,0);
  await click("全选本页");
  await click("隔离所选（1）");
  await click("确认");
  await click("待处理中心 · 已隔离 1");
  await click("已隔离（1）");
  await click("全选本页");
  await click("解除隔离（1）");
  await click("确认");
  await page.getByRole("button",{name:"待处理中心",exact:true}).waitFor();
  assert.deepEqual(edits,[
    {rule_hash:"a".repeat(64),run_id:"op1",source_ids:["102"],isolate:true},
    {rule_hash:"b".repeat(64),run_id:"op1",source_ids:["102"],isolate:false}
  ]);
});

test("organizer restricts AI selection to local providers until explicitly authorized", async t => {
  const providers = [
    { slot: 1, version: "local", model: "LAN", endpoint: "http://192.168.1.2/chat", local: true },
    { slot: 2, version: "external", model: "Remote", endpoint: "https://example.test/chat", local: false },
  ];
  const page = await consolePage(t, { extra: {
    "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false },
    "/api/v1/settings/organizer-ai": { providers },
  }});
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "编辑", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "编辑收件箱规则" });
  await editor.locator("summary").filter({ hasText: "命名验收 ·" }).click();
  await editor.getByRole("button", { name: "载入番号方案", exact: true }).click();
  await editor.getByRole("switch", { name: /正则命名失败时调用 AI/ }).check();
  const service = editor.getByRole("combobox", { name: "AI 命名服务" });
  await service.selectOption("local");
  assert.equal(await service.locator("option[value=external]").count(), 0);
  const allow = editor.getByRole("switch", { name: /允许选择外部服务/ });
  await allow.check();
  assert.equal(await service.inputValue(), "");
  await service.selectOption("external");
  await editor.getByText(providers[1].endpoint, { exact: true }).waitFor();
  await allow.uncheck();
  assert.equal(await service.inputValue(), "");
  assert.equal(await service.locator("option[value=external]").count(), 0);
});

test("filesystem checks run on demand and keep results with each unbound output", async t => {
  const probes = [];
  const page = await consolePage(t, { viewport: { width: 390, height: 844 }, extra: {
    "/api/v1/media-servers": [],
    "/api/v1/sync-tasks/a/servers": [],
    "/api/v1/sync-tasks": [task("a", "主库"), task("b", "副库", { source_task_id: "a" })],
  }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (!path.endsWith("/diagnostics/filesystem")) return;
    probes.push([req.method(), path, req.postDataJSON()]);
    const failed = path.includes("/b/");
    return { json: {
      id: "filesystem", title: "输出目录与文件更新", status: failed ? "FAIL" : "PASS",
      detail: failed ? "创建成功，但原子替换失败。" : "临时样本已清理。",
      advice: failed ? "请检查原子交换（EXCHANGE）。" : "",
    }};
  }});
  await go(page, "tasks/a/media");
  const primary = page.getByRole("button", {name: "目录自检 主库"});
  const secondary = page.getByRole("button", {name: "目录自检 副库"});
  await secondary.waitFor();
  assert.equal(probes.length, 0);
  await secondary.click();
  await page.getByText("请检查原子交换（EXCHANGE）。").waitFor();
  await primary.click();
  await page.getByText(/临时样本已清理/).waitFor();
  assert.equal(await page.getByText(/创建成功，但原子替换失败/).count(), 1);
  assert.deepEqual(probes, [
    ["POST", "/api/v1/sync-tasks/b/diagnostics/filesystem", {expected_local_root: "/media/b"}],
    ["POST", "/api/v1/sync-tasks/a/diagnostics/filesystem", {expected_local_root: "/media/a"}],
  ]);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
});

test("independent STRM output copies source identity without inheriting bindings", async t => {
  const writes = [];
  const page = await consolePage(t, { handle(req) {
    const path = new URL(req.url()).pathname;
    if (req.method() === "POST" && path === "/api/v1/sync-tasks") {
      writes.push(req.postDataJSON());
      return {json:{...writes[0],id:"b"}};
    }
  }});
  await go(page, "tasks/a/media");
  await page.getByText("添加独立输出", {exact:true}).click();
  await page.getByLabel("输出名称",{exact:true}).fill("独立电影");
  await page.getByLabel("独立输出路径",{exact:true}).fill("/media/private");
  await page.getByRole("button",{name:"创建并选择媒体实例"}).click();
  await page.waitForURL("**/#/tasks/b/media");
  assert.equal(writes.length,1);
  assert.equal(writes[0].source_task_id,"a");
  assert.equal(writes[0].remote_root_id,"1234567890123456789");
  assert.equal(writes[0].local_root,"/media/private");
  assert.equal(writes[0].sync_options.download_nfo,false);
  assert.equal(writes[0].bindings,undefined);
});

test("NAS address comes before cloud authorization", async t => {
  const page=await consolePage(t,{extra:{"/api/v1/settings/nas":{ip:null,base:"http://vane:19798",strict:true,proxy_port:19797}}});
  const guide=page.getByLabel("初始化向导");
  await guide.getByText(/第 1 步，共 5 步/).waitFor();
  await guide.getByRole("link",{name:"确认 NAS 地址"}).click();
  await page.getByLabel("NAS IP").waitFor();
});
test("setup requires matching passwords and exchanges a one-time code",async t=>{
  let sent;
  const page=await consolePage(t,{autoLogin:false,sessionHandle(req){
    if(req.method()==="GET") return {status:401,headers:{"x-vane-login":"setup"},json:{}};
    if(req.method()==="PUT"){sent=req.postDataJSON();return {status:401,json:{}};}
  }});
  await page.getByLabel("一次性初始化码").fill("fixture-setup-code");
  await page.getByLabel("管理密码",{exact:true}).fill("fixture-password");
  await page.getByLabel("再次输入密码").fill("mismatch");
  await page.getByRole("button",{name:"进入控制台"}).click();
  await page.getByText(/两次输入须相同/).waitFor();
  assert.equal(sent,undefined);
  await page.getByLabel("再次输入密码").fill("fixture-password");
  await page.getByRole("button",{name:"进入控制台"}).click();
  await page.getByText(/初始化码无效/).waitFor();
  assert.deepEqual(sent,{password:"fixture-password",setup_code:"fixture-setup-code"});
});

test("library groups shared and independent destinations without mixing server bindings", async t => {
  const primary = task("a","电影");
  const child = task("b","独立电影",{source_task_id:"a",local_root:"/media/private"});
  primary.summary.server_count="2";
  primary.summary.bound_servers=[{id:"x",name:"客厅",server_kind:"EMBY"},{id:"y",name:"家庭",server_kind:"JELLYFIN"}];
  child.summary={...child.summary,server_count:"0",bound_servers:[]};
  const page=await consolePage(t,{extra:{"/api/v1/sync-tasks":[child,primary]}});
  await go(page,"tasks");
  await page.getByRole("heading",{name:"1 个同步目录"}).waitFor();
  await page.getByText("2 个输出目录").waitFor();
  const shared=page.locator("article").filter({hasText:"共享目录"});
  await shared.getByText("家庭 · JELLYFIN").waitFor();
  const privateRow=page.locator("article").filter({hasText:"独立电影"});
  await privateRow.getByText("未绑定服务器").waitFor();
  assert.equal(await privateRow.getByText("家庭 · JELLYFIN").count(),0);
  assert.equal(await privateRow.getByText("输出与绑定").getAttribute("href"),"#/tasks/b/media");
});

test("output picker drills into the dedicated mount without saving or creating a library",async t=>{
  const writes=[];
  const page=await consolePage(t,{handle(req){
    const url=new URL(req.url());
    if(url.pathname==="/api/v1/output-directories") return {json:{directories:url.searchParams.get("path")?[]:["电影"],truncated:false}};
    if(req.method()==="POST" && url.pathname==="/api/v1/sync-tasks") writes.push(req.url());
  }});
  await page.setViewportSize({width: 375, height: 812});
  await go(page,"tasks/new");
  await page.getByRole("button",{name:"浏览本地目录"}).click();
  const dialog=page.getByRole("dialog",{name:"选择 STRM 输出目录"});
  const choose=dialog.getByRole("button",{name:"选用当前目录"});
  assert.equal(await choose.isDisabled(),true);
  await dialog.getByRole("button",{name:"电影"}).click();
  await dialog.getByText("/media/电影").waitFor();
  assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth));
  await choose.click();
  assert.equal(await page.getByLabel("本地输出目录（容器内路径）").inputValue(),"/media/电影");
  assert.deepEqual(writes,[]);
});

test("multi-output roots stay locked before the first scan", async t => {
  const source = task("a", "电影", {has_records: false});
  source.summary.multi_output = true;
  const page = await consolePage(t, {handle(req) {
    if (new URL(req.url()).pathname === "/api/v1/sync-tasks/a") return {json: source};
  }});
  await go(page, "tasks/a/settings");
  await page.getByText("多输出同步目录的所属账号与根目录已锁定").waitFor();
  assert.equal(await page.getByRole("button", {name: "浏览本地目录"}).count(), 0);
});

test("recent video traces the exact scan, refresh rejection and out-of-list diagnostic sample", async t => {
  const probes = [];
  const page = await consolePage(t, {
    viewport: {width: 390, height: 844},
    extra: {
      "/api/v1/media-files/recent": [{id:"f1",task_id:"a",library:"电影",path:"A/f1.strm",created_at:"2026-12-03T00:00:00Z"}],
      "/api/v1/media-files/f1": {
        file:managedFile("f1"), task:{id:"a",name:"电影",local_root:"/media",remote_root_path:"/Movies"},
        local:{state:"MATCHES",checked_at:"2026-12-03T00:00:00Z"},
        observation:{run_id:"r1",status:"COMPLETED",execution_id:"e1"},
      },
      "/api/v1/sync-tasks/a/media-refresh": {items:[{media_server_id:"srv-1",server_name:"客厅",state:"rejected",blocked_by:[]}],next:null},
      "/api/v1/sync-tasks/a/diagnostic-samples":[{id:"other",path:"other.strm"}],
    },
    handle(req) {
      if (new URL(req.url()).pathname === "/api/v1/sync-tasks/a/diagnostics") {
        probes.push(req.postDataJSON());
        return {json:{checked_at:"2026-12-03T00:00:00Z", checks:[
          {id:"mapping",status:"WARN",title:"媒体条目",detail:"尚未找到",advice:"核对映射"},
          {id:"playback",status:"SKIP",title:"用户播放",detail:"缺少凭据",advice:""},
        ]}};
      }
    },
  });
  await go(page,"overview");
  await page.getByText("A/f1.strm",{exact:true}).click();
  await page.getByText("刷新被拒绝",{exact:true}).waitFor();
  assert.equal(await page.getByText("查看触发本次扫描的归档记录").getAttribute("href"),"#/storage/organizer?execution_id=e1");
  assert.equal(await page.getByText(/查看运行详情/).first().getAttribute("href"),"#/activity/runs?run_id=r1");
  await page.getByText("自检这部影片").click();
  const button = page.getByRole("button",{name:"运行自检"});
  await button.waitFor();
  assert.equal(probes.length,0);
  await button.click();
  assert.deepEqual(probes,[{media_server_id:"srv-1",sample_id:"f1"}]);
  await page.getByText("未验证",{exact:true}).waitFor();
  assert.equal(await page.getByText("检查媒体服务器配置").getAttribute("href"),"#/media/servers/srv-1");
});

test("unavailable requested sample cannot fall back to another film", async t => {
  const page = await consolePage(t,{extra:{
    "/api/v1/sync-tasks/a/diagnostic-samples":[{id:"other",path:"other.strm"}],
    "/api/v1/media-files/f1":{file:managedFile("f1",{task_id:"b"})},
  }});
  await go(page,"settings/diagnostics?task_id=a&sample_id=f1");
  await page.getByText(/指定影片已不可用/).waitFor();
  assert.equal(await page.getByRole("button",{name:"运行自检"}).isDisabled(),true);
});

test("keyboard navigation preserves focus across connection pages and narrow tab strips", async t => {
  const page = await consolePage(t, {viewport:{width:360,height:800}});
  await go(page,"storage/sources");
  const tabs = page.getByRole("tablist", {name:"连接管理"});
  await tabs.getByRole("tab", {name:"网盘账号"}).focus();
  for (const [key,name] of [["ArrowRight","媒体服务器"],["End","驱动配置"],["ArrowRight","网盘账号"],["ArrowLeft","驱动配置"],["Home","网盘账号"]]) {
    await page.keyboard.press(key);
    const tab = tabs.getByRole("tab", {name,selected:true});
    await tab.waitFor({timeout:3000});
    await page.waitForFunction(text => document.activeElement?.textContent === text, name, {timeout:3000});
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth),false);
  }
  await go(page,"activity/runs");
  const views = page.getByRole("tablist",{name:"文件与记录视图"});
  await views.getByRole("tab",{name:"运行记录"}).press("End");
  await views.getByRole("tab",{name:"实时日志",selected:true}).waitFor({timeout:3000});
  await page.waitForFunction(() => document.activeElement?.textContent === "实时日志",null,{timeout:3000});
});

test("port-only NAS changes require acknowledgement and preserve revision", async t => {
  const writes=[];
  const page=await consolePage(t,{handle(req){
    if(new URL(req.url()).pathname!=="/api/v1/settings/nas")return;
    if(req.method()==="PUT")writes.push(req.postDataJSON());
    return {json:{ip:"192.168.1.20",resolver_port:19798,version:"v1",managed_videos:4,base:"http://192.168.1.20:19798"}};
  }});
  await go(page,"settings/nas");
  await page.getByLabel("STRM 解析端口").fill("39798");
  await page.getByRole("button",{name:"保存 NAS 地址"}).click();
  const dialog=page.getByRole("dialog");
  const confirm=dialog.getByRole("button",{name:"确认",exact:true});
  await confirm.waitFor();
  assert.equal(await confirm.isDisabled(),true);
  assert.equal(writes.length,0);
  await dialog.getByRole("checkbox").check();
  await confirm.click();
  await page.getByText("NAS 地址已保存").waitFor();
  assert.deepEqual(writes,[{ip:"192.168.1.20",version:"v1",resolver_port:39798,confirmed_videos:4}]);
});

test("first playback uses only a ready bound server and links its own diagnostics", async t=>{
  const page=await consolePage(t,{extra:{
    "/api/v1/settings/nas":{ip:"192.168.1.10",base:"http://192.168.1.10:39798",strict:true,proxy_port:19797},
    "/api/v1/media-servers":[server("srv-1","家庭",{route_host:null,listen_port:19797,resolver_host:"192.168.1.10"}),server("other","客厅")],
    "/api/v1/sync-tasks":[task("a","家庭电影")],
  }});
  await page.getByText("http://192.168.1.10:19797",{exact:true}).waitFor();
  assert.equal(await page.getByRole("link",{name:"检查播放连接"}).getAttribute("href"),"#/settings/diagnostics?task_id=a&media_server_id=srv-1");
  assert.equal(await page.getByRole("link",{name:"查看刷新状态"}).getAttribute("href"),"#/tasks/a/media");
});

test("second server warns about an occupied resolver host before saving", async t=>{
  const page=await consolePage(t,{extra:{"/api/v1/media-servers":[server("old","客厅",{resolver_host:"192.168.1.10"})]}});
  await go(page,"media/servers/new");
  await page.getByRole("button",{name:/单服务器使用 NAS/}).click();
  await page.getByText(/内部解析 Host 已由「客厅」使用/).waitFor();
});

test("organizer shows deployment and web permissions separately and confirms activation", async t=>{
  let deployment=false, web=false;
  const writes=[];
  const page=await consolePage(t,{viewport:{width:390,height:844},handle(req){
    const path=new URL(req.url()).pathname;
    if(path==="/api/v1/organizer/rules")return {json:{rules:[],deployment_allowed:deployment,web_enabled:web,write_enabled:web&&deployment,write_revision:"v1"}};
    if(path==="/api/v1/organizer/write"){
      writes.push(req.postDataJSON());
      web=req.postDataJSON().enabled;
      return {json:{write_enabled:web&&deployment}};
    }
  }});
  await go(page,"storage/organizer");
  const panel=page.getByLabel("整理写入权限");
  const enable=panel.getByRole("button",{name:"开启全局整理写入"});
  await panel.getByText("如何允许整理写入？").click();
  await panel.getByText("VANE_ORGANIZER_WRITE_ENABLED=true",{exact:true}).waitFor();
  assert.equal(await enable.count(),0);
  web=true;
  await page.reload();
  await panel.getByRole("alert").waitFor();
  await panel.getByText("仅预演",{exact:true}).waitFor();
  await panel.getByRole("button",{name:"关闭全局整理写入"}).click();
  await panel.getByText("全局写入 · 已关闭").waitFor();
  deployment=true;
  await page.reload();
  await panel.getByText("仅预演",{exact:true}).waitFor();
  await enable.click();
  const dialog=page.getByRole("dialog");
  await dialog.getByRole("button",{name:"取消"}).click();
  assert.deepEqual(writes,[{enabled:false,revision:"v1"}]);
  await enable.click();
  await dialog.getByRole("button",{name:"确认",exact:true}).click();
  await panel.getByText("允许整理写入",{exact:true}).waitFor();
  assert.deepEqual(writes[1],{enabled:true,revision:"v1"});
});

test("home first scan waits for explicit submission and opens the accepted request", async t=>{
  const writes=[];
  const page=await consolePage(t,{extra:{"/api/v1/sync-tasks":[task("a","电影",{has_records:false})]},handle(req){
    if(req.method()==="POST" && req.url().endsWith("/sync-tasks/a/run")){
      writes.push(req.postDataJSON());
      return {status:202,json:{request_id:"first",task_id:"a",mode:"FULL"}};
    }
  }});
  await page.getByRole("button",{name:"选择目录并首次扫描"}).click();
  const dialog=page.getByRole("dialog");
  await dialog.getByRole("button",{name:"选用任务根目录"}).click();
  assert.deepEqual(writes,[]);
  await dialog.getByLabel("相对目录路径").fill("Samples");
  await dialog.getByRole("button",{name:"扫描所选目录"}).click();
  await page.waitForURL("**/#/tasks/a/sync?request_id=first");
  assert.equal(writes.length,1);
  assert.equal(writes[0].directory,"Samples");
  assert.ok(writes[0].idempotency_key);
});

test("home refresh binds by server, preserves retry deadlines and scopes playback advice", async t=>{
  const page=await consolePage(t,{viewport:{width:390,height:844},extra:{
    "/api/v1/sync-tasks/a/media-refresh":{items:[
      refreshStatus("other","无关服务器","accepted"),
      refreshStatus("srv-1","家庭","retry",{next_attempt_at:"2026-12-11T03:05:00Z"}),
    ],next:null},
    "/api/v1/playback-failures":{summary:{failures:1},items:[
      {stage:"scope",reason:"resolver_scope",status:404,listener:"internal",task_id:null,server_id:null}
    ]},
  }});
  await page.getByText("自动刷库 · 等待重试").waitFor();
  await page.getByText(/最早重试时间/).waitFor();
  assert.equal(await page.getByText("自动刷库 · 已受理").count(),0);
  await page.getByText(/双服不要共用同一解析 Host/).waitFor();
  assert.equal(await page.getByRole("link",{name:"查看同类失败"}).getAttribute("href"),"#/media/diagnostics?minutes=60&stage=scope&status=404&listener=internal");
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),390);
});

test("creation reads the selected server and previews only reversible directory mappings", async t=>{
  const reads=[];
  const page=await consolePage(t,{viewport:{width:390,height:844},extra:{
    "/api/v1/media-servers":[server("one","客厅",{path_prefix_map:[
      {container:"/video",host:"/media"},{container:"/video/private",host:"/elsewhere"},
      {container:"/cinema",host:"/media/Movies"}]}),server("two","卧室",{enabled:false})],
  },handle(req){
    if(req.url().endsWith("/libraries")){
      reads.push(new URL(req.url()).pathname);
      return {json:[{id:"9007199254740993",name:"电影库"}]};
    }
  }});
  await go(page,"tasks/new");
  const output=page.getByLabel("本地输出目录（容器内路径）");
  await output.fill("/media/Movies/4K");
  await page.getByRole("switch",{name:/卧室/}).click();
  await page.getByText(/服务器已停用，暂不读取/).waitFor();
  assert.deepEqual(reads,[]);
  await page.getByRole("switch",{name:/客厅/}).click();
  const select=page.getByLabel("绑定媒体库 客厅");
  await select.selectOption("9007199254740993");
  await page.getByText(/\/cinema\/4K/).waitFor();
  await output.fill("/media/private");
  await page.getByText(/客厅 的路径映射未覆盖/).waitFor();
  await output.fill("/media2");
  await page.getByText(/客厅 的路径映射未覆盖/).waitFor();
  assert.equal(await select.inputValue(),"9007199254740993");
  assert.deepEqual(reads,["/api/v1/media-servers/one/libraries"]);
});

test("library lookup failure and retry never widen an existing binding", async t=>{
  let reads=0;
  const page=await consolePage(t,{extra:{
    "/api/v1/sync-tasks/a/servers":[{media_server_id:"srv-1",library_id:"42"}]
  },handle(req){
    if(req.url().endsWith("/libraries"))return ++reads===1?{status:503,json:{}}:{json:[{id:"42",name:"家庭电影"}]};
  }});
  await go(page,"tasks/a/media");
  const select=page.getByLabel("绑定媒体库 nas-emby");
  await page.getByText(/读取失败，请检查服务器连接/).waitFor();
  assert.equal(await select.inputValue(),"42");
  await page.getByRole("button",{name:"重新读取",exact:true}).click();
  await select.locator("option",{hasText:"家庭电影"}).waitFor({state:"attached"});
  assert.equal(await select.inputValue(),"42");
  assert.equal(await page.getByRole("button",{name:"保存绑定"}).isDisabled(),true);
});

test("new library goes to first scan or binding repair without automatically scanning",async t=>{
  for(const fail of [false,true]){
    const writes=[];
    const saved=task("a","新库",{has_records:false,summary:{...task("a","").summary,server_count:fail?"0":"1"}});
    const page=await consolePage(t,{extra:{"/api/v1/sync-tasks/a":saved},handle(req){
      const path=new URL(req.url()).pathname;
      if(req.method()==="POST"&&path==="/api/v1/sync-tasks")return {status:201,json:saved};
      if(path.endsWith("/run"))writes.push(path);
      if(req.method()==="PUT"&&path.endsWith("/servers")&&fail)return {status:409,json:{}};
      if(req.method()==="PUT")return {json:req.postDataJSON()};
    }});
    await go(page,"tasks/new");
    await page.getByLabel("同步目录名称",{exact:true}).fill("新库");
    await page.getByLabel("本地输出目录（容器内路径）").fill("/media/New");
    await page.getByRole("button",{name:"创建同步目录"}).click();
    await page.getByText(fail?/绑定未保存。请在下方/:/下一步 · 首次扫描/).waitFor();
    assert.deepEqual(writes,[]);
  }
});

test("organizer suggests a rule name and catches overlapping directories before saving",async t=>{
  const root={id:"0",name:"",path:"/"};
  const inbox={id:"10",name:"电影收件箱",path:"/电影收件箱"};
  const archive={id:"12",name:"电影收件箱归档",path:"/电影收件箱归档"};
  const page=await consolePage(t,{viewport:{width:390,height:844},handle(req){
    const u=new URL(req.url());
    if(u.pathname.endsWith("/directories")){
      const current=[root,inbox,archive].find(d=>d.id===u.searchParams.get("parent_id"))||root;
      return {json:{current,breadcrumbs:current===root?[root]:[root,current],directories:current===root?[inbox,archive]:[],next_offset:null}};
    }
  }});
  await go(page,"storage/organizer");
  const click=name=>page.getByRole("button",{name,exact:true}).click();
  await click("新增规则");
  const pick=async (which,name)=>{
    await click("选择"+which);
    await click(name);
    await click("选择当前目录");
  };
  await pick("收件箱目录",inbox.name);
  const field=page.getByLabel("规则名称",{exact:true});
  assert.equal(await field.inputValue(),inbox.name);
  await field.fill("我的电影");
  await pick("归档目标目录",inbox.name);
  await page.getByText(/不能相同或互相包含/).waitFor();
  const save=page.getByRole("button",{name:"保存规则"});
  assert.equal(await save.isDisabled(),true);
  await pick("归档目标目录",archive.name);
  assert.equal(await save.isEnabled(),true);
  assert.equal(await field.inputValue(),"我的电影");
});

test("organizer directory comparison reflects selection without issuing a write",async t=>{
  const writes=[];
  const first=organizerPlan.items[0];
  const second={...first,item_id:"episode",source:{source_id:"95",source_name:"Show",is_dir:true},folder_name:"Show (2024)",files:[
    {source:{file_id:"125",relative_path:"Show/Episode.mkv"},directories:["Season 01"],target_name:"S01E01.mkv",subtitle:false}
  ]};
  const page=await consolePage(t,{viewport:{width:390,height:844},extra:{"/api/v1/organizer/rules":{rules:[organizerRule],write_enabled:false}},handle(req){
    if(req.url().endsWith("/plan"))return {json:{...organizerPlan,items:[first,second,organizerPlan.items[1]],execution_supported_item_ids:["ready","episode"]}};
    if(req.method()==="POST"&&req.url().includes("/organizer/"))writes.push(req.url());
  }});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"预演整理计划"}).click();
  const tree=page.locator("details").filter({hasText:"对比整理前后目录"});
  await tree.locator("summary").click();
  await tree.getByText("Season 01/",{exact:true}).waitFor();
  await tree.getByText("ABP-123-C.mp4",{exact:true}).waitFor();
  await page.getByLabel("选择 Show",{exact:true}).check();
  await tree.getByText(/已选 1 项/).waitFor();
  assert.equal(await tree.getByText("ABP-123-C.mp4",{exact:true}).count(),0);
  assert.equal(await tree.getByText(/MUKD/).count(),0);
  assert.equal(await page.getByRole("button",{name:"执行选中整理（1）"}).isDisabled(),true);
  assert.deepEqual(writes,[]);
});

test("first scan resumes with mapped paths and scoped diagnostics after reload", async t => {
  const page = await consolePage(t, {viewport:{width:390,height:844}, extra:{
    "/api/v1/sync-tasks":[task("b","电影",{has_records:false})],
    "/api/v1/media-servers":[server("srv-1","客厅",{path_prefix_map:[{container:"/tv/vane",host:"/media"}]})],
  }});
  const guide = page.getByLabel("初始化向导");
  await guide.getByText("/tv/vane/b",{exact:true}).waitFor();
  await page.reload();
  await guide.getByText("/tv/vane/b",{exact:true}).waitFor();
  assert.equal(await guide.getByRole("link",{name:"检查目录与连接"}).getAttribute("href"),
    "#/settings/diagnostics?task_id=b&media_server_id=srv-1");
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
});

test("first scan distinguishes disabled servers and mismatched directory prefixes", async t => {
  const s = server("srv-1","客厅",{enabled:false,path_prefix_map:[{container:"/tv",host:"/med"}]});
  const page = await consolePage(t, {extra:{
    "/api/v1/sync-tasks":[task("b","电影",{has_records:false})],
    "/api/v1/media-servers":[s],
  }});
  const guide = page.getByLabel("初始化向导");
  await guide.getByText("媒体服务器已停用").waitFor();
  s.enabled = true;
  await page.reload();
  await guide.getByText("未找到匹配的路径映射").waitFor();
  assert.equal(await guide.getByRole("link",{name:"核对映射"}).getAttribute("href"),"#/media/servers/srv-1");
});

test("organizer shares a folder only within the current group and resets selection after preview", async t => {
  const source = organizerPlan.items[0].source;
  const videos = ["S01E01","S02E01"].map((name,i)=>({file_id:String(100+i),name:name+".mp4"}));
  const other = {file_id:"200",name:"Other.mp4"};
  const plan = {...organizerPlan, cleanup_mode:"KEEP", write_enabled:true,
    execution_supported_item_ids:["ready"],
    naming_groups:[{...source,videos},{...organizerPlan.items[1].source,videos:[other]}],
    naming_candidates:[...videos,other].map(v=>({file_id:v.file_id,folder_name:"旧目录",file_stem:v.name.slice(0,-4),origin:"manual"}))};
  const writes=[];
  const page = await consolePage(t, {viewport:{width:390,height:844},
    extra:{"/api/v1/organizer/rules":{rules:[organizerRule],write_enabled:true}},
    handle(req){
      const path=new URL(req.url()).pathname;
      if (path.endsWith("/org1/plan")) return {json:plan};
      if (path.endsWith("/naming")) {
        writes.push(req.postDataJSON());
        return {json:{...plan,run_id:"op2",plan_hash:"b".repeat(64)}};
      }
    }});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"预演整理计划",exact:true}).click();
  const select=page.getByRole("checkbox",{name:"选择 "+source.source_name,exact:true});
  await select.check();
  const folder=page.getByLabel("目标文件夹 S01E01.mp4",{exact:true});
  const share=page.getByRole("button",{name:"将 S01E01.mp4 的目标文件夹应用到本组"});
  await folder.fill("新目录");
  await share.click();
  await page.getByText("待预演修改 · 2 个视频").waitFor();
  assert.equal(await page.getByLabel("目标文件夹 Other.mp4",{exact:true}).inputValue(),"旧目录");
  await page.getByRole("button",{name:"撤销本组修改"}).click();
  assert.equal(await folder.inputValue(),"旧目录");
  await folder.fill("新目录");
  await share.click();
  assert.equal(writes.length,0);
  await page.getByRole("button",{name:"保存为新预演"}).click();
  await page.getByText("已选 0 项",{exact:true}).waitFor();
  assert.equal(await select.isChecked(),false);
  assert.deepEqual(writes,[{plan_hash:plan.plan_hash,retry_ai:false,
    edits:videos.map(v=>({file_id:v.file_id,folder_name:"新目录",file_stem:v.name.slice(0,-4)}))}]);
});

test("video trace finds only exact sibling output IDs and follows its own refresh", async t => {
  const file = managedFile("f1");
  const detail = (id,taskId) => ({file:managedFile(id,{task_id:taskId}),task:{id:taskId,name:taskId,local_root:"/media/"+taskId,remote_root_path:"/Movies"},local:{state:"MATCHES",checked_at:"2026-12-03T00:00:00Z"}});
  const reads=[];
  const page=await consolePage(t,{extra:{
    "/api/v1/sync-tasks":[task("a","主库"),task("b","副库",{source_task_id:"a"}),task("c","其他"),task("d","异常",{source_task_id:"a",account_id:"other"})],
    "/api/v1/media-files/f1":detail("f1","a"),
    "/api/v1/media-files/f2":detail("f2","b"),
    "/api/v1/sync-tasks/b/media-refresh":{items:[],next:null},
  },handle(req){
    const url=new URL(req.url());
    if(url.pathname==="/api/v1/media-files" && url.searchParams.get("q")===file.file_id){
      reads.push(url.searchParams.get("task_id"));
      return {json:url.searchParams.has("after") ? {items:[managedFile("f2",{task_id:"b"})],next:null} :
        {items:[managedFile("wrong",{task_id:"b",file_id:file.file_id+"1"})],next:"cursor"}};
    }
  }});
  await go(page,"activity/files?task_id=a&file=f1");
  await page.getByRole("button",{name:"核对该输出"}).click();
  await page.getByRole("button",{name:"继续核对下一页"}).click();
  const link=page.getByRole("link",{name:/查看详情与刷新/});
  assert.equal(await link.getAttribute("href"),"#/activity/files?task_id=b&file=f2");
  assert.deepEqual(reads,["b","b"]);
  await link.click();
  await page.getByLabel("影片追踪").getByText("主库 ·",{exact:false}).waitFor();
});

test("diagnostic report offers a redacted JSON export", async t => {
  const page = await consolePage(t, {
    extra: {
      "/api/v1/sync-tasks/a/diagnostic-samples": [{id:"f1",path:"/media/Movie.strm"}],
      "/api/v1/sync-tasks/a/servers": [{media_server_id:"srv-1",library_id:null}],
    },
    handle(req) {
      if (new URL(req.url()).pathname === "/api/v1/sync-tasks/a/diagnostics") return {json:{checked_at:"2026-12-15T01:02:03Z", checks:[
        {id:"mapping",status:"WARN",title:"媒体条目",detail:"path=/media/Movie.strm token=secret-value",advice:"访问 https://nas.example/path"},
      ]}};
    },
  });
  await go(page, "settings/diagnostics?task_id=a");
  await page.getByRole("button", {name:"运行自检"}).click();
  const exportButton = page.getByRole("button", {name:"导出脱敏报告"});
  await exportButton.waitFor();
  const [download] = await Promise.all([page.waitForEvent("download"), exportButton.click()]);
  assert.equal(download.suggestedFilename(), "vane-diagnostic.json");
  const payload = JSON.parse(await readFile(await download.path(), "utf8"));
  assert.deepEqual(Object.keys(payload).sort(), ["checked_at","checks","exported_at","schema"]);
  assert.deepEqual(payload.checks, [{id:"mapping",title:"路径映射",status:"WARN"}]);
  assert.equal(payload.checked_at, "2026-12-15T01:02:03.000Z");
  assert.equal(payload.schema, "vane-diagnostic-report-v1");
  assert.equal(new Date(payload.exported_at).toISOString(),payload.exported_at);
  assert.equal(await page.getByText(/不包含令牌、Cookie、完整请求或本地绝对路径/).count(), 1);
});

test("NAS maintenance compares versions and exports offline instructions without mutations", async t => {
  const writes=[];
  const page=await consolePage(t,{viewport:{width:390,height:844},handle(req){
    if(req.method()!=="GET") writes.push(req.method());
  }});
  await go(page,"settings/reference");
  await page.getByText("当前版本 · 0.5.0-beta.5").waitFor();
  await page.getByRole("button",{name:"版本升级"}).click();
  const target=page.getByLabel("目标版本");
  const button=page.getByRole("button",{name:"下载离线步骤"});
  for (const value of ["0.4.0","0.5.0-beta.5","unknown"]) {
    await target.fill(value);
    assert.equal(await button.isDisabled(),true);
  }
  await target.fill("0.5.0-beta.10");
  const [download]=await Promise.all([page.waitForEvent("download"),button.click()]);
  const steps=await readFile(await download.path(),"utf8");
  assert.ok(steps.indexOf("backup.py drill") > 0 && steps.indexOf("backup.py drill") < steps.indexOf("docker compose pull vane"));
  assert.ok(!steps.includes("pull vane migrate"));
  assert.ok(steps.includes("--external") && !steps.includes("nas_backup.py"));
  assert.ok(!steps.includes("down -v"));
  await page.getByRole("button",{name:"隔离恢复"}).click();
  const [restore] = await Promise.all([page.waitForEvent("download"),button.click()]);
  const guide = await readFile(await restore.path(), "utf8");
  const commands = ["postgres pg_restore", "pgtools pg_restore", "no-deps vane nas-migrate", "vane verify-restore", "vane prepare-recovery --restore-id"];
  let previous = -1;
  for (const command of commands) {
    const index = guide.indexOf(command);
    assert.ok(index > previous, command);
    previous = index;
  }
  assert.ok(guide.includes('${RESTORE_ID:?'));
  assert.match(guide, /同一个 ID/);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
  assert.deepEqual(writes,[]);
});

test("NAS maintenance blocks upgrades during recovery while keeping backup available", async t => {
  const page = await consolePage(t, {extra:{
    "/api/v1/overview":{recovery:{held:true, epoch:"018f1c72-0000-7000-8000-000000000001"}},
  }});
  await go(page,"settings/reference");
  await page.getByRole("button",{name:"版本升级"}).click();
  await page.getByLabel("目标版本").fill("0.5.0");
  await page.getByText(/恢复保护中，请先在首页核验恢复状态/).waitFor();
  const download = page.getByRole("button",{name:"下载离线步骤"});
  assert.equal(await download.isDisabled(),true);
  await page.getByRole("button",{name:"停服备份",exact:true}).click();
  assert.equal(await download.isEnabled(),true);
});

test("restored NAS login returns to password after logout or expiry", async (t) => {
  let expired = false;
  const page = await consolePage(t, {
    sessionHandle(req, session) {
      if (req.method() === "GET" && session.active)
        return { headers: { "x-vane-login": "password" },
          json: { csrf_token: session.csrf, expires_at: session.expires_at } };
    },
    handle(req) {
      if (expired && req.url().endsWith("/accounts"))
        return { status: 401, json: {} };
    },
  });
  await page.reload();
  await page.getByRole("button", { name: "退出" }).click();
  await page.getByText("使用管理密码登录 Vane。").waitFor();
  await page.reload();
  await page.getByLabel("管理员令牌", { exact: true }).fill("test");
  await page.getByRole("button", { name: "进入控制台" }).click();
  await page.getByRole("button", { name: "退出" }).waitFor();
  expired = true;
  await page.reload();
  await page.getByText("使用管理密码登录 Vane。").waitFor();
});

test("uncertain download still requires explicit review after refresh", async (t) => {
  let writes = 0;
  const page = await consolePage(t, {
    handle(req) {
      if (!new URL(req.url()).pathname.endsWith("/offline-tasks")) return;
      if (req.method() === "GET") return { json: offlinePage([], 1) };
      writes++;
      return { status: 502, json: { error: { message: "回执丢失" } } };
    },
  });
  await go(page, "storage/downloads");
  const open = page.getByRole("button", { name: "添加云下载" });
  await open.click();
  const modal = page.getByRole("dialog");
  const submit = modal.getByRole("button", { name: /提交添加/ });
  await modal.getByRole("button", { name: /电影/ }).click();
  await modal.getByPlaceholder("magnet:?xt=urn:btih:...").fill("magnet:?xt=urn:btih:abc");
  await submit.click();
  const review = modal.getByText("已核对，允许重提");
  await review.waitFor();
  await modal.getByText("关闭", {exact:true}).click();
  await page.getByLabel("刷新云下载列表").click();
  await open.click();
  await review.waitFor();
  await modal.getByRole("button", { name: /电影/ }).click();
  assert.equal(await submit.isDisabled(), true);
  assert.equal(writes, 1);
  await review.click();
  await submit.click();
  await review.waitFor();
  assert.equal(writes, 2);
});

test("download draft survives a version change only within the same account", async (t) => {
  const accounts = [account("acct", "主账号"), account("other", "备用账号")];
  const page = await consolePage(t, {
    extra: { "/api/v1/accounts": accounts },
    handle(req) {
      if (new URL(req.url()).pathname.endsWith("/offline-tasks"))
        return { json: offlinePage([], 1) };
    },
  });
  await go(page, "storage/downloads");
  const open = page.getByRole("button", { name: "添加云下载" });
  await open.click();
  const field = page.getByPlaceholder("magnet:?xt=urn:btih:...");
  await field.fill("magnet:?xt=urn:btih:abc");
  accounts[0].token_version++;
  accounts[0].name = "已更新账号";
  await page.evaluate(() => window.dispatchEvent(new Event("vane:refresh")));
  await page.getByLabel("选择下载账号").locator("option").filter({hasText:"已更新账号"}).waitFor({state:"attached"});
  assert.equal(await field.inputValue(), "magnet:?xt=urn:btih:abc");
  await page.getByRole("dialog").getByText("关闭", {exact:true}).click();
  await page.getByLabel("选择下载账号").selectOption("other");
  await open.click();
  assert.equal(await field.inputValue(), "");
});

test("invalid App ID opens the inline editor and permits a fresh QR session", async (t) => {
  let app_id = "123";
  let starts = 0;
  const page = await consolePage(t, {handle(req) {
    const path = new URL(req.url()).pathname;
    if (path.endsWith("/settings/115")) {
      if (req.method() === "PUT") app_id = req.postDataJSON().app_id;
      return {json: {app_id, source:"database"}};
    }
    if (path.endsWith("/combined-auth"))
      return {json: {session_id: String(++starts), state:"pending"}};
    if (path.endsWith("/combined-auth/1"))
      return {json: {session_id:"1", state:"failed", error_code:"app_id_invalid"}};
    if (path.endsWith("/combined-auth/2"))
      return {json: {session_id:"2", state:"pending"}};
  }});
  await go(page, "storage/sources");
  await page.getByRole("button", {name:"添加网盘账号"}).click();
  await page.getByLabel("账号名称").fill("测试账号");
  await page.getByText("123", {exact:true}).waitFor();
  await page.getByRole("button", {name:"生成授权二维码"}).click();
  await page.getByLabel("115 App ID").fill("456");
  await page.getByRole("button", {name:"保存 App ID"}).click();
  await page.getByText("456", {exact:true}).waitFor();
  await page.getByRole("button", {name:"重新生成二维码"}).click();
  await page.getByText("请使用 115 手机端扫码并确认").waitFor();
  assert.equal(starts, 2);
  assert.equal(app_id, "456");
});

test("collapsed regex validation reveals and focuses the first missing field", async (t) => {
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false } },
  });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "编辑", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "编辑收件箱规则" });
  const outer = editor.locator("summary").filter({hasText:"自定义改名规则"});
  await outer.click();
  const step = editor.getByLabel("编辑视频名管道步骤 2", {exact:true});
  await step.click();
  const field = editor.getByLabel("视频名管道步骤 2正则", {exact:true});
  await field.fill("");
  await step.click();
  await outer.click();
  await editor.getByRole("button", {name:"保存规则"}).click();
  await field.waitFor();
  assert.equal(await field.evaluate(el => el === document.activeElement), true);
});

test("diagnostic configuration failures allow retry", async (t) => {
  let fail = "";
  const page = await consolePage(t, {handle(req) {
    if (fail && req.url().endsWith(fail)) return {status:503,json:{}};
  }});
  fail = "/sync-tasks";
  await go(page,"settings/diagnostics");
  const retry = page.getByRole("button",{name:"重新读取配置"});
  await retry.waitFor();
  fail = "/media-servers";
  await retry.click();
  await page.getByText(/媒体服务器读取失败/).waitFor();
  fail = "";
  await retry.click();
  await page.getByRole("heading",{name:"部署与播放自检"}).waitFor();
});

test("stale NAS draft can be discarded without leaving settings", async (t) => {
  const nas = {ip:"192.168.1.10",version:"1",base:"http://nas:19798"};
  const page = await consolePage(t,{extra:{"/api/v1/settings/nas":nas}});
  await go(page,"settings/nas");
  const ip = page.getByLabel("NAS IP");
  await ip.fill("192.168.1.20");
  Object.assign(nas,{ip:"192.168.1.30",version:"2"});
  await page.getByLabel("刷新数据").click();
  await page.getByText(/地址已更新/).waitFor();
  assert.equal(await ip.inputValue(),"192.168.1.20");
  assert.equal(await page.getByText("保存 NAS 地址").isDisabled(),true);
  await page.getByRole("button",{name:"放弃草稿并使用最新地址"}).click();
  assert.equal(await ip.inputValue(),nas.ip);
});

test("server editor detects peer host conflicts and probes only an explicit draft key", async (t) => {
  const current = server("srv-1","主实例",{resolver_host:"one.local"});
  const other = server("srv-2","副实例",{resolver_host:"two.local"});
  const probes = [];
  const page = await consolePage(t,{extra:{
    "/api/v1/media-servers":[current,other], "/api/v1/media-servers/srv-1":current,
  },handle(req) {
    if (req.url().endsWith("/media-servers/test")) {
      probes.push(req.postDataJSON());
      return {json:[]};
    }
  }});
  await go(page,"media/servers/srv-1");
  await page.locator("summary").filter({hasText:"内部解析隔离"}).click();
  const host = page.getByLabel("内部解析 Host",{exact:true});
  await host.fill("TWO.local");
  const conflict = page.getByText(/内部解析 Host 已由「副实例」/);
  await conflict.waitFor();
  await host.fill("one.local");
  await page.getByText(/内部解析 Host 已由/).waitFor({state:"hidden"});
  const probe = page.getByRole("button",{name:"测试连接并读取媒体库"});
  assert.equal(await probe.isDisabled(),true);
  await page.getByPlaceholder("留空沿用当前已加密密钥").fill("test-key");
  await probe.click();
  await page.getByText(/认证成功，读取到 0/).waitFor();
  assert.deepEqual(probes,[{server_kind:"EMBY",upstream_url:current.upstream_url,api_key:"test-key"}]);
});

test("touch and keyboard reveal and dismiss log constraints", async t => {
  const page = await consolePage(t, { hasTouch: true, viewport: { width: 390, height: 844 } });
  await go(page, "activity/logs");
  const help = page.getByRole("button", { name: "说明", exact: true });
  const tip = page.getByRole("tooltip").filter({ hasText: "内存有界脱敏日志" });
  await help.tap();
  await tip.waitFor();
  await help.tap();
  await tip.waitFor({ state: "hidden" });
  await help.press("Enter");
  await tip.waitFor();
  await help.press("Escape");
  await tip.waitFor({ state: "hidden" });
});

test("organizer attention links to the exact unresolved execution", async t => {
  const page = await consolePage(t, {extra:{
    "/api/v1/overview": {counts:{organizer_needs_review:"1"},alerts:[{
      kind:"organizer_needs_review",entity_type:"organizer_execution",
      entity_id:"review-1",entity_name:"电影收件箱",count:"1",
    }]},
    "/api/v1/organizer/executions/review-1": {
      execution_id:"review-1",status:"NEEDS_REVIEW",revision:2,commands:[],steps:[],
    },
  }});
  await page.getByLabel("整理写入待核验 1").waitFor();
  const review = page.getByRole("link",{name:/电影收件箱.*查看核验记录/});
  assert.equal(await review.getAttribute("href"),"#/storage/organizer?execution_id=review-1");
  await review.click();
  await page.getByRole("region",{name:"当前整理执行"}).getByText("review-1").waitFor();
});

test("playback tabs preserve scope across legacy links, settings starts at NAS", async t => {
  const page = await consolePage(t);
  await go(page, "settings/diagnostics?task_id=a&media_server_id=srv-1&sample_id=f1");
  await page.getByRole("heading",{level:1,name:"播放与诊断"}).waitFor();
  const nav = page.getByRole("navigation",{name:"主导航"});
  assert.equal(await nav.locator('[aria-current="page"]').innerText(),"播放与诊断");
  await page.getByRole("tab",{name:"播放监控"}).click();
  await page.waitForURL("**/#/media/diagnostics?task_id=a&server_id=srv-1");
  await page.getByRole("tab",{name:"链路自检"}).click();
  await page.waitForURL("**/#/settings/diagnostics?task_id=a&media_server_id=srv-1");
  await nav.getByText("系统设置").click();
  await page.getByLabel("NAS IP").waitFor();
  await page.getByRole("button",{name:"通知告警",exact:true}).click();
  await page.waitForURL("**/#/settings/notifications");
});

test("overview distinguishes initial failure from stale data and retries safely", async t => {
  let response = {status:502,body:"gateway unavailable"};
  const page = await consolePage(t,{autoLogin:false,handle(req){
    if (req.url().endsWith("/overview")) return response;
  }});
  await page.getByLabel("管理员令牌",{exact:true}).fill("test");
  await page.getByRole("button",{name:"进入控制台"}).click();
  await page.getByText(/首页概况读取失败 · 上游服务暂时不可用/).waitFor();
  assert.equal(await page.getByText("正在加载首页…").count(),0);
  response = undefined;
  await page.getByText("重新读取概况").click();
  const stats = page.getByLabel("入库统计");
  await stats.waitFor();
  response = {status:409,json:{error:{message:"duplicate key violates unique constraint hidden_table"}}};
  await page.getByLabel("刷新数据").click();
  await page.getByText(/保留上次快照 · 内容已变化/).waitFor();
  assert.equal(await page.getByText(/hidden_table|Error:/).count(),0);
  assert.ok(await stats.isVisible());
});

test("empty mount offers recovery without selecting or creating the root", async t => {
  const page = await consolePage(t, { handle(req) {
    if (req.url().includes("/output-directories?")) return {json:{directories:[],truncated:false}};
  }});
  await go(page,"tasks/new");
  await page.getByRole("button",{name:"浏览本地目录"}).click();
  await page.getByText(/未发现可选子目录/).waitFor();
  assert.ok(await page.getByRole("button",{name:"选用当前目录"}).isDisabled());
});

test("first play isolates credentials and evidence across instances", async t => {
  const probes = [];
  const page = await consolePage(t, {viewport:{width:390,height:844},extra:{
    "/api/v1/media-servers":[server("srv-1","主服"),server("srv-2","副服",{path_prefix_map:[]}),server("srv-3","未授权")],
    "/api/v1/sync-tasks/a/servers":[{media_server_id:"srv-1"},{media_server_id:"srv-2"}],
    "/api/v1/sync-tasks/a/diagnostic-samples":[{id:"f1",path:"movie.strm"}],
  },handle(req){
    if (req.url().endsWith("/sync-tasks/a/diagnostics")) {
      probes.push(req.postDataJSON());
      return {json:{checked_at:"2026-12-17T00:00:00Z",checks:[
        {id:"filesystem",status:"FAIL",title:"写入权限",detail:"目录不可写",advice:"检查挂载"},
        {id:"playback",status:"SKIP",title:"直放",detail:"未检查",advice:""},
      ]}};
    }
  }});
  await go(page,"settings/diagnostics?task_id=a&media_server_id=srv-1");
  await page.getByText(/主服 预计读取/).waitFor();
  await page.getByText(/进阶：端到端/).click();
  const toggle = page.getByRole("switch",{name:/附加模拟用户/});
  await toggle.click();
  await page.getByLabel("代理入口地址").fill("http://first.example");
  await page.getByLabel("媒体用户令牌（临时）").fill("test-only");
  const target = page.getByLabel("自检媒体服务器");
  await target.selectOption("srv-2");
  await page.getByText(/没有匹配的挂载目录/).waitFor();
  await toggle.click();
  assert.equal(await page.getByLabel("代理入口地址").inputValue(),"");
  assert.equal(await page.getByLabel("媒体用户令牌（临时）").inputValue(),"");
  await toggle.click();
  await page.getByRole("button",{name:"运行自检"}).click();
  await page.getByText("目录不可写").waitFor();
  assert.equal(await page.getByText("检查同步目录",{exact:true}).getAttribute("href"),"#/tasks/a/settings");
  assert.deepEqual(probes,[{media_server_id:"srv-2",sample_id:"f1"}]);
  await page.getByLabel("用户权限",{exact:true}).selectOption("passed");
  await page.getByLabel("转码回源",{exact:true}).selectOption("blocked");
  const [download] = await Promise.all([page.waitForEvent("download"),page.getByText("导出首播记录").click()]);
  const data = JSON.parse(await readFile(await download.path(),"utf8"));
  assert.equal(data.schema,"vane-first-play-v1");
  assert.deepEqual(data.manual,[
    {id:"permission",result:"passed",reason:null},
    {id:"client",result:null,reason:"pending"},
    {id:"transcode",result:null,reason:"blocked"},
  ]);
  assert.equal(data.checks[1].status,"SKIP");
  assert.doesNotMatch(JSON.stringify(data),/test-only|example|srv-|movie.strm|目录不可写/);
  await target.selectOption("srv-3");
  await page.getByText("前往输出与绑定").waitFor();
  assert.ok(await toggle.isDisabled());
  assert.equal(await page.getByText("导出首播记录").count(),0);
});

test("download shortcuts only select active inboxes of the current account", async t => {
  const writes = [];
  const page = await consolePage(t,{extra:{"/api/v1/organizer/rules":{rules:[
    {...organizerRule,source_dir_id:"9007199254740993"},
    {...organizerRule,id:"other",name:"别的账号",account_id:"other"},
    {...organizerRule,id:"disabled",name:"禁用规则",enabled:false},
  ]}},handle(req){
    if (!req.url().includes("/offline-tasks")) return;
    if (req.method()==="GET") return {json:offlinePage([],1)};
    writes.push(req.postDataJSON());
    return {json:{results:[{success:true}]}};
  }});
  await go(page,"storage/downloads");
  await page.getByRole("button",{name:"添加云下载"}).click();
  const modal=page.getByRole("dialog");
  await modal.getByRole("button",{name:/下载收件箱/}).click();
  assert.equal(await modal.getByText(/别的账号|禁用规则/).count(),0);
  await modal.getByPlaceholder("magnet:?xt=urn:btih:...").fill("magnet:?xt=urn:btih:abc");
  assert.equal(writes.length,0);
  await Promise.all([
    page.waitForResponse(r=>r.url().endsWith("/offline-tasks") && r.request().method()==="POST"),
    modal.getByRole("button",{name:/提交添加/}).click(),
  ]);
  assert.equal(writes[0].wp_path_id,"9007199254740993");
});

test("inbox preserves filters and source focus but drops selections on changed targets", async t=>{
  const rule={...organizerRule,rule_hash:"old",latest_run:{run_id:"op1",stats:{items:3,ready:1}}};
  const group = (id,season)=>({source_id:id,source_name:"同名",videos:[{file_id:id,name:season+".mkv"}]});
  const groups=[group("11","S01"),group("12","S02")];
  const plan={...organizerPlan,rule_hash:"old",naming_groups:groups,execution_supported_item_ids:["ready"],
    items:[organizerPlan.items[0],...groups.map((g,i)=>({...organizerPlan.items[1],source:g,item_id:g.source_id,
      files:[{source:{file_id:g.source_id+"0",relative_path:"Season"+i+"/zh.srt"},subtitle:true,directories:["S0"+(i+1)],target_name:"zh.srt"}]}))]};
  const page=await consolePage(t,{handle(req){
    const path=new URL(req.url()).pathname;
    if(path.endsWith("/organizer/rules")) return {json:{rules:[rule],write_enabled:false}};
    if(path.endsWith("/runs/op1")) return {json:plan};
    if(path.endsWith("/op1/naming")) return {json:{...plan,run_id:"op2",plan_hash:"new"}};
  }});
  await go(page,"storage/organizer");
  const click=name=>page.getByRole("button",{name,exact:true}).click();
  await click("待处理中心");
  await page.getByLabel("搜索待处理来源").fill("同名");
  await page.getByLabel("按异常原因筛选").selectOption("SKIP_TARGET_EXISTS");
  await page.getByText("MUKD-586/S02/zh.srt",{exact:true}).waitFor();
  await page.getByRole("button",{name:"修正命名"}).nth(1).click();
  const input=page.getByLabel("目标文件夹 S02.mkv");
  await input.waitFor();
  assert.ok(await input.evaluate(el=>el===document.activeElement));
  await input.fill("新目标");
  await click("保存为新预演");
  await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="目标文件夹 S02.mkv" && document.activeElement.value!=="新目标");
  await click("返回待处理中心");
  assert.equal(await page.getByLabel("搜索待处理来源").inputValue(),"同名");
  assert.equal(await page.getByLabel("按异常原因筛选").inputValue(),"SKIP_TARGET_EXISTS");
  await click("查看完整预演");
  await click("全选可执行项（1）");
  rule.rule_hash="changed";
  rule.target_dir_path="/Changed";
  await page.getByLabel("刷新数据").click();
  await page.getByText(/旧预演仅供查看/).waitFor();
  assert.equal(await page.getByRole("button",{name:/执行选中整理/}).count(),0);
});

for (const scenario of ["empty","idle","running"]) {
  test("overview 60s polling " + scenario, async t => {
    const run = {id:"active",task_id:"a",mode:"FULL",status:"RUNNING",run_seq:1,
      started_at:"2026-12-06T04:00:00Z",stats:{},failed_dirs:0};
    const page = await consolePage(t, {clock:true, autoLogin:false,
      runs:scenario === "running" ? [run] : [],
      extra:scenario === "empty" ? {"/api/v1/accounts":[],"/api/v1/sync-tasks":[],"/api/v1/media-servers":[]}
        : scenario === "running" ? {
          "/api/v1/overview":{counts:{active_runs:"1",tasks_total:"1",servers_total:"1"}},
          "/api/v1/sync-tasks":[task("a","电影",{summary:{...task("a","电影").summary,active_run:run}})],
        } : {},
    });
    await page.clock.pauseAt(new Date("2026-12-06T04:00:05Z"));
    await page.getByLabel("管理员令牌",{exact:true}).fill("test");
    await page.getByRole("button",{name:"进入控制台"}).click();
    await page.getByText("近期同步运行",{exact:true}).waitFor();
    await page.waitForLoadState("networkidle");
    const counts = {};
    const pending = new Set();
    let peak = 0, failures = 0;
    page.on("request", req => {
      const path = new URL(req.url()).pathname;
      if (!path.startsWith("/api/")) return;
      counts[path] = (counts[path] || 0) + 1;
      pending.add(req);
      peak = Math.max(peak,pending.size);
    });
    page.on("requestfinished", req => pending.delete(req));
    page.on("requestfailed", req => { if (pending.delete(req)) failures++; });
    page.on("response", res => { if (pending.has(res.request()) && !res.ok()) failures++; });
    for (let i=0;i<6;i++) {
      const done = page.waitForResponse(r => r.url().endsWith("/overview"));
      await page.clock.runFor(10000);
      await done;
      await page.waitForLoadState("networkidle");
    }
    t.diagnostic(JSON.stringify({scenario,counts,peak,failures}));
    assert.equal(failures,0);
    assert.equal(counts["/api/v1/overview"],6);
    for (const config of ["settings/nas","settings/115","media-servers"])
      assert.equal(counts["/api/v1/"+config] ?? 0,0);
    await Promise.all([
      page.waitForResponse(r=>r.url().endsWith("/settings/nas")),
      page.evaluate(()=>dispatchEvent(new Event("vane:refresh"))),
    ]);
  });
}

test("terminal request detail stops polling and manual refresh still works", async t=>{
  let reads=0;
  const page=await consolePage(t,{clock:true,handle(req){
    if(req.url().endsWith("/library-requests/finished")){
      reads++;
      return {json:{request:{request_id:"finished",task_id:"a",directory_id:"123",source:"manual",state:"succeeded",actions:"upsert"},run:null}};
    }
  }});
  await go(page,"tasks/a/sync?request_id=finished");
  await page.getByLabel("入库请求详情").getByText("已完成",{exact:true}).waitFor();
  const before=reads;
  await page.clock.runFor(9000);
  await page.waitForLoadState("networkidle");
  assert.equal(reads,before);
  await Promise.all([
    page.waitForResponse(r=>r.url().endsWith("/library-requests/finished")),
    page.evaluate(()=>dispatchEvent(new Event("vane:refresh"))),
  ]);
  assert.equal(reads,before+1);
});

test("managed file paging clears previous repair selection", async t=>{
  const page=await consolePage(t,{handle(req){
    const url=new URL(req.url());
    if(url.pathname==="/api/v1/media-files") return {json:url.searchParams.has("after")
      ? {items:[managedFile("second")],next:null} : {items:[managedFile("first")],next:"second"}};
  }});
  await go(page,"activity/files?task_id=a");
  await page.getByLabel("选择 first.mkv").check();
  await page.getByText("重试选中 (1)").waitFor();
  await page.getByRole("button",{name:"下一页",exact:true}).click();
  await page.getByLabel("选择 second.mkv").waitFor();
  assert.equal(await page.getByText(/重试选中/).count(),0);
});

test("recovery directs failed checks to their owner and refuses mismatched evidence",async t=>{
  const page=await consolePage(t,{extra:{"/api/v1/overview":{recovery:{held:true,epoch:"current"}}},handle(req){
    if(req.url().endsWith("/recovery/review"))return {json:{epoch:"old",ready:true,evidence_hash:"stale",
      blockers:{credential_preparations:1},issues:[{kind:"task",id:"a"},{kind:"account",id:"acct"},{kind:"organizer_rule",id:"r1"}]}};
  }});
  await page.getByText("核验恢复状态",{exact:true}).click();
  await page.getByText(/核对尝试和完成回执/).waitFor();
  for(const [label,path] of [["检查同步目录和媒体绑定","tasks/a/media"],["检查原账号身份和授权","storage/sources/acct?tab=auth"],["检查收件箱和归档目录","storage/organizer"]]){
    assert.equal(await page.getByRole("link",{name:label}).getAttribute("href"),"#/"+path);
  }
  assert.equal(await page.getByText("确认开放后台写入").count(),0);
});

test("task list uses only active run summaries through pause, stop and completion", async (t) => {
  const row = task("a", "电影");
  const writes = [];
  const details = [];
  const page = await consolePage(t, {
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/sync-tasks") return { json: [row] };
      if (path.startsWith("/api/v1/sync-runs/")) {
        if (req.method() === "POST") {
          writes.push(path);
          row.summary.active_run.cancel_requested = true;
          return { status: 204 };
        }
        details.push(path);
      }
    },
  });
  await go(page, "tasks");
  const article = page.getByRole("article").filter({ hasText: "电影" });
  const stop = article.getByRole("button", { name: "停止", exact: true });
  await article.waitFor();
  assert.equal(await stop.count(), 0);

  row.summary.active_run = {
    id: "current", run_seq: 7, mode: "FULL", status: "RUNNING",
    cancel_requested: false, started_at: "2026-12-18T12:00:00Z",
  };
  await page.reload();
  await article.getByText("运行中", { exact: true }).waitFor();
  assert.ok(await stop.isEnabled());

  row.summary.active_run.status = "PAUSED_COOLDOWN";
  await page.reload();
  await article.getByText("冷却后续扫", { exact: true }).waitFor();
  await stop.click();
  await page.getByRole("dialog").getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("停止请求已受理，等待当前操作完成").waitFor();
  await page.reload();
  const stopping = article.getByRole("button", { name: "正在停止…" });
  await stopping.waitFor();
  assert.ok(await stopping.isDisabled());
  assert.deepEqual(writes, ["/api/v1/sync-runs/current/cancel"]);

  row.summary.active_run = null;
  await page.reload();
  await article.waitFor();
  assert.equal(await stop.count(), 0);
  assert.equal(await stopping.count(), 0);
  assert.equal(await article.getByText(/运行中|冷却后续扫/).count(), 0);
  assert.deepEqual(details, []);
});
