import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { test } from "node:test";
import { chromium } from "playwright-core";

test("restored database pause latch requires explicit confirmation to resume scheduling", async (t) => {
  const recovery = { held: true, mode: "recovery", prepared_at: "2026-12-20T00:00:00Z", admitted_at: null };
  const calls = [];
  const page = await consolePage(t, {
    viewport: { width: 390, height: 844 },
    extra: { "/api/v1/overview": { recovery } },
    handle: (req) => {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/recovery/admit") {
        calls.push(req.postDataJSON());
        recovery.held = false;
        recovery.mode = "maintenance";
        return { status: 204 };
      }
      if (path === "/api/v1/recovery/pause") {
        calls.push("pause");
        recovery.held = true;
        return { json: { recovery } };
      }
    },
  });
  await go(page, "overview");
  await page.getByText("备份恢复暂停保护", { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  await page.getByRole("button", { name: "确认恢复后台调度", exact: true }).click();
  assert.equal(calls.length, 0);
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("checkbox").check();
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("备份恢复暂停保护", { exact: true }).waitFor({ state: "detached" });
  assert.deepEqual(calls, [{ acknowledge_current_state: true }]);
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
    bound_servers: [{ id: "srv-1", name: "nas-emby", server_kind: "EMBY", enabled: true }],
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

const registeredDriver = {
  driver_kind:"115",
  capabilities:{sync:true,incremental:true,events:true,device_login:true,combined_login:true,profile:true,offline_download:true,organizer:true},
};
const account = (id, name, fields = {}) => ({
  ...registeredDriver,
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
  automatic_pending: 0, automatic_warmed: 0, automatic_skipped: 0, automatic_failed: 0,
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
    "/api/v1/drivers": [registeredDriver],
    "/api/v1/accounts": [account("acct", "主 115")],
    "/api/v1/organizer/rules": { rules: [], write_enabled: false, write_block_reason: "driver_write_unsupported" },
    "/api/v1/settings/nas": {ip:"192.168.1.10",base:"http://192.168.1.10:19798",strict:false,proxy_port:8097},
    "/api/v1/settings/nas/strm-migration/jobs/latest": { job: null },
    "/api/v1/api-keys": [],
    "/api/v1/settings/115": { app_id: "100197369", source: "database" },
    "/api/v1/settings/policies": policySettings(),
    "/api/v1/media-servers": [server("srv-1", "nas-emby")],
    "/api/v1/media-servers/srv-1/libraries": [{id:"cinema",name:"电影库",locations:["/media"]}],
    "/api/v1/sync-tasks": tasks,
    "/api/v1/sync-runs": runs,
    "/api/v1/pending-deletes": pending,
    "/api/v1/playback-stats": { items: [] },
    "/api/v1/playback-diagnostics": { remaining_secs: 0, capacity: 200, rows: [] },
    "/api/v1/playback-failures": {
      items: [],
      next_before: null,
      sources: [],
      scope: "recent_memory",
      as_of: "2026-12-06T04:00:00Z",
      window_start: "2026-12-06T03:00:00Z",
      summary: { redirects: 8, transcodes: 2, failures: 0, affected_nodes: 0, affected_servers: 0, affected_tasks: 0, by_stage: {}, by_status: {}, latest_at: null },
    },
    "/api/v1/logs": { items: [], next_before: null, scope: "recent_memory", sources: [] },
    "/api/v1/overview/metrics": {videos:"42",accounts:[{id:"acct",name:"主 115",active:true,events:true}],redirects:"85",transcodes:"21"},
    "/api/v1/overview/recent": {videos:[], downloads:[], organizing:[]},
    "/api/v1/media-files": { items: [], next: null },
    "/api/v1/sync-tasks/a/servers": [{ media_server_id: "srv-1", library_id: null }],
    "/api/v1/sync-tasks/a/media-refresh": { items: [], next: null },
    "/api/v1/sync-tasks/a/prewarm": prewarm(),
    "/api/v1/sync-tasks/a/events": { items: [] },
    "/api/v1/sync-tasks/a/library-requests": { items: [], next_cursor: null },
    "/api/v1/sync-tasks/a/diagnostic-samples": [],
    "/api/v1/sync-tasks/a/webhook-clients": [],
    "/api/v1/sync-tasks/b/webhook-clients": [],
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
    await page.getByText(/^(最近影片|常用操作|连接你的网盘|管理网盘账号|备份恢复暂停保护|日常维护暂停中)$/).first().waitFor();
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
  await page.getByRole("heading", { name: "最近影片", exact: true }).waitFor();

  await page.reload();
  await page.getByRole("heading", { name: "最近影片", exact: true }).waitFor();
  const keys = await page.evaluate(() => ({
    local: Object.keys(localStorage),
    session: Object.keys(sessionStorage),
  }));
  assert.ok(keys.local.every((k) => k === "vane_theme"));
  assert.deepEqual(keys.session, []);

  await page.getByRole("button", { name: "退出" }).click();
  await page.getByRole("heading", { name: "登录控制台", exact: true }).waitFor();
});

test("replacing and revoking a session updates the other tab", async t => {
  const page = await consolePage(t, { autoLogin: false });
  const other = await page.context().newPage();
  other.setDefaultTimeout(5000);
  await other.goto(page.url());
  await other.getByLabel("管理员令牌", { exact: true }).waitFor();
  await page.getByLabel("管理员令牌", { exact: true }).fill("test");
  await page.getByRole("button", { name: "进入控制台" }).click();
  await other.getByRole("heading", { name: "最近影片" }).waitFor();
  await other.getByRole("button", { name: "退出" }).click();
  await page.getByText(/此浏览器会话已在其他页面退出/).waitFor();
  await page.getByLabel("管理员令牌", { exact: true }).waitFor();
});

test("drive cards wait for explicit file management before listing the root", async t => {
  const reads = [];
  const root = { id: "0", name: "", path: "/" };
  const page = await consolePage(t, {
    handle(req) {
      const url = new URL(req.url());
      if (url.pathname.endsWith("/directories")) {
        reads.push([req.method(), url.pathname, url.searchParams.get("parent_id")]);
        return { json: { current: root, breadcrumbs: [root], directories: [
          { id: "10", name: "示例目录", path: "/示例目录" },
        ], files: [], next_offset: null } };
      }
    },
  });
  assert.deepEqual(reads, []);
  await page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: "网盘", exact: true }).click();
  const manage = page.getByRole("link", { name: "文件管理", exact: true });
  await manage.waitFor();
  await page.getByLabel("刷新数据").click();
  await page.waitForLoadState("networkidle");
  assert.deepEqual(reads, []);
  await manage.click();
  await page.getByRole("button", { name: "示例目录", exact: true }).waitFor();
  await page.goBack();
  await manage.waitFor();
  assert.deepEqual(reads, [["GET", "/api/v1/accounts/acct/directories", "0"]]);
});

test("Daily navigation, account tabs, current routes and Cmd+K palette work cleanly", async (t) => {
  const page = await consolePage(t);
  const navButtons = await page.locator("nav[aria-label='主导航'] button").allTextContents();
  assert.deepEqual(navButtons.map(s => s.replace(/[0-9!]+$/, "")), [
    "首页", "网盘", "云下载", "同步目录", "整理", "活动记录", "设置",
  ]);
  const nav = page.getByRole("navigation", { name: "主导航" });
  for (const [name, heading] of [["整理", "收件箱与整理策略"], ["云下载", "下载账号"]]) {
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
  await page.getByRole("heading", { name: "最近影片" }).waitFor();
  await page.keyboard.press("Control+k");
  const palette = page.getByRole("dialog", { name: "快捷命令面板" });
  await palette.waitFor();
  await palette.getByPlaceholder("搜索影片、同步目录、账号或功能…").fill("部署自检");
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

async function selectMovieDirectory(page) {
  const movies = {id:"9007199254740993",name:"Movies",path:"/Movies"};
  await page.route("**/accounts/acct/directories**", route => route.fulfill({json:{
    current:movies,breadcrumbs:[{id:"0",name:"",path:"/"},movies],directories:[],next_offset:null,
  }}));
  assert.equal(await page.getByLabel("远端根路径",{exact:true}).inputValue(),"");
  await page.getByRole("button",{name:"浏览目录",exact:true}).click();
  await page.getByRole("button",{name:"选择当前目录",exact:true}).click();
  assert.equal(await page.getByLabel("本地输出目录（容器内路径）",{exact:true}).inputValue(),"/media/Movies");
}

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
  await selectMovieDirectory(page);
  await page.getByLabel("同步目录名称", { exact: true }).fill("新电影库");
  await page.getByLabel("本地输出目录（容器内路径）", { exact: true }).fill("/media/NewMovies");
  assert.equal(await page.getByText(/当前选择整个网盘/).count(),0);
  await page.getByRole("switch",{name:/创建后自检/}).click();
  await page.getByRole("tab",{name:"同步内容",exact:true}).click();
  await page.getByLabel("同步内容",{exact:true}).selectOption("all");
  await page.getByRole("tab",{name:"媒体库",exact:true}).click();
  const binding = page.getByRole("switch",{name:/nas-emby/});
  assert.equal(await binding.isChecked(), false);
  await binding.click();
  assert.ok(await page.getByRole("button",{name:"创建同步目录"}).isDisabled());
  assert.equal(await page.getByText(/建议先生成 STRM/).count(), 0);
  await page.getByLabel("绑定媒体库 nas-emby").selectOption("cinema");
  await page.locator("summary").filter({hasText:"播放预热"}).click();
  assert.equal(await page.getByRole("switch",{name:/开启新入库视频自动预热/}).isChecked(), true);
  await page.getByRole("button", { name: "创建同步目录" }).click();
  await page.getByRole("status").filter({ hasText: "同步目录已创建" }).waitFor();

  assert.equal(calls.length, 2);
  assert.equal(calls[0][1], "/api/v1/sync-tasks");
  for (const key of ["download_nfo","download_images","download_subtitles"]) assert.equal(calls[0][2].sync_options[key],true);
  assert.equal(calls[1][1], "/api/v1/sync-tasks/new-id/servers");
  assert.deepEqual(calls[1][2], [{ media_server_id: "srv-1", library_id: "cinema" }]);
  assert.deepEqual(calls[0][2].prewarm, {auto_new: true, enabled: false});
});

test("mobile task form keeps binding changes when leaving is cancelled", async (t) => {
  const page = await consolePage(t, { viewport: { width: 390, height: 844 } });
  await go(page, "tasks/new");
  await page.getByRole("tab",{name:"媒体库",exact:true}).click();
  const toggle = page.getByRole("switch", { name: /nas-emby/ });
  await toggle.waitFor();
  assert.equal(await toggle.isChecked(), false);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  await page.screenshot({ path: new URL("../../target/web-console-review/create-390.png", import.meta.url).pathname, fullPage: true, animations: "disabled" });
  await toggle.click();
  await page.getByRole("navigation", { name: "底部导航" }).getByRole("button",{name:"添加下载"}).click();
  const dialog = page.getByRole("dialog", {name:"添加云下载任务"});
  await dialog.getByRole("textbox").fill("magnet:?xt=urn:btih:abc");
  await page.keyboard.press("Escape");
  assert.equal(new URL(page.url()).hash, "#/tasks/new");
  assert.equal(await toggle.isChecked(), true);
  await page.getByRole("button", { name: "返回同步目录列表" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "取消" }).click();
  assert.equal(await toggle.isChecked(), true);
});

test("disabled sole server is not preselected for new tasks", async (t) => {
  const page = await consolePage(t, { extra: { "/api/v1/media-servers": [server("off", "未启用服务器", { enabled: false })] } });
  await go(page, "tasks/new");
  await page.getByRole("tab",{name:"媒体库",exact:true}).click();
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
  await page.getByRole("tab",{name:"同步内容",exact:true}).click();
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
    source:"database", version:"v1", value:{enabled:false,format:"telegram",url_configured:true,recipient_configured:true,notify_sync_completed:false,notify_organizer_completed:false},
  }});
  const page = await consolePage(t,{handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/settings/policies") return {json:settings};
    if (path === "/api/v1/settings/policies/notifications" && req.method()==="PUT") {
      calls.push({path,body:req.postDataJSON()});
      settings = policySettings({notifications:{source:"database",version:"v2",value:{enabled:true,format:"telegram",url_configured:true,recipient_configured:true,notify_sync_completed:true,notify_organizer_completed:true}}});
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
  await page.getByRole("switch",{name:"入库完成通知"}).click();
  await page.getByRole("switch",{name:"整理归档完成通知"}).click();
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
  assert.equal(calls[0].body.value.notify_sync_completed,true);
  assert.equal(calls[0].body.value.notify_organizer_completed,true);
  assert.equal(calls[1].body.expected_version,"v2");
  assert.equal(await page.getByLabel("Telegram 聊天 ID").inputValue(),"");
  assert.equal(await page.evaluate(()=>document.body.innerText.includes("notify.example")),false);
});

test("settings omit empty proxy panel and reveal individual maintenance instructions", async (t) => {
  const page = await consolePage(t, { viewport: { width: 390, height: 844 } });
  await go(page, "settings/notifications");
  const nav = page.getByRole("navigation", { name: "系统设置导航" });
  await page.getByRole("button",{name:"‹ 设置"}).click();
  assert.equal(await nav.getByRole("button").count(), 10);
  await nav.getByRole("button", { name: "系统与维护" }).click();
  await page.waitForURL("**/#/settings/nodes");
  await page.getByRole("heading",{name:"核心服务状态"}).waitFor();
  assert.equal(await page.getByRole("heading", { name: "活跃代理节点" }).count(), 0);
  await go(page, "settings/reference");
  await page.getByRole("tab", { name: "运维与备份参考", selected:true }).waitFor();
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
  await page.getByRole("tab",{name:"同步内容",exact:true}).click();
  await page.getByText("自定义过滤",{exact:true}).click();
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
  await modal.getByLabel("账号名称").waitFor();
  assert.ok(await modal.getByRole("checkbox", {name:/开启事件同步/}).isChecked());
  assert.equal(await modal.getByText(/App ID|100197369/).count(), 0);
  assert.equal(appSetting.app_id, "100197369");
  await modal.getByRole("button", { name: "关闭" }).click();

  await go(page,"settings");
  await page.getByRole("button", { name: "驱动配置" }).click();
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
      "/api/v1/api-keys": [
        {id:"one",name:"投递",enabled:true,push:{account_id:"acct",target:"sync:a"}},
        {id:"two",name:"其他账号",enabled:true,push:{account_id:"acct-2",target:"sync:b"}},
        {id:"old",name:"已撤销",enabled:false,push:{account_id:"acct",target:"inbox:c"}},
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

  // Only the active account’s restricted destinations belong in the script helper.
  await page.getByRole("button", { name: "脚本接入参数" }).click();
  const drawer = page.getByRole("dialog");
  await drawer.getByText("http://127.0.0.1/api/v1/push/downloads", { exact: true }).waitFor();
  const target = drawer.getByLabel("脚本推送目标");
  await target.selectOption("one");
  assert.equal(await target.locator("option").count(), 2);
  const script = await drawer.locator("pre").innerText();
  assert.match(script, /Bearer <VANE_PUSH_KEY>/);
  assert.match(script, /target: "sync:a"/);
  assert.match(script, /Idempotency-Key/);
  assert.doesNotMatch(script, /VANE_ADMIN_TOKEN|wp_path_id|offline-tasks/);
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
    pending: [{ id: "p1", task_id: "a", media_file_id:"f1",local_rel_path: "Old/Movie.strm", file_id: "9007199254740993" }],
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
  await page.getByRole("button",{name:"查看文件进度"}).click();
  await drawer.getByText("本地缺失", {exact:true}).waitFor();
  await drawer.getByRole("button",{name:"关闭"}).click();
  assert.equal(await page.getByRole("button",{name:"批准删除 (0)"}).isDisabled(),true);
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
          id: "fail-1", media_file_id:"f1", node_id: "core-local", at: "2026-12-06T03:55:00Z", status: 404,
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
  assert.equal(await drawer.getByRole("link",{name:"进入部署自检"}).getAttribute("href"),"#/settings/diagnostics?task_id=a&media_server_id=srv-1&sample_id=f1");
  await drawer.getByRole("button",{name:"查看文件进度"}).waitFor();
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
  assert.equal(await page.getByLabel("任务专用调用凭据").inputValue(), "wrong-scoped-token");
  await page.getByRole("button", { name: "清空凭据", exact: true }).click();
  assert.equal(await page.getByLabel("任务专用调用凭据").inputValue(), "");
  assert.equal(await page.getByLabel("幂等键").inputValue(), "saved-event-key");
  assert.equal(await page.getByLabel("管理员令牌").count(), 0, "webhook 401 must not log out admin");
});

test("all workspaces and storage destinations fit 390px and 1440px in light and dark themes under strict CSP", async (t) => {
  const root = { id: "0", name: "", path: "/" };
  const conflict = managedFile("f1", { status: "CONFLICT_CREATE", remote_rel_path: "电影/示例影片.mkv" });
  const page = await consolePage(t, {
    extra: {
      "/api/v1/overview/recent":{videos:[{id:"v2",task_id:"a",path:"示例影片.strm",library:"电影",created_at:"2026-12-06T03:50:01Z"}],downloads:[],organizing:[]},
      "/api/v1/media-files": { items: [conflict], next: null },
      "/api/v1/accounts/acct/directories": {
        current: root, breadcrumbs: [root], directories: [{ id: "10", name: "示例目录", path: "/示例目录" }],
        files: [], next_offset: null,
      },
    },
    runs: [{
      id: "r1", task_id: "a", mode: "EVENT", status: "COMPLETED", run_seq: 12,
      failed_dirs: 0, stats: { dirs: 2, created: 1 },
      started_at: "2026-12-06T03:50:00Z", finished_at: "2026-12-06T03:50:04Z", error_summary: null,
    }],
  });
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  const routes = ["overview", "tasks", "tasks/new", "tasks/a/sync", "tasks/a/media", "storage/files", "activity/files", "media/diagnostics", "storage/sources", "storage/downloads", "storage/organizer", "storage/drivers", "media/servers", "activity", "activity/logs", "activity/runs", "settings/notifications"];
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
        if (route === "storage/files") await page.getByRole("button", { name: "示例目录", exact: true }).waitFor();
        if (route === "activity/files") await page.locator("tr").filter({ hasText: conflict.remote_rel_path }).waitFor();
        if (["tasks", "tasks/new", "settings/notifications", "storage/files", "storage/sources",
          "storage/organizer", "activity", "activity/logs", "media/servers", "activity/files", "media/diagnostics"].includes(route)) {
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
  draft:true,
  run_id: "op1", rule_id: "org1", plan_hash: "a".repeat(64), write_enabled: false,
  items: [
    { item_id: "ready", source: { source_id: "90", source_name: "ABP-123-ch", is_dir: true }, status: "READY", folder_name: "ABP-123", files: [{ source: { file_id: "100", relative_path: "ABP-123-ch/ABP-123-ch.mp4", size_bytes: "9007199254740993" }, target_name: "ABP-123-C.mp4", subtitle: false }], cleanup: [{ file_id: "101", relative_path: "ABP-123-ch/readme.txt", is_dir: false, size_bytes: "100" }], remove_source_dir: true },
    { item_id: "skip", source: { source_id: "102", source_name: "MUKD-586.mp4", is_dir: false }, status: "SKIP_TARGET_EXISTS", folder_name: "MUKD-586", files: [], cleanup: [], remove_source_dir: false },
  ],
};

test("inbox shares a policy without inheriting its target or automatic permission", async t => {
  const policy = {...organizerRule, id:"policy", name:"电影", manual:true, source_dir_id:"",source_dir_path:"",config:organizerConfig};
  const page = await consolePage(t, {extra:{"/api/v1/organizer/rules": {rules:[policy],write_enabled:false}}});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"新增收件箱",exact:true}).click();
  const editor=page.getByRole("dialog",{name:"新增收件箱"});
  await editor.getByLabel("收件箱整理策略").selectOption("policy");
  assert.equal(await editor.getByLabel("归档目标目录路径").inputValue(),"");
  assert.equal(await editor.getByRole("switch",{name:/自动归档/}).isChecked(),false);
  await editor.getByText(/沿用共享策略/).waitFor();
  await editor.getByLabel("收件箱整理策略").selectOption("");
  await editor.getByText(/视频筛选 ·/).waitFor();
});

test("new organizer rules summarize defaults and keep management separate", async (t) => {
  const page = await consolePage(t, {
    viewport: { width: 390, height: 844 },
    extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false } },
  });
  await go(page, "storage/organizer");
  await page.getByText("管理收件箱", { exact: true }).waitFor();
  const retire = page.getByRole("button", { name: "退役收件箱", exact: true });
  assert.equal(await retire.isVisible(), false);
  await page.getByText("管理收件箱", { exact: true }).click();
  await retire.waitFor();
  await page.getByRole("button", { name: "新增收件箱", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "新增收件箱" });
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
  assert.equal(await schedule.count(), 0);
  assert.equal(await automatic.isChecked(), false);
  await automatic.check();
  assert.equal(await automatic.isChecked(), true);
  await automatic.uncheck();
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
  await page.getByRole("heading", { name: "收件箱与整理策略" }).waitFor();
  await page.getByRole("button", { name: "编辑", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "编辑收件箱" });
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
  await editor.getByLabel("收件箱名称", { exact: true }).fill("新的收件箱");
  await editor.getByLabel("杂项清理方式", { exact: true }).selectOption("KEEP");
  await editor.getByRole("button", { name: "保存收件箱" }).click();
  await editor.waitFor({ state: "hidden" });
  const saved = requests.find(r => r.method === "PATCH");
  assert.equal(saved.path, "/api/v1/organizer/rules/org1");
  assert.equal(saved.body.config.min_video_bytes, 52428800);
  assert.equal(saved.body.config.cleanup_mode, "KEEP");
  assert.equal(saved.body.config.version, 2);
  assert.equal(saved.body.config.filename_pipeline.steps[1].operation.replacement, "-字幕");
  assert.equal("preserve_suffixes" in saved.body.config, false);
  await page.getByRole("button", { name: "直接核对执行计划" }).click();
  await page.getByRole("heading", { name: "核对整理结果" }).waitFor();
  const panel = page.getByRole("region", { name: "预演结果" });
  await page.locator('[aria-label="预演结果"]:focus').waitFor();
  assert.equal(await panel.getByText("命名候选", { exact: true }).count(), 0);
  assert.equal(await panel.getByText(/计划 ID：/).isVisible(), false);
  await panel.getByText(/确认执行后才会保存记录/).waitFor();
  const selection = page.getByLabel("选择 ABP-123-ch", { exact: true });
  assert.equal(await selection.isDisabled(), true);
  assert.equal(await page.getByLabel("选择 MUKD-586.mp4").isDisabled(), true);
  assert.equal(await page.getByRole("button", { name: "执行选中整理（0）" }).isDisabled(), true);
  await page.getByRole("button", { name: "查看杂项" }).click();
  await page.getByRole("dialog", { name: "拟清理的杂项" }).waitFor();
  await page.getByText("ABP-123-ch/readme.txt", { exact: true }).waitFor();
  assert.equal(requests.some((r) => r.path.endsWith("/execute")), false);
});

test("organizer recheck failure clears the previous executable plan", async (t) => {
  let scans = 0;
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: true } },
    handle: async req => {
      if (new URL(req.url()).pathname.endsWith("/plan")) return ++scans === 1
        ? { json: organizerPlan } : { status: 409, json: { error: "来源已变化" } };
    },
  });
  await go(page, "storage/organizer");
  const check = page.getByRole("button", {name:"直接核对执行计划"});
  await check.click();
  const panel = page.getByRole("region", {name:"预演结果"});
  await panel.waitFor();
  await check.click();
  await page.getByRole("alert").first().waitFor();
  assert.equal(await panel.count(), 0);
  assert.equal(scans, 2);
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
      await page.getByRole("button", { name: "直接核对执行计划" }).click();
      await page.getByRole("heading", { name: "核对整理结果" }).waitFor();
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
      await page.screenshot({ path: new URL(`../../target/web-console-review/organizer-${width}-${theme}.png`, import.meta.url).pathname, fullPage: false, animations: "disabled" });
      await page.getByRole("button", { name: "编辑", exact: true }).click();
      const editor = page.getByRole("dialog", { name: "编辑收件箱" });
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
  const editor = page.getByRole("dialog", { name: "编辑收件箱" });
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
  await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
  assert.deepEqual(requests.at(-1).config.filename_pipeline, { input: "VIDEO_STEM", steps: [] });
  assert.deepEqual(requests.at(-1).config.folder_pipeline, { input: "DIRECTORY_NAME", steps: [] });
  assert.equal(requests.at(-1).config.folder_fallback_to_directory, false);
  await editor.getByRole("button", { name: "按编号整理", exact: true }).click();
  await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
  assert.equal(requests.at(-1).config.filename_pipeline.steps.length, 11);
  assert.equal(requests.at(-1).config.folder_pipeline.steps.length, 4);
  assert.equal(requests.at(-1).config.cleanup_mode, "DELETE");
  assert.equal(requests.at(-1).config.folder_fallback_to_directory, true);
  await editor.getByRole("button", { name: "番号多版本", exact: true }).click();
  await editor.getByText("ABP-123-C.mp4", { exact: true }).waitFor();
  assert.equal(requests.at(-1).config.filename_pipeline.steps.at(-1).name, "分隔版本");
  assert.equal(requests.at(-1).config.cleanup_mode, "DELETE");
  for (const [label, layout] of [["剧集 / 动漫", "SEASONS"], ["原名直通", "PRESERVE"], ["轻度清洗", "PRESERVE"], ["电影多版本", undefined]]) {
    await editor.getByRole("button", { name: label, exact: true }).click();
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
    steps: [{ status: "RECEIVED", accepted: true, created_id: "9007199254740993", observed_mtime: null }, { status: "PENDING", accepted: false, created_id: null, observed_mtime: null }, { status: "PENDING", accepted: false, created_id: null, observed_mtime: null }],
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
        { request_id: "request1", directory: { step_index: 0, directory_id: "9007199254740993", name: "ABP-123", absolute_path: "/Archive/ABP-123" }, task: { task_id: "a", root_id: "20", root_path: "/Archive", relative_path: "ABP-123" }, status: "ACCEPTED", issue_code: null, sync_run: { id: "sync1", status: "COMPLETED", archived: true } },
        { request_id: "request2", directory: { step_index: 3, directory_id: "9007199254740994", name: "MUKD-586", absolute_path: "/Archive/MUKD-586" }, task: { task_id: "a", root_id: "20", root_path: "/Archive", relative_path: "MUKD-586" }, status: "PENDING", issue_code: "task_disabled", sync_run: null },
      ] } : { captured: false, next_step: null, items: [] } };
      if (path === "/api/v1/organizer/executions/exec1") return { json: current };
    },
  });
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"直接核对执行计划"}).click();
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
  await page.getByText("已核验 0 / 3 步 · 已受理待核验 1 步 · 修订 3",{exact:true}).waitFor();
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
  await sync.getByText("同步已完成 · 同步任务已删除", {exact:true}).waitFor();
  assert.equal(await sync.getByRole("link", { name: /查看同步运行/ }).count(), 0);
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
      if (path === "/api/v1/sync-tasks") return { json: [] };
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
  await page.getByRole("button", { name: "直接核对执行计划" }).click();
  await page.getByText("所选视频和字幕都须非空并具有 SHA1", { exact: true }).waitFor();
  await page.getByLabel("选择 collection", { exact: true }).check();
  await page.getByText("已选 1 项，拟移动 2 个视频、2 个字幕。杂项与原目录全部保留。", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "执行选中整理（1）" }).isDisabled(), true);
  assert.equal(requests.length, 0);
  enabled = true;
  await page.reload();
  await page.getByRole("tab",{name:"收件箱",exact:true}).waitFor();
  await page.getByRole("button", { name: "直接核对执行计划" }).click();
  await page.getByLabel("选择 collection", { exact: true }).check();
  assert.equal(await page.getByRole("button", { name: "执行选中整理（1）" }).isEnabled(), true);
  assert.equal(await page.getByLabel("选择 missing-identity", { exact: true }).isDisabled(), true);
  await page.getByRole("button", {name:"清空选择", exact:true}).click();
  assert.equal(await page.getByLabel("选择 collection", { exact:true }).isChecked(), false);
  await page.getByRole("button", {name:"全选可执行项（1）"}).click();
  assert.equal(await page.getByLabel("选择 collection", { exact:true }).isChecked(), true);
  await page.getByText("collection/part1.MKV", {exact:true}).waitFor();
  for (const target of ["part1.MKV", "part1.chs.SRT", "part2.mp4", "part2.en.ass"]) {
    await page.locator("span.font-medium").filter({hasText:target}).first().waitFor();
  }
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: width === 390 ? 844 : 1000 });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
    await page.screenshot({ path: new URL(`../../target/web-console-review/organizer-formats-${width}.png`, import.meta.url).pathname, fullPage: true, animations: "disabled" });
  }
  await page.getByRole("button", { name: "执行选中整理（1）" }).click();
  await page.getByText("执行选中的 1 项整理，移动 2 个视频、2 个字幕至 /Archive 并按预演改名？杂项和原目录全部保留。仅整理 · 归档目标不在同步范围内", { exact: false }).waitFor();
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
  await page.getByRole("button", { name: "直接核对执行计划", exact: true }).click();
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
  await sync.getByText(/本次仅整理，未提交入库/).waitFor();
  assert.equal(await sync.getByRole("link",{name:"同步目录",exact:true}).getAttribute("href"),"#/tasks");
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
  await page.getByRole("button", { name: "直接核对执行计划", exact: true }).click();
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
  assert.equal(await page.getByRole("button",{name:"直接核对执行计划",exact:true}).isDisabled(),true);
  assert.equal(await page.getByRole("button",{name:"退役收件箱",exact:true}).count(),0);
  assert.equal(await page.getByRole("button",{name:"启用收件箱",exact:true}).count(),0);
  assert.equal(await page.getByRole("button",{name:"执行记录",exact:true}).isEnabled(),true);
  await page.screenshot({path:new URL("../../target/web-console-review/lifecycle-retired-rule.png",import.meta.url).pathname,fullPage:true,animations:"disabled"});
});

test("explicit disposition submits the displayed revision and hash for both cancelled and in-flight executions", async (t) => {
  for (const state of [
    { id: "close-ui", status: "CANCELLED", failure: null, step0: "VERIFIED", step1: "PENDING" },
    { id: "review-ui", status: "NEEDS_REVIEW", failure: "uncertain_write", step0: "IN_FLIGHT", step1: "PENDING" },
  ]) {
    const e={execution_id:state.id,preview_run_id:"p1",rule_id:"org1",plan_hash:organizerPlan.plan_hash,environment:"OPEN115",revision:"7",journal_hash:"a".repeat(64),status:state.status,cancel_requested:true,selected_item_ids:["i1"],failure:state.failure,write_enabled:false,rule_active:false,steps:[{status:state.step0,created_id:"90"},{status:state.step1,created_id:null}],commands:[{kind:"CREATE_DIRECTORY",parent_id:"20",name:"ABP-123"},{kind:"MOVE_TO_TRASH",file_id:"50",trash_dir_id:"30"}]};
    const posts=[];
    const page=await consolePage(t,{extra:{"/api/v1/organizer/rules":{rules:[{...organizerRule,config:organizerConfig}],write_enabled:false}},handle:(req)=>{
      const url=new URL(req.url()); const method=req.method(); const body=method === "GET" ? null : req.postDataJSON();
      if(url.pathname.endsWith("/plan")) return {json:{...organizerPlan,execution:e,cleanup_mode:"MOVE_TO_TRASH_DIR"}};
      if(url.pathname === `/api/v1/organizer/executions/${state.id}/disposition` && method === "POST") {posts.push(body);e.disposition={kind:"abandon_remaining",closed_revision:8};e.revision="8";return {json:e};}
      if(url.pathname === `/api/v1/organizer/executions/${state.id}`) return {json:e};
    }});
    await go(page,"storage/organizer");
    await page.getByRole("button",{name:"直接核对执行计划",exact:true}).click();
    await page.getByRole("button",{name:"查看此计划的执行",exact:true}).click();
    await page.getByText("移入回收目录 50 → 30",{exact:false}).waitFor();
    await page.getByRole("button",{name:"终止并解除占用",exact:true}).click();
    await page.getByRole("button",{name:"确认",exact:true}).click();
    await page.getByText("剩余计划已显式终止，占用已解除。已核验的云端效果保留，此执行不能恢复。",{exact:true}).waitFor();
    assert.deepEqual(posts,[{kind:"abandon_remaining",expected_revision:7,expected_journal_hash:"a".repeat(64)}]);
    assert.equal(await page.getByRole("button",{name:"终止并解除占用",exact:true}).count(),0);
  }
});

test("resource limits preserve concurrency drafts, publish versions and show bounded capacity on mobile", async (t) => {
  let policy = policySettings();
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
  const revision = page.getByText(/^修订 r/);
  assert.equal(await revision.isVisible(), false);
  await page.getByText("同步详情", { exact: true }).click();
  await revision.waitFor();
  await page.getByText("同步详情", { exact: true }).click();
  await page.locator("summary").filter({ hasText: "调整并发与容量" }).click();
  assert.equal(await page.getByRole("spinbutton").count(), 6);
  assert.equal(await page.getByRole("spinbutton", {name:/次\/秒|播放预留/}).count(), 0);
  const limit = page.getByRole("spinbutton", { name: "播放网盘在途请求上限" });
  await limit.fill(""); assert.equal(await limit.inputValue(), "");
  await page.getByRole("button", { name: "保存并发与容量", exact: true }).click();
  await limit.waitFor();
  assert.equal(writes.length, 0);
  await limit.fill("3");
  await page.getByText("整理队列与等待时间", { exact: true }).click();
  await page.getByRole("spinbutton", { name: "整理等待队列上限" }).fill("0");
  await page.getByRole("button", { name: "保存并发与容量", exact: true }).click();
  await page.getByText("并发与容量已保存", { exact: true }).waitFor();
  assert.equal(writes.length, 1);
  assert.equal(writes[0].expected_version, null);
  assert.equal(writes[0].value.cloud_playback_in_flight, 3);
  assert.equal(writes[0].value.organizer_waiting, 0);
  assert.ok(Object.keys(writes[0].value).every(key => !key.endsWith("_qps") && key !== "playback_reserve"));
  await page.getByText("未结束整理记录：3 / 32", { exact: false }).waitFor();
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), { recursive: true });
  await page.screenshot({ path: new URL("../../target/web-console-review/resources.png", import.meta.url).pathname, fullPage: true, animations: "disabled" });
  await limit.fill("4");
  await page.getByRole("button", { name: "保存并发与容量", exact: true }).click();
  await page.getByRole("button", { name: "保存并发与容量", exact: true }).isDisabled();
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
  assert.equal(await limit.inputValue(), "2");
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
  await page.getByRole("button",{name:/自动刷新设置/}).click();
  await page.getByRole("button",{name:"暂停自动刷新"}).click();
  await page.getByRole("button",{name:/自动刷新设置，已暂停/}).waitFor();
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
  assert.equal(await page.getByLabel("任务专用调用凭据").inputValue(),"scoped-test-token");
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
  await mkdir(new URL("../../target/web-console-review/",import.meta.url),{recursive:true});
  await page.screenshot({path:new URL("../../target/web-console-review/webhook-request.png",import.meta.url).pathname,fullPage:true,animations:"disabled"});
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
    if (path === "/api/v1/sync-tasks/a/media-refresh") return { json: { items: [refreshStatus("srv-1", "配置中的媒体库", "pending", { library_id: configured ? "cinema" : "42" })], next: null } };
    if (path === "/api/v1/sync-tasks/a/servers" && req.method() === "PUT") { assert.deepEqual(req.postDataJSON(),[{media_server_id:"srv-1",library_id:"cinema"}]); configured = true; return { json: req.postDataJSON() }; }
  }, extra: { "/api/v1/sync-tasks/a/servers": [{ task_id:"a", media_server_id: "srv-1", library_id: "42" }] } });
  await go(page, "tasks/a/media");
  const select = page.getByLabel("绑定媒体库 nas-emby", { exact: true });
  await select.selectOption("cinema");
  await page.getByText("有未保存的绑定更改", { exact: true }).waitFor();
  await page.getByRole("button", { name: "添加媒体服务器", exact: true }).click();
  const serverDialog = page.getByRole("dialog",{name:"添加媒体服务器"});
  await serverDialog.waitFor();
  await page.keyboard.press("Escape");
  await serverDialog.waitFor({state:"hidden"});
  assert.equal(await select.inputValue(), "cinema");
  await page.getByRole("button", { name: "更新媒体刷新状态", exact: true }).click();
  assert.equal(await select.inputValue(), "cinema");
  await page.getByText("有未保存的绑定更改", { exact: true }).waitFor();
  await page.getByRole("button", { name: "保存绑定", exact: true }).click();
  await page.getByRole("article", { name: "媒体刷新 配置中的媒体库", exact: true }).getByText(/cinema/).waitFor();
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
  await go(page,"settings/ai");await page.getByRole("button",{name:"AI 接口设置",exact:true}).click();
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
  await go(page, "settings/ai"); await page.getByRole("button",{name:"AI 接口设置",exact:true}).click();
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
  await go(page,"storage/organizer");await page.getByRole("button",{name:"直接核对执行计划",exact:true}).click();
  await page.getByText("AI 接口不接受请求，请检查地址、模型和输出模式（HTTP 400）",{exact:false}).waitFor();
  assert.equal(await page.getByRole("textbox",{name:"目标文件夹 unknown.mp4",exact:true}).isEnabled(),true);
});

test("organizer manual naming updates one draft using its original hash", async (t) => {
  const video={file_id:"100",parent_id:"90",name:"unknown.mp4",relative_path:"download/unknown.mp4",size_bytes:"200000000",is_dir:false,sha1:null,mtime:null};
  const initial={...organizerPlan,items:[{...organizerPlan.items[0],source:{source_id:"90",source_name:"download",is_dir:true},status:"SKIP_UNMATCHED",folder_name:null,files:[]}],naming_groups:[{source_id:"90",source_name:"download",status:"SKIP_UNMATCHED",videos:[video]}],naming_candidates:[],naming_issues:{"90":{code:"unknown"}},ai_fallback_enabled:true};
  const edits=[];
  const page=await consolePage(t,{extra:{"/api/v1/organizer/rules":{rules:[organizerRule],write_enabled:false}},handle:(req)=>{
    const path=new URL(req.url()).pathname;
    if(path==="/api/v1/organizer/rules/org1/plan") return {json:initial};
    if(path==="/api/v1/organizer/runs/op1/naming") {edits.push(req.postDataJSON());return {json:{...initial,run_id:"op1",plan_hash:"b".repeat(64),naming_candidates:[{...edits[0].edits[0],origin:"manual",fields:{}}]}};}
  }});
  await go(page,"storage/organizer");await page.getByRole("button",{name:"直接核对执行计划",exact:true}).click();
  await page.getByRole("textbox",{name:"目标文件夹 unknown.mp4",exact:true}).fill("影片");await page.getByRole("textbox",{name:"视频基名 unknown.mp4",exact:true}).fill("影片-CD1");
  await page.getByRole("button",{name:"应用命名修改",exact:true}).click();await page.getByText("人工修改（已锁定）",{exact:false}).waitFor();
  assert.deepEqual(edits,[{plan_hash:"a".repeat(64),edits:[{file_id:"100",folder_name:"影片",file_stem:"影片-CD1"}],retry_ai:false}]);
  assert.equal(await page.getByText("计划标识").count(),0);assert.equal(await page.getByRole("button",{name:"执行选中整理（0）",exact:true}).isDisabled(),true);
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
  await page.getByRole("button", { name: "直接核对执行计划", exact: true }).click();
  await page.getByRole("checkbox", { name: `选择 ${plan.items[0].source.source_name}`, exact: true }).check();
  const execute = page.getByRole("button", { name: "执行选中整理（1）", exact: true });
  assert.equal(await execute.isEnabled(), true);
  await page.getByRole("textbox", { name: `视频基名 ${file.name}`, exact: true }).fill("ABC-123-CD2");
  await page.getByText("请先应用或撤销命名修改。", { exact: true }).waitFor();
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
  const editor = page.getByRole("dialog", { name: "编辑收件箱" });
  const source = editor.getByLabel("收件箱目录路径", { exact: true });
  assert.equal(await source.inputValue(), "/Inbox");
  assert.equal(await source.isEditable(), false);
  await editor.getByLabel("杂项清理方式").selectOption("MOVE_TO_TRASH_DIR");
  await editor.getByRole("button", { name: "保存收件箱" }).click();
  await editor.getByText("请选择杂项回收目录", { exact: true }).waitFor();
  await editor.getByRole("combobox", {name:"网盘账号", exact:true}).selectOption("other");
  assert.equal(await source.inputValue(), "");
  assert.equal(await editor.getByLabel("归档目标目录路径").inputValue(), "");
  await editor.getByRole("button", { name: "保存收件箱" }).click();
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
  await page.getByText("近期同步运行",{exact:true}).click();
  await page.getByRole("button", { name: "电影", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("同步运行详情").waitFor();
  assert.equal(await dialog.getByText("请求编号").isVisible(), false);
  assert.equal(await dialog.getByText(/取消仅停止/).count(), 0);
  assert.equal(await dialog.getByRole("link", { name: "查看绑定与刷新" }).getAttribute("href"), "#/tasks/a/media");
  assert.equal(await dialog.getByRole("link",{name:"查看本输出的媒体文件"}).getAttribute("href"),"#/activity/files?task_id=a");
  await dialog.getByRole("link", { name: "nas-emby · 播放自检" }).click();
  await page.waitForURL("**/#/settings/diagnostics?task_id=a&media_server_id=srv-1");
});

test("organizer requests distinguish STRM-only and bound outputs without another scan", async t => {
  const request = {request_id:"ok", task_id:"a", path:"Movie", source:"organizer", state:"succeeded", actions:"upsert"};
  const tasks = [task("a","电影",{summary:{bound_servers:[]}}),task("b","副本",{source_task_id:"a", summary:{bound_servers:[
    {id:"emby",name:"主服",enabled:true},{id:"jf",name:"副服",enabled:false}
  ]}})];
  const page = await consolePage(t,{extra:{
    "/api/v1/sync-tasks":tasks,
    "/api/v1/sync-tasks/a/library-requests/ok":{request,run:null,organizer_execution_id:"ex"},
    "/api/v1/sync-tasks/b/library-requests/ok":{request:{...request,task_id:"b"},run:null}
  }});
  const dialog=page.getByRole("dialog",{name:"入库请求详情"});
  await go(page,"tasks/a/sync?request_id=ok");
  await dialog.getByText(/仅生成 STRM，无需配置媒体服务器/).waitFor();
  assert.equal(await dialog.getByText(/播放自检|交接不能克隆/).count(),0);
  assert.equal(await dialog.getByRole("link",{name:"整理归档"}).getAttribute("href"),"#/storage/organizer?execution_id=ex");
  await go(page,"tasks/b/sync?request_id=ok");
  await dialog.getByText("副服 已停用").waitFor();
  assert.equal(await dialog.getByRole("link",{name:/播放自检/}).getAttribute("href"),"#/settings/diagnostics?task_id=b&media_server_id=emby");
});

test("organizer naming profile accepts multiple required fields typed with a comma", async (t) => {
  const page = await consolePage(t, { extra: { "/api/v1/organizer/rules": { rules: [organizerRule], write_enabled: false } } });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "编辑", exact: true }).click();
  const editor = page.getByRole("dialog", { name: "编辑收件箱" });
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
    assert.equal(await page.getByRole("button", { name: "新增收件箱" }).count(), 0);
    await add.click();
    const dialog = page.getByRole("dialog", { name: "添加网盘账号" });
    await dialog.getByLabel("115 App ID").waitFor();
    assert.equal(await dialog.getByRole("checkbox", { name: /开启事件同步/ }).count(), 0);
    assert.equal(await dialog.getByLabel("账号名称").count(), 0);
    assert.equal(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth), true);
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
  const add = page.getByRole("link",{name:"添加网盘账号",exact:true});
  await add.waitFor();
  assert.equal(await page.getByText("最近影片").count(),0);
  await page.screenshot({path: new URL("../../target/web-console-review/setup-mobile.png", import.meta.url).pathname});
  await add.click();
  const dialog = page.getByRole("dialog", { name: "添加网盘账号" });
  await dialog.getByLabel("115 App ID").waitFor();
  await dialog.getByRole("button", { name: "关闭", exact: true }).click();
  await dialog.waitFor({ state: "hidden" });
  await go(page,"tasks/new");
  await page.getByRole("link",{name:"添加网盘账号"}).click();
  await page.getByRole("dialog",{name:"添加网盘账号"}).waitFor();
});

test("existing tasks show the dashboard even when a failed run produced no videos", async t => {
  const page = await consolePage(t,{runs:[{id:"fail",task_id:"a",run_seq:1,mode:"FULL",status:"ABORTED_ERROR",
    started_at:"2026-12-10T00:00:00Z",finished_at:"2026-12-10T00:00:10Z",failed_dirs:1,stats:{created:0}}]});
  await page.getByText("暂无已登记的视频。").waitFor();
  assert.equal(await page.getByRole("link",{name:"查看同步目录"}).getAttribute("href"),"#/tasks");
  await page.getByRole("link",{name:"查看异常中止"}).waitFor();
  assert.equal(await page.getByText(/试播「|已有同步记录|首次入库 ·/).count(),0);
});

test("run details link to task conflicts, approvals and global service warnings", async (t) => {
  const at = "2026-12-08T01:00:00Z";
  const page = await consolePage(t, {
    viewport: { width: 390, height: 844 },
    runs: [{ id: "aborted", task_id: "a", run_seq: 2, mode: "FULL", status: "ABORTED_ERROR",
      started_at: at, finished_at: at, failed_dirs: 2, scope_path: "", stats: {
        frozen: 1, dirs: 4, created: 7, adopted: 3, samples_skipped: 4, skipped_no_play_key: 1,
        conflicts_create: 2, conflicts_move: 1, failed_dirs: 2, download_failures: 1, fs_errors: 1,
      },
      progress: { total_files: null, issues: [{ code: "MOVE_CONFLICT", path: "Movie.strm", at }], dropped_issues: 0 } }],
    extra: { "/api/v1/logs": { items: [{ id: "1", kind: "service", level: "WARN", at, target: "sync",
      node_id: "core", summary: "同步任务中止", message: "sync run finished", fields: { stage: "scan" }, omitted_fields: 0 }],
      sources: [], next_before: null, scope: "recent_memory" } },
  });
  await page.getByText("近期同步运行",{exact:true}).click();
  await page.getByRole("button", { name: "电影", exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("listitem").getByText("移动冲突", { exact: true }).waitFor();
  const summary = dialog.getByLabel("同步结果汇总");
  assert.deepEqual(await summary.locator("dd").allTextContents(), ["7","5","3","4"]);
  const link = name => dialog.getByRole("link", { name });
  assert.equal(await link("查看该目录的文件样本").getAttribute("href"), "#/activity/files?task_id=a");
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
  await page.getByRole("heading",{name:"最近影片"}).waitFor();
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
  assert.deepEqual(writes, [{
    enabled: false,
    format: "webhook",
    notify_sync_completed: false,
    notify_organizer_completed: false,
  }]);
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

test("home uses cached downloads and organizing without scanning or joining by name", async t => {
  const at = "2026-12-03T00:00:00Z";
  const unexpected=[];
  const page = await consolePage(t,{ viewport:{width:360,height:780},extra:{
    "/api/v1/sync-tasks":[], "/api/v1/media-servers":[],
    "/api/v1/overview/recent":{videos:[], downloads:[
      {account_id:"acct",name:"同名",status:"DOWNLOADING",percent_done:23,observed_at:at},
      {account_id:"acct",name:"同名",status:"COMPLETED",percent_done:100,observed_at:at},
    ], organizing:[
      {id:"ex1",rule:"收件箱",status:"RUNNING",updated_at:at},
      {id:"ex2",rule:"手动整理",status:"COMPLETED",updated_at:at},
    ]},
  },handle(req) {
    if (/offline-tasks|offline-quota|media-refresh|playback-failures|organizer\/rules/.test(req.url())) unexpected.push(req.url());
  }});
  await page.getByRole("heading",{name:"正在进行"}).waitFor();
  await page.getByRole("tab",{name:"下载",exact:true}).click();
  assert.equal(await page.getByText("同名",{exact:true}).count(),2);
  assert.equal(await page.getByRole("progressbar").getAttribute("value"),"23");
  assert.equal(await page.getByRole("link",{name:/同名.*23%/}).getAttribute("href"),"#/storage/downloads?account_id=acct");
  assert.equal(await page.getByRole("link",{name:/整理 · 收件箱/}).getAttribute("href"),"#/storage/organizer?execution_id=ex1");
  await page.getByRole("tab",{name:"整理",exact:true}).click();
  assert.equal(await page.getByRole("link",{name:/整理 · 手动整理/}).getAttribute("href"),"#/storage/organizer?execution_id=ex2");
  assert.equal(await page.getByText(/需要处理|已入库|创建第一个同步目录/).count(),0);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),360);
  assert.deepEqual(unexpected,[]);
});

test("home combines an expired account across directories and only links to first sync", async t => {
  const base={entity_type:"account",entity_id:"acct",entity_name:"主账号",count:"1"};
  const page=await consolePage(t,{extra:{
    "/api/v1/overview":{alerts:[{...base,kind:"reauth_required"},{...base,kind:"token_expiring"}]},
    "/api/v1/sync-tasks":[task("a","影片"),task("b","剧集",{has_records:false}),task("c","新目录",{account_id:"other",has_records:false})]
  }});
  const auth=page.getByRole("link",{name:/主账号.*影片、剧集.*重新授权/});
  assert.equal(await auth.getAttribute("href"),"#/storage/sources/acct?tab=auth");
  assert.equal(await page.getByText("授权即将到期").count(),0);
  assert.equal(await page.getByText("正在进行").count(),0);
  await page.getByText("开始首次同步").waitFor();
  assert.equal(await page.getByRole("link",{name:"新目录"}).getAttribute("href"),"#/tasks/c/sync");
  assert.equal(await page.locator('a[href="#/tasks/b/sync"]').count(),0);
});

test("home offers task creation after authorization", async (t) => {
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
  await page.getByRole("link", { name: "添加网盘账号" }).click();
  assert.ok(await page.getByLabel("账号名称").inputValue());
  await page.getByRole("link", { name: "新建同步目录" }).waitFor();
  await page.getByText("常用操作").waitFor();
  assert.equal(await page.getByRole("link",{name:"新建同步目录"}).getAttribute("href"),"#/tasks/new?account_id=acct");
});

test("first scan links to the active run and root selection never starts a scan", async (t) => {
  const active_run = { id: "active", status: "RUNNING" };
  const item = task("a", "电影", { has_records: true, summary: { ...task("a","").summary, active_run } });
  const writes = [];
  const page = await consolePage(t, { extra: { "/api/v1/sync-tasks": [item], "/api/v1/overview": { counts: { tasks_total: "1", active_runs: "1" }, alerts: [], recent_runs: [] } },
    handle(req) { if (req.method() === "POST" && req.url().endsWith("/run")) writes.push(req.url()); } });
  const progress = page.getByRole("link", { name: /1 个运行中 · 查看进度/ });
  await page.locator('a[href*="run_id=active"]').first().waitFor();
  assert.equal(await progress.getAttribute("href"), "#/activity/runs?run_id=active");
  await go(page, "tasks/a/sync");
  await page.getByRole("button", { name: "选用任务根目录" }).click();
  assert.equal(await page.getByLabel("相对目录路径").inputValue(), "/");
  assert.deepEqual(writes, []);
});

test("mobile bottom navigation opens the existing download form, never submits, and keeps scoped links", async t => {
  const writes = [];
  const page = await consolePage(t, {viewport:{width:360,height:780},hasTouch:true,handle(req){
    if (req.method() !== "GET" && req.url().includes("/offline-tasks")) writes.push(req.method());
  }});
  const bottom = page.getByRole("navigation", {name:"底部导航"});
  const tap = name => bottom.getByRole("button",{name,exact:true}).tap();
  assert.equal(await bottom.getByRole("button").count(),5);
  await tap("网盘");
  await page.waitForURL("**/#/storage/sources");
  await tap("添加下载");
  const dialog=page.getByRole("dialog",{name:"添加云下载任务"});
  await dialog.waitFor();
  await page.keyboard.press("Escape");
  await dialog.waitFor({state:"hidden"});
  assert.equal(new URL(page.url()).hash,"#/storage/sources");
  await tap("添加下载");
  await dialog.waitFor();
  await page.keyboard.press("Escape");
  await dialog.waitFor({state:"hidden"});
  await tap("首页");
  await page.waitForURL("**/#/overview");
  await tap("下载");
  await page.waitForURL("**/#/storage/downloads");
  await tap("更多");
  const nav = page.getByRole("navigation",{name:"主导航"});
  await nav.getByRole("button",{name:/同步目录/}).tap();
  await page.waitForURL("**/#/tasks");
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  assert.deepEqual(writes,[]);
});

test("recovery protection blocks download shortcuts and organizer write access", async t => {
  const page = await consolePage(t,{extra:{
    "/api/v1/overview":{recovery:{held:true,mode:"recovery"}},
    "/api/v1/organizer/rules":{rules:[],web_enabled:false,write_enabled:false,write_revision:null},
  }});
  await go(page,"storage/downloads?add=1");
  await page.getByText("维护或恢复保护中，暂不可添加下载。").waitFor();
  assert.equal(await page.getByRole("dialog",{name:"添加云下载任务"}).count(),0);
  assert.equal(await page.getByRole("button",{name:"添加下载",exact:true}).isDisabled(),true);
  await page.setViewportSize({width:360,height:780});
  assert.equal(await page.getByRole("button",{name:"添加下载",exact:true}).isDisabled(),true);
  await go(page,"storage/organizer");
  await page.getByText("维护或恢复保护中，暂不可执行整理。").waitFor();
});

test("primary navigation keeps legacy areas and detail links under their new owners", async t => {
  const page = await consolePage(t);
  const nav=page.getByRole("navigation",{name:"主导航"});
  for (const [path,title] of [
    ["activity/files?task_id=a&file=existing","同步目录"],["storage/sources/acct?tab=auth","网盘"],
    ["media/servers/srv-1","设置"],["media/rules","设置"],["media/diagnostics?task_id=a&server_id=srv-1","活动记录"],
    ["activity/approvals?task_id=a","活动记录"],["tasks/a/files","同步目录"],["storage/downloads/acct","云下载"],
  ]) {
    await go(page,path);
    await page.getByRole("heading",{level:1,name:title,exact:true}).waitFor();
    assert.equal(new URL(page.url()).hash,"#/"+path);
    assert.equal(await nav.locator('[aria-current="page"] span.truncate').innerText(),title);
  }
  await go(page,"settings");
  const settings=page.getByRole("navigation",{name:"系统设置导航"});
  assert.equal(await settings.getByRole("button").count(),10);
  for (const name of ["媒体服务器","播放规则","链路自检","驱动配置"]) {
    await settings.getByRole("button",{name,exact:true}).click();
    await settings.locator('[aria-current="page"]').filter({hasText:name}).waitFor();
  }
  await settings.getByRole("button",{name:"AI 服务"}).click();
  await page.getByRole("button",{name:"AI 接口设置"}).click();
  await page.getByRole("dialog",{name:"AI 命名接口"}).waitFor();
});

test("mobile header keeps navigation, commands and refresh on a single row", async (t) => {
  const page = await consolePage(t, { viewport: { width: 390, height: 844 } });
  const header = page.locator("header").first();
  const box = await header.boundingBox();
  assert.equal(box.y, 0);
  assert.ok(box.height <= 60);
  for (const name of ["快捷命令", "刷新数据"]) {
    const control = await header.getByRole("button", { name, exact: true }).boundingBox();
    assert.ok(control.width >= 36 && control.height >= 36);
  }
  assert.equal(await header.getByRole("button",{name:"打开导航"}).count(),0);
  await page.getByRole("navigation",{name:"底部导航"}).getByRole("button",{name:"更多"}).click();
  await page.getByRole("navigation", { name: "主导航" }).getByRole("button", { name: "同步目录" }).click();
  await page.waitForURL("**/#/tasks");
  await page.getByRole("heading", { name: "2 个同步目录", exact: true }).waitFor();
  await header.getByRole("button", { name: "快捷命令" }).click();
  await page.getByRole("dialog", { name: "快捷命令面板" }).waitFor();
});

test("NAS address settings persist the resolver IP with its revision", async t => {
  let saved = { ip: null, version: null, base: "http://vane:10032" };
  const page = await consolePage(t, { handle(req) {
    if (new URL(req.url()).pathname !== "/api/v1/settings/nas") return;
    if (req.method() === "PUT") {
      assert.deepEqual(req.postDataJSON(), { ip: "192.168.1.21", resolver_port: 10032, resolver_mode:"allowlist", resolver_sources:["192.168.1.12","172.18.0.0/24"], version: null });
      saved = { ip: "192.168.1.21", version: "new", base: "http://192.168.1.21:10032" };
    }
    return { json: saved };
  }});
  await go(page, "settings/nas");
  await page.getByLabel("NAS IP").fill("192.168.1.21");
  const advanced = page.getByText("高级设置 · 内部取源（仅限内网）");
  await advanced.waitFor();
  assert.equal(await page.getByLabel(/允许内部取源/).isVisible(), false);
  await advanced.click();
  assert.equal(await page.getByRole("radio", {name:"仅限内网"}).isChecked(), true);
  await page.getByRole("radio", {name:"指定来源"}).check();
  assert.equal(await page.getByRole("button",{name:"保存 NAS 地址"}).isDisabled(),true);
  await page.getByLabel(/允许内部取源/).fill("192.168.1.12\n172.18.0.0/24");
  await page.getByRole("button", { name: "保存 NAS 地址" }).click();
  await page.getByText("当前解析地址 http://192.168.1.21:10032").waitFor();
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
    {rule_hash:"a".repeat(64),run_id:"op1",plan_hash:organizerPlan.plan_hash,source_ids:["102"],isolate:true},
    {rule_hash:"b".repeat(64),run_id:"op1",plan_hash:organizerPlan.plan_hash,source_ids:["102"],isolate:false}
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
  const editor = page.getByRole("dialog", { name: "编辑收件箱" });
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

test("creation saves the first NAS address, checks the saved root and waits for explicit scan", async t => {
  let nas={ip:null,base:"http://vane:10032",resolver_port:10032,version:null};
  const tasks=[],writes=[];
  const page=await consolePage(t,{viewport:{width:390,height:844},extra:{"/api/v1/media-servers":[]},handle(req){
    const path=new URL(req.url()).pathname;
    if(["POST","PUT"].includes(req.method())) writes.push(path);
    if(path==="/api/v1/sync-tasks"){
      if(req.method()==="GET")return {json:tasks};
      const draft=req.postDataJSON();
      tasks.push(task("a",draft.name,{...draft,has_records:false,summary:{...task("a","").summary,bound_servers:[],server_count:"0"}}));
      return {status:201,json:tasks[0]};
    }
    if(path==="/api/v1/sync-tasks/a")return {json:tasks[0]};
    if(path.endsWith("/diagnostics/filesystem")){
      assert.deepEqual(req.postDataJSON(),{expected_local_root:"/media/home"});
      return {json:{status:"PASS",detail:"写入检查完成"}};
    }
    if(path.endsWith("/a/run")){
      assert.equal(req.postDataJSON().directory,"/");
      return {status:202,json:{request_id:"first",task_id:"a",mode:"FULL"}};
    }
    if(path==="/api/v1/settings/nas"){
      if(req.method()==="PUT") nas={...req.postDataJSON(),base:"http://nas:10032",version:"updated"};
      return {json:nas};
    }
  }});
  await page.getByRole("link",{name:"新建同步目录"}).click();
  await selectMovieDirectory(page);
  await page.getByLabel("同步目录名称",{exact:true}).fill("家庭电影");
  await page.getByLabel("本地输出目录（容器内路径）").fill("/media/home");
  await page.getByLabel("NAS IP").fill("nas");
  await page.getByRole("button",{name:"创建同步目录"}).click();
  await page.getByText(/写入检查完成/).waitFor();
  assert.equal(nas.ip,"nas");
  assert.equal(tasks[0].sync_options.download_nfo,false);
  assert.equal(tasks[0].sync_options.download_images,false);
  assert.equal(tasks[0].sync_options.download_subtitles,true);
  assert.deepEqual(writes,["/api/v1/settings/nas","/api/v1/sync-tasks","/api/v1/sync-tasks/a/diagnostics/filesystem"]);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
  await page.getByRole("button",{name:"选择试扫目录"}).waitFor();
  await page.getByRole("button",{name:"选用任务根目录"}).click();
  assert.equal(writes.some(path => path.endsWith("/run")), false);
  await page.getByRole("button",{name:"扫描整个同步目录"}).click();
  await page.waitForURL("**/#/tasks/a/sync?request_id=first");
  assert.equal(writes.at(-1),"/api/v1/sync-tasks/a/run");
});
test("failed output check keeps the saved task and retry never starts a scan", async t => {
  const writes = [];
  const saved = task("a","电影",{has_records:false});
  const page = await consolePage(t,{extra:{"/api/v1/sync-tasks/a":saved},handle(req){
    if(req.method()==="GET") return;
    const path=new URL(req.url()).pathname;
    writes.push(path);
    if(path==="/api/v1/sync-tasks") return {status:201,json:saved};
    if(path.endsWith("/diagnostics/filesystem")) return {json:writes.length===2
      ? {status:"FAIL",detail:"目录不可写",advice:"核对挂载权限"}
      : {status:"PASS",detail:"写入已恢复"}};
  }});
  await go(page,"tasks/new");
  await selectMovieDirectory(page);
  await page.getByLabel("同步目录名称",{exact:true}).fill("电影");
  await page.getByLabel("本地输出目录（容器内路径）").fill(saved.local_root);
  await page.getByRole("button",{name:"创建同步目录"}).click();
  await page.getByText("核对挂载权限").waitFor();
  await page.getByRole("button",{name:"目录自检 电影"}).click();
  await page.getByText(/写入已恢复/).waitFor();
  assert.deepEqual(writes,["/api/v1/sync-tasks",...Array(2).fill("/api/v1/sync-tasks/a/diagnostics/filesystem")]);
});

test("first login requires a new password and the temporary password",async t=>{
  let sent;
  const page=await consolePage(t,{autoLogin:false,sessionHandle(req){
    if(req.method()==="GET") return {status:401,headers:{"x-vane-login":"temporary"},json:{}};
    if(req.method()==="PUT"){sent=req.postDataJSON();return {status:401,json:{}};}
  }});
  await page.getByLabel("临时密码").fill("fixture-setup-code");
  await page.getByLabel("新管理密码",{exact:true}).fill("fixture8");
  await page.getByLabel("再次输入密码").fill("mismatch");
  await page.getByRole("button",{name:"保存并进入控制台"}).click();
  await page.getByText(/两次输入须相同/).waitFor();
  assert.equal(sent,undefined);
  await page.getByLabel("再次输入密码").fill("fixture8");
  await page.getByRole("button",{name:"保存并进入控制台"}).click();
  await page.getByText(/临时密码无效/).waitFor();
  assert.deepEqual(sent,{password:"fixture8",temporary_password:"fixture-setup-code"});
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
  await privateRow.getByText("仅生成 STRM").waitFor();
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
      "/api/v1/overview/recent": {videos:[{id:"f1",task_id:"a",library:"电影",path:"A/f1.strm",created_at:"2026-12-03T00:00:00Z"}], downloads:[], organizing:[]},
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
  await page.getByText("f1",{exact:true}).click();
  await page.getByText("刷新被拒绝",{exact:true}).waitFor();
  assert.equal(new URL(page.url()).hash,"#/overview");
  const viewer = page.getByRole("dialog",{name:"文件详情与进度"});
  await viewer.getByText(/本片收录尚未确认/).waitFor();
  await viewer.getByRole("button",{name:"关闭"}).click();
  await page.getByText("f1",{exact:true}).click();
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

test("keyboard navigation preserves focus across maintenance pages and narrow tab strips", async t => {
  const page = await consolePage(t, {viewport:{width:360,height:800}});
  await go(page,"settings/nodes");
  const tabs = page.getByRole("tablist", {name:"系统与维护"});
  await tabs.getByRole("tab", {name:"服务状态"}).focus();
  for (const [key,name] of [["ArrowRight","并发与后台容量"],["End","运维与备份参考"],["ArrowRight","服务状态"],["ArrowLeft","运维与备份参考"],["Home","服务状态"]]) {
    await page.keyboard.press(key);
    const tab = tabs.getByRole("tab", {name,selected:true});
    await tab.waitFor({timeout:3000});
    await page.waitForFunction(text => document.activeElement?.textContent === text, name, {timeout:3000});
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth),false);
  }
  await go(page,"activity/runs");
  const views = page.getByRole("tablist",{name:"活动记录视图"});
  assert.equal(await views.getByRole("tab").count(),2);
  await views.getByRole("tab",{name:"近期活动"}).press("End");
  await views.getByRole("tab",{name:"底层日志",selected:true}).waitFor({timeout:3000});
  await page.waitForFunction(() => document.activeElement?.textContent === "底层日志",null,{timeout:3000});
});

test("NAS access changes preserve address and hide inactive sources on mobile", async t => {
  const writes = [];
  let saved = {ip:"10.0.0.10", resolver_port:10032, version:"v1", managed_videos:4,
    base:"http://10.0.0.10:10032", resolver_mode:"allowlist", resolver_sources:["172.18.0.3/32"]};
  const page=await consolePage(t,{viewport:{width:390,height:844}, handle(req){
    if(new URL(req.url()).pathname!=="/api/v1/settings/nas")return;
    if(req.method()==="PUT"){
      writes.push(req.postDataJSON());
      saved={...saved,...req.postDataJSON(),version:"v2"};
    }
    return {json:saved};
  }});
  await go(page,"settings/nas");
  await page.getByText("高级设置 · 内部取源（指定来源）").click();
  assert.equal(await page.getByLabel(/允许内部取源/).inputValue(),"172.18.0.3/32");
  await page.getByRole("radio",{name:"仅限本机"}).check();
  assert.equal(await page.getByLabel(/允许内部取源/).count(),0);
  await page.getByRole("radio",{name:"仅限内网"}).check();
  await page.getByRole("button",{name:"保存 NAS 地址"}).click();
  await page.getByText("NAS 地址已保存").waitFor();
  assert.equal(writes.length,1);
  assert.equal(writes[0].resolver_mode,"lan");
  assert.deepEqual(writes[0].resolver_sources,[]);
  assert.equal(writes[0].version,"v1");
  assert.equal(writes[0].ip,"10.0.0.10");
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
  assert.deepEqual(writes,[{ip:"192.168.1.20",version:"v1",resolver_port:39798,resolver_mode:"loopback",resolver_sources:[],confirmed_videos:4}]);
});

test("server details link to bound diagnostics and keep the internal host out of the playback URL", async t=>{
  const page=await consolePage(t,{extra:{
    "/api/v1/settings/nas":{ip:"vane",base:"http://vane:10032",resolver_mode:"loopback",resolver_sources:[],proxy_port:10033},
    "/api/v1/media-servers":[server("srv-1","家庭",{route_host:null,listen_port:19797})],
  }});
  await go(page,"media/servers/srv-1");
  await page.getByText("http://127.0.0.1:19797",{exact:true}).waitFor();
  await page.getByText(/内部取源仅允许本机回环/).waitFor();
  assert.equal(await page.getByRole("link",{name:"检查播放连接"}).getAttribute("href"),"#/settings/diagnostics?task_id=a&media_server_id=srv-1");
});

test("organizer separates inbox and policy actions with no global grant", async t=>{
  const requests=[];
  const page=await consolePage(t,{extra:{"/api/v1/organizer/rules":{rules:[organizerRule,{...organizerRule,id:"p",name:"家庭策略",manual:true}]}},handle(req){
    if(req.url().includes("/organizer/write")) requests.push(req.method());
  }});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"新增收件箱"}).waitFor();
  assert.equal(await page.getByRole("button",{name:"去网盘选择"}).count(),0);
  await page.getByRole("tab",{name:"整理策略",exact:true}).click();
  await page.getByRole("button",{name:"去网盘选择"}).waitFor();
  assert.equal(await page.getByText("整理写入权限").count(),0);
  await go(page,"settings/security");
  await page.waitForURL("**/#/settings/security");
  assert.equal(await page.getByText(/全局整理写入/).count(),0);
  assert.deepEqual(requests,[]);
});

test("task list scan waits for explicit submission and opens the accepted request", async t=>{
  const writes=[];
  const page=await consolePage(t,{extra:{"/api/v1/sync-tasks":[task("a","电影",{has_records:false})]},handle(req){
    if(req.method()==="POST" && req.url().endsWith("/sync-tasks/a/run")){
      writes.push(req.postDataJSON());
      return {status:202,json:{request_id:"first",task_id:"a",mode:"FULL"}};
    }
  }});
  await go(page,"tasks");
  await page.getByRole("button",{name:"首次扫描",exact:true}).click();
  const dialog=page.getByRole("dialog");
  assert.deepEqual(writes,[]);
  await dialog.getByLabel("相对目录路径").fill("Samples");
  await dialog.getByRole("button",{name:"扫描所选目录"}).click();
  await page.waitForURL("**/#/tasks/a/sync?request_id=first");
  assert.equal(writes.length,1);
  assert.equal(writes[0].directory,"Samples");
  assert.ok(writes[0].idempotency_key);
});

test("home keeps playback advice without fetching per-task refresh history", async t=>{
  const reads=[];
  const page=await consolePage(t,{viewport:{width:390,height:844},handle(req){
    if(req.url().endsWith("/media-refresh")) reads.push(req.url());
  },extra:{
    "/api/v1/playback-failures":{summary:{failures:1},items:[
      {stage:"scope",reason:"resolver_scope",status:404,listener:"internal",task_id:null,server_id:null,media_file_id:"seen"}
    ]},
  }});
  assert.deepEqual(reads,[]);
  await page.getByText(/多台服务器共用同一设置/).waitFor();
  await page.getByRole("button",{name:"查看文件进度"}).waitFor();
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
      return {json:[{id:"9007199254740993",name:"电影库",locations:["/cinema"]},{id:"wrong",name:"错误",locations:["/cin"]}]};
    }
  }});
  await go(page,"tasks/new");
  const output=page.getByLabel("本地输出目录（容器内路径）");
  await output.fill("/media/Movies/4K");
  await page.getByRole("tab",{name:"媒体库",exact:true}).click();
  await page.getByRole("switch",{name:/卧室/}).click();
  await page.getByText(/服务器已停用，暂不读取/).waitFor();
  assert.deepEqual(reads,[]);
  await page.getByRole("switch",{name:/客厅/}).click();
  const select=page.getByLabel("绑定媒体库 客厅");
  await page.getByText("推荐媒体库，请确认").waitFor();
  assert.equal(await select.inputValue(),"");
  await page.getByRole("button",{name:/选择 电影库/}).click();
  await page.getByText(/\/cinema\/4K/).waitFor();
  await page.getByRole("tab",{name:"核心配置",exact:true}).click();
  await output.fill("/media/private");
  await page.getByRole("tab",{name:"媒体库",exact:true}).click();
  await page.getByText(/客厅 的路径映射未覆盖/).waitFor();
  await page.getByRole("tab",{name:"核心配置",exact:true}).click();
  await output.fill("/media2");
  await page.getByRole("tab",{name:"媒体库",exact:true}).click();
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
  await selectMovieDirectory(page);
    await page.getByLabel("同步目录名称",{exact:true}).fill("新库");
    await page.getByLabel("本地输出目录（容器内路径）").fill("/media/New");
  await page.getByRole("tab",{name:"媒体库",exact:true}).click();
    await page.getByRole("switch",{name:/nas-emby/}).click();
    await page.getByLabel("绑定媒体库 nas-emby").selectOption("cinema");
    await page.getByRole("button",{name:"创建同步目录"}).click();
    await page.getByText(fail?/绑定未保存。请在下方/:/选择试扫目录/).waitFor();
    if(!fail) await page.getByRole("button",{name:/目录自检 新库/}).waitFor();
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
  await click("新增收件箱");
  const pick=async (which,name)=>{
    await click("选择"+which);
    await click(name);
    await click("选择当前目录");
  };
  await pick("收件箱目录",inbox.name);
  const field=page.getByLabel("收件箱名称",{exact:true});
  assert.equal(await field.inputValue(),inbox.name);
  await field.fill("我的电影");
  await pick("归档目标目录",inbox.name);
  await page.getByText(/不能相同或互相包含/).waitFor();
  const save=page.getByRole("button",{name:"保存收件箱"});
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
  await page.getByRole("button",{name:"直接核对执行计划"}).click();
  const tree=page.locator("details").filter({hasText:"对比整理前后目录"});
  assert.equal(await tree.evaluate(el=>el.open),true);
  await tree.getByText("Season 01/",{exact:true}).waitFor();
  await tree.getByText("ABP-123-C.mp4",{exact:true}).waitFor();
  await page.getByLabel("选择 Show",{exact:true}).check();
  await tree.getByText(/已选 1 项/).waitFor();
  assert.equal(await tree.getByText("ABP-123-C.mp4",{exact:true}).count(),0);
  assert.equal(await tree.getByText(/MUKD/).count(),0);
  assert.equal(await page.getByRole("button",{name:"执行选中整理（1）"}).isDisabled(),true);
  assert.deepEqual(writes,[]);
});

test("inactive accounts offer recovery instead of an unusable new task", async t => {
  const page=await consolePage(t,{extra:{"/api/v1/sync-tasks":[], "/api/v1/accounts":[account("acct","主账号",{status:"REAUTH_REQUIRED"})]}});
  await page.getByRole("link",{name:"管理网盘账号"}).waitFor();
  assert.equal(await page.getByRole("link",{name:"新建同步目录"}).count(),0);
});

test("a failed server list does not send users to create another server", async t => {
  const page=await consolePage(t,{handle(req){
    if(req.url().endsWith("/media-servers")) return {status:503,json:{}};
  }});
  await go(page,"tasks/new");
  await page.getByText(/媒体服务器读取失败，可稍后绑定/).waitFor();
  assert.equal(await page.getByRole("link",{name:"按需连接媒体服务器"}).count(),0);
});

test("organizer shares a folder only within the current group and retains eligible selections after naming", async t => {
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
        return {json:{...plan,run_id:"op1",plan_hash:"b".repeat(64)}};
      }
    }});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"直接核对执行计划",exact:true}).click();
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
  await page.getByRole("button",{name:"应用命名修改"}).click();
  await page.getByText("待预演修改 · 2 个视频").waitFor({state:"hidden"});
  await page.getByText("已选 1 项",{exact:true}).waitFor();
  assert.equal(await select.isChecked(),true);
  assert.deepEqual(writes,[{plan_hash:plan.plan_hash,retry_ai:false,
    edits:videos.map(v=>({file_id:v.file_id,folder_name:"新目录",file_stem:v.name.slice(0,-4)}))}]);
});

test("run issues open the exact remote ID in the original output, never an adjacent match", async t=>{
  const at="2026-12-08T01:00:00Z";
  const seen=[];
  const page=await consolePage(t,{runs:[{id:"r1",task_id:"a",mode:"FULL",run_seq:1,status:"COMPLETED",started_at:at,finished_at:at,
    stats:{conflicts_create:1},progress:{issues:[{code:"CREATE_CONFLICT",path:"f1.mkv",file_id:"9223372036854775800",at}],activities:[],dropped_issues:0,total_files:null}
  }],handle(req){
    const url=new URL(req.url());
    if(url.pathname==="/api/v1/media-files/by-remote"){
      seen.push(Object.fromEntries(url.searchParams));
      return {json:{file:managedFile("wrong",{file_id:"9223372036854775801"}),task:{id:"a"},local:{state:"MISSING"}}};
    }
  }});
  await page.getByText("近期同步运行",{exact:true}).click();
  await page.getByRole("button",{name:"电影",exact:true}).click();
  await page.getByRole("button",{name:"查看文件进度"}).click();
  await page.getByText(/文件与原记录不匹配/).waitFor();
  assert.deepEqual(seen,[{task_id:"a",file_id:"9223372036854775800"}]);
  assert.equal(await page.getByRole("button",{name:"重试此文件"}).count(),0);
  await page.keyboard.press("Escape");
  await page.getByLabel("同步运行详情").waitFor();
});

test("log drawer preserves the original activity, scopes repairs and does not replay an unknown outcome", async t => {
  const writes=[];
  const activity={node_id:"all",at:"2026-12-08T01:00:00Z",kind:"playback",category:"playback",level:"INFO",
    title:"同名影片",summary:"HTTP 302",target:"vane_proxy::access",message:"playback_access",omitted_fields:0};
  const page=await consolePage(t,{viewport:{width:390,height:844},extra:{
    "/api/v1/logs":{items:[{...activity,id:"1",fields:{file:"f1",task_id:"a"}},{...activity,id:"2",fields:{}}],next_before:null,sources:[]},
    "/api/v1/media-files/f1":{file:managedFile("f1",{remote_rel_path:"Season/同名影片.mkv"}),task:{id:"a",name:"电影",remote_root_path:"/Movies",local_root:"/out"},local:{state:"MISSING",checked_at:activity.at}},
  },handle(req){
    if (req.method()==="POST" && req.url().includes("/sync-tasks/")) {
      writes.push([new URL(req.url()).pathname,req.postDataJSON()]);
      return {status:503,json:{error:{code:"unavailable"}}};
    }
  }});
  await go(page,"activity/logs?kind=playback");
  await page.getByRole("button",{name:"查看文件进度"}).click();
  const dialog=page.getByRole("dialog",{name:"文件详情与进度"});
  await dialog.getByRole("button",{name:"同步所在目录"}).click();
  await page.getByText(/同步所在目录及子目录.*Season/).waitFor();
  await page.getByRole("button",{name:"取消"}).click();
  assert.deepEqual(writes,[]);
  const rebuild=dialog.getByRole("button",{name:"补建此 STRM"});
  await rebuild.click();
  await dialog.getByText(/未确认修复结果/).waitFor();
  assert.equal(await rebuild.isDisabled(),true);
  assert.deepEqual(writes,[["/api/v1/sync-tasks/a/repair",{action:"REBUILD_STRM",files:[{id:"f1",row_version:"9007199254740993"}]}]]);
  await dialog.getByRole("button",{name:"关闭"}).click();
  assert.equal(new URL(page.url()).hash,"#/activity/logs?kind=playback");
  assert.equal(await page.getByText("同名影片",{exact:true}).count(),2);
});

test("file drawer requires acknowledgement for one versioned STRM cleanup", async t => {
  const writes=[];
  const page=await consolePage(t,{extra:{
    "/api/v1/media-files/f2":{file:managedFile("f2",{file_id:"998",remote_rel_path:"f1.mkv",delete_protected:true}),task:{id:"a",name:"电影",remote_root_path:"/Movies",local_root:"/out"},local:{state:"MATCHES",checked_at:null}},
    "/api/v1/media-files/f1":{file:managedFile("f1"),same_path:[managedFile("f2",{file_id:"998",remote_rel_path:"f1.mkv"})],task:{id:"a",name:"电影",remote_root_path:"/Movies",local_root:"/out"},local:{state:"MATCHES",checked_at:null}},
  },handle(req){
    if(req.method()==="POST" && req.url().endsWith("/repair")){
      writes.push(req.postDataJSON());
      return {status:202,json:{run_id:"clean-1"}};
    }
  }});
  await go(page,"activity/files?task_id=a&file=f1");
  const clean=page.getByRole("button",{name:"核对并清理失效 STRM"});
  await page.getByRole("button",{name:/f2\.strm.*998/}).click();
  await page.getByText("已开启（曾驳回）").waitFor();
  assert.equal(await clean.count(),0);
  await page.getByRole("button",{name:"返回原文件"}).click();
  await clean.click();
  const dialog=page.getByRole("dialog",{name:"确认操作"});
  await dialog.getByText(/f1\.strm.*9223372036854775800/).waitFor();
  await dialog.getByRole("button",{name:"取消"}).click();
  await clean.click();
  const confirm=dialog.getByRole("button",{name:"确认",exact:true});
  assert.equal(await confirm.isDisabled(),true);
  assert.deepEqual(writes,[]);
  await dialog.getByRole("checkbox").check();
  await confirm.click();
  await page.waitForURL("**/#/activity/runs?task_id=a&run_id=clean-1");
  assert.deepEqual(writes,[{action:"CLEAN_STRM",files:[{id:"f1",row_version:"9007199254740993"}]}]);
});

test("file drawer confirms the parent directory and posts only a scoped idempotent scan", async t => {
  const writes=[];
  const page=await consolePage(t,{extra:{
    "/api/v1/media-files/f1":{file:managedFile("f1",{remote_rel_path:"Group/Season 1/E01.mkv"}),task:{id:"a",name:"电影",remote_root_path:"/Movies",local_root:"/out"},local:{state:"MATCHES",checked_at:null}},
  },handle(req){
    const path=new URL(req.url()).pathname;
    if(req.method()==="POST" && path.endsWith("/run")){
      writes.push([path,req.postDataJSON()]);
      return {status:202,json:{request_id:"request-1"}};
    }
  }});
  await go(page,"activity/files?task_id=a&file=f1");
  await page.getByRole("button",{name:"同步所在目录"}).click();
  const dialog=page.getByRole("dialog",{name:"确认操作"});
  await dialog.getByText(/Group\/Season 1/).waitFor();
  assert.deepEqual(writes,[]);
  await dialog.getByRole("button",{name:"确认",exact:true}).click();
  await page.waitForURL("**/#/tasks/a/sync?request_id=request-1");
  assert.equal(writes.length,1);
  const [[endpoint,{idempotency_key,...scope}]]=writes;
  assert.ok(idempotency_key);
  assert.equal(endpoint,"/api/v1/sync-tasks/a/run");
  assert.deepEqual(scope,{mode:"FULL",directory:"Group/Season 1"});
});

test("file drawer refuses a mismatched output and disables repair during recovery", async t=>{
  const page=await consolePage(t,{extra:{
    "/api/v1/overview":{recovery:{held:true,mode:"maintenance"}},
    "/api/v1/media-files/f1":{file:managedFile("f1"),task:{id:"a",name:"电影",remote_root_path:"/Movies",local_root:"/out"},local:{state:"MISSING",checked_at:null}},
  }});
  await go(page,"activity/files?task_id=b&file=f1");
  await page.getByText(/文件与原记录不匹配/).waitFor();
  assert.equal(await page.getByRole("button",{name:"补建此 STRM"}).count(),0);
  await go(page,"activity/files?task_id=a&file=f1");
  await page.getByRole("dialog").getByText("本地缺失",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"重试此文件"}).count(),0);
  for(const name of ["补建此 STRM","同步整个根目录"])
    assert.equal(await page.getByRole("button",{name}).isDisabled(),true);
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
    if(url.pathname==="/api/v1/media-files/by-remote"){
      reads.push(Object.fromEntries(url.searchParams));
      return {json:detail("f2","b")};
    }
  }});
  await go(page,"activity/files?task_id=a&file=f1");
  await page.getByRole("button",{name:"副库 · 核对该输出"}).click();
  await page.getByLabel("影片追踪").getByText("主库 ·",{exact:false}).waitFor();
  assert.deepEqual(reads,[{task_id:"b",file_id:file.file_id}]);
  assert.equal(new URL(page.url()).hash,"#/activity/files?task_id=a&file=f1");
  await page.getByRole("button",{name:"返回原文件"}).click();
  await page.getByRole("button",{name:"副库 · 核对该输出"}).waitFor();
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
  const commands = ["postgres pg_restore", "pgtools pg_restore", "no-deps vane migrate", "vane verify-restore", "vane prepare-recovery"];
  let previous = -1;
  for (const command of commands) {
    const index = guide.indexOf(command);
    assert.ok(index > previous, command);
    previous = index;
  }
  assert.match(guide, /确认恢复后台调度/);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
  assert.deepEqual(writes,[]);
});

test("NAS maintenance blocks upgrades during recovery while keeping backup available", async t => {
  const page = await consolePage(t, {extra:{
    "/api/v1/overview":{recovery:{held:true, prepared_at:"2026-12-19T00:00:00Z", admitted_at:null}},
  }});
  await go(page,"settings/reference");
  await page.getByRole("button",{name:"版本升级"}).click();
  await page.getByLabel("目标版本").fill("0.5.0");
  await page.getByText(/当前处于暂停保护中，请先恢复后台调度后再执行升级/).waitFor();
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
      if (expired && req.url().endsWith("/sync-tasks"))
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
  assert.equal(await modal.getByRole("button", { name: /电影/ }).isDisabled(), true);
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
  assert.equal(await page.getByRole("dialog").getByText(/App ID/).count(),0);
  await page.getByRole("button", {name:"生成授权二维码"}).click();
  await page.getByLabel("115 App ID").fill("456");
  await page.getByRole("button", {name:"保存 App ID"}).click();
  await page.getByLabel("115 App ID").waitFor({state:"hidden"});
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
  const editor = page.getByRole("dialog", { name: "编辑收件箱" });
  const outer = editor.locator("summary").filter({hasText:"自定义改名规则"});
  await outer.click();
  const step = editor.getByLabel("编辑视频名管道步骤 2", {exact:true});
  await step.click();
  const field = editor.getByLabel("视频名管道步骤 2正则", {exact:true});
  await field.fill("");
  await step.click();
  await outer.click();
  await editor.getByRole("button", {name:"保存收件箱"}).click();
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

test("server editor probes only an explicit draft key", async (t) => {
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
  const tip = page.getByRole("tooltip").filter({ hasText: "本机最多保留 7 天" });
  await help.tap();
  await tip.waitFor();
  const box = await tip.boundingBox();
  const anchor = await help.boundingBox();
  assert.ok(box.x >= 0 && box.x + box.width <= 390 && box.y >= 0 && box.y + box.height <= 844);
  assert.ok(Math.min(Math.abs(box.y - anchor.y - anchor.height), Math.abs(anchor.y - box.y - box.height)) <= 12);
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

test("playback links preserve scope across legacy links, settings starts at NAS", async t => {
  const page = await consolePage(t);
  await go(page, "settings/diagnostics?task_id=a&media_server_id=srv-1&sample_id=f1");
  await page.getByRole("heading",{level:1,name:"设置"}).waitFor();
  const nav = page.getByRole("navigation",{name:"主导航"});
  assert.equal(await nav.locator('[aria-current="page"]').innerText(),"设置");
  await page.getByRole("link",{name:"查看相关播放诊断"}).click();
  await page.waitForURL("**/#/media/diagnostics?task_id=a&server_id=srv-1");
  await page.getByRole("link",{name:"前往链路自检"}).click();
  await page.waitForURL("**/#/settings/diagnostics?task_id=a&media_server_id=srv-1");
  await nav.getByText("设置",{exact:true}).click();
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
  const stats = page.getByRole("heading",{name:"最近影片"});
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
    "/api/v1/media-servers":[server("srv-1","主服",{listen_port:10033}),server("srv-2","副服",{path_prefix_map:[]}),server("srv-3","未授权")],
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
  const client = page.getByRole("region",{name:"客户端试播"});
  await client.getByText("http://10.0.0.60:10033",{exact:true}).waitFor();
  assert.equal(await client.getByRole("button",{name:"复制播放入口"}).getAttribute("type"),"button");
  assert.equal(probes.length,0);
  await page.getByText(/进阶：端到端/).click();
  const toggle = page.getByRole("switch",{name:/附加模拟用户/});
  await toggle.click();
  await page.getByLabel("代理入口地址").fill("http://first.example");
  await page.getByLabel("媒体用户令牌（临时）").fill("test-only");
  const target = page.getByLabel("自检媒体服务器");
  await target.selectOption("srv-2");
  await page.getByText(/副服 预计读取/).waitFor();
  assert.equal(await client.getByRole("button",{name:"复制播放入口"}).count(),0);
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
    return {json:{results:[{index:0,success:true}]}};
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
    if(path.endsWith("/op1/naming")) return {json:{...plan,run_id:"op1",plan_hash:"new"}};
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
  await click("应用命名修改");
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

test("foreground idle pauses the overview, wakes once and respects manual pause", async t => {
  const reads = [];
  const page = await consolePage(t, {clock:true, handle(req) {
    if (req.method() === "GET") reads.push(new URL(req.url()).pathname);
  }});
  await page.clock.pauseAt(new Date("2026-12-06T04:00:10Z"));
  await page.getByText("自动 30s", {exact:true}).waitFor();
  await page.keyboard.press("Shift");
  await page.clock.fastForward(110000);
  await page.mouse.move(30,30);
  await page.clock.fastForward(110000);
  await page.getByText("自动 30s", {exact:true}).waitFor();
  await page.clock.runFor(10001);
  await page.getByText("空闲暂停", {exact:true}).waitFor();
  await page.waitForLoadState("networkidle");
  reads.length = 0;
  await page.clock.runFor(180000);
  await page.waitForLoadState("networkidle");
  assert.deepEqual(reads, []);
  await page.keyboard.press("Shift");
  await page.mouse.move(40,40);
  await page.getByText("自动 30s", {exact:true}).waitFor();
  await page.waitForLoadState("networkidle");
  assert.deepEqual(reads.sort(), ["overview","overview/metrics","overview/recent","playback-failures","sync-tasks"].map(path => "/api/v1/"+path));
  await page.getByRole("button",{name:/自动刷新设置/}).click();
  await page.getByRole("button",{name:"暂停自动刷新"}).click();
  await page.getByText("已暂停", {exact:true}).waitFor();
  reads.length = 0;
  await page.clock.fastForward(130000);
  await page.mouse.move(50,50);
  await page.clock.runFor(60000);
  await page.waitForLoadState("networkidle");
  assert.deepEqual(reads, []);
});

test("idle home refreshes only the unfinished organizer summary until completion", async t => {
  const item={id:"live",rule:"测试收件箱",status:"RUNNING",updated_at:"2026-12-06T04:00:00Z"};
  const reads=[];
  const page=await consolePage(t,{clock:true,extra:{
    "/api/v1/overview/recent":{videos:[],downloads:[],organizing:[item]},
  },handle(req){ if(req.method()==="GET") reads.push(new URL(req.url()).pathname); }});
  await page.getByText("正在进行",{exact:true}).waitFor();
  await page.clock.fastForward(130000);
  await page.getByText("空闲暂停",{exact:true}).waitFor();
  await page.waitForLoadState("networkidle");
  reads.length=0;
  item.status="COMPLETED";
  await page.clock.runFor(10000);
  await page.getByText(/测试收件箱 · 已完成/).waitFor();
  await page.clock.runFor(60000);
  assert.deepEqual(reads,["/api/v1/overview/recent"]);
  assert.equal(await page.getByText("正在进行").count(),0);
});

test("foreground idle keeps active sync fresh and pauses when it finishes", async t => {
  const counts = {active_runs:"1",tasks_total:"1",servers_total:"1"};
  let reads = 0;
  const page = await consolePage(t, {clock:true,extra:{"/api/v1/overview":{counts}},
    handle(req) { if(req.url().endsWith("/overview")) reads++; },
  });
  await page.getByText("自动 10s", {exact:true}).waitFor();
  await page.clock.fastForward(130000);
  await page.waitForLoadState("networkidle");
  await page.getByText("仅更新进度", {exact:true}).waitFor();
  const before = reads;
  counts.active_runs = "0";
  await page.clock.runFor(10000);
  await page.getByText("空闲暂停",{exact:true}).waitFor();
  await page.clock.runFor(60000);
  assert.equal(reads,before+1);
});

test("overview suspends hidden timers and adapts to pending events on return", async t => {
  const counts = {active_runs:"0",events_pending:"0",tasks_total:"1",servers_total:"1"};
  let reads = 0;
  const page = await consolePage(t, {clock:true, extra:{"/api/v1/overview":{counts}},
    handle(req) { if (req.url().endsWith("/overview")) reads++; },
  });
  const button = page.getByRole("button",{name:/自动刷新设置/});
  await button.getByText("自动 30s").waitFor();
  await page.waitForLoadState("networkidle");
  const visibility = state => page.evaluate(value => {
    Object.defineProperty(document, "visibilityState", {configurable:true,value});
    document.dispatchEvent(new Event("visibilitychange"));
  }, state);
  await visibility("hidden");
  const before = reads;
  await page.clock.runFor(90000);
  assert.equal(reads, before);
  counts.events_pending = "1";
  await visibility("visible");
  await button.getByText("自动 10s").waitFor();
  assert.equal(reads, before+1);
  counts.events_pending = "0";
  await page.clock.runFor(10000);
  await button.getByText("自动 30s").waitFor();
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
    await page.getByText(scenario==="empty"?"连接你的网盘":"最近影片",{exact:true}).waitFor();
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
    const rounds = scenario === "running" ? 6 : 2;
    for (let i=0;i<rounds;i++) {
      const done = page.waitForResponse(r => r.url().endsWith("/overview"));
      await page.clock.runFor(60000 / rounds);
      await done;
      await page.waitForLoadState("networkidle");
    }
    t.diagnostic(JSON.stringify({scenario,counts,peak,failures}));
    assert.equal(failures,0);
    assert.equal(counts["/api/v1/overview"],rounds);
    assert.equal(counts["/api/v1/overview/metrics"] ?? 0, scenario==="empty" ? 0 : 1);
    assert.deepEqual(Object.keys(counts).filter(path=>/offline-|directories|profile|quota/.test(path)), []);
    for (const config of ["settings/nas","settings/115","media-servers"])
      assert.equal(counts["/api/v1/"+config] ?? 0,0);
    await Promise.all([
      page.waitForResponse(r=>r.url().endsWith("/sync-tasks")),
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

test("maintenance switch toggles background scheduling pause and resume without invoking recovery admit", async t => {
  const recovery = { held: false, mode: "maintenance", prepared_at: null, admitted_at: "2026-12-19T00:05:00Z" };
  const writes = [];
  const page = await consolePage(t, {
    extra: { "/api/v1/overview": { recovery } },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/recovery/pause" && req.method() === "POST") {
        writes.push("pause");
        recovery.held = true;
        recovery.mode = "maintenance";
        recovery.prepared_at = "2026-12-19T00:00:00Z";
        recovery.admitted_at = null;
        return { json: { recovery } };
      }
      if (path === "/api/v1/recovery/resume" && req.method() === "POST") {
        writes.push("resume");
        recovery.held = false;
        recovery.mode = "maintenance";
        recovery.prepared_at = null;
        recovery.admitted_at = "2026-12-19T00:05:00Z";
        return { json: { recovery } };
      }
      if (path === "/api/v1/recovery/admit" && req.method() === "POST") {
        writes.push({ admit: JSON.parse(req.postData() || "{}") });
        recovery.held = false;
        recovery.mode = "maintenance";
        recovery.prepared_at = null;
        recovery.admitted_at = "2026-12-19T00:06:00Z";
        return { status: 204 };
      }
    },
  });
  await go(page, "settings/reference");
  await page.getByText("当前状态：正常运行中").waitFor();
  await page.getByRole("button", { name: "暂停后台调度" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("当前状态：日常维护暂停中（后台调度已暂停）").waitFor();
  await page.getByRole("button", { name: "继续后台调度" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("当前状态：正常运行中").waitFor();

  // Optional explicit mount rebind confirmation requires checkbox acknowledgement and hits /admit.
  await page.getByRole("button", { name: "暂停后台调度" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "确认", exact: true }).click();
  await page.getByRole("button", { name: "核对挂载并重绑恢复" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("checkbox").check();
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("当前状态：正常运行中").waitFor();
  assert.deepEqual(writes, ["pause", "resume", "pause", { admit: { acknowledge_current_state: true } }]);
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

test("webhook client credentials can be created with one-time token and revoked in UI", async (t) => {
  const clients = [];
  const calls = [];
  const page = await consolePage(t, {
    viewport: { width: 390, height: 844 },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/sync-tasks/a/webhook-clients" && req.method() === "GET") {
        return { json: clients };
      }
      if (path === "/api/v1/sync-tasks/a/webhook-clients" && req.method() === "POST") {
        const body = req.postDataJSON();
        calls.push({ create: body });
        clients.push({ id: "wc-1", task_id: "a", name: body.name, enabled: true });
        return { status: 201, json: { id: "wc-1", task_id: "a", token: "vane_deadbeef01" } };
      }
      if (path === "/api/v1/webhook-clients/wc-1" && req.method() === "DELETE") {
        calls.push({ revoke: "wc-1" });
        clients[0].enabled = false;
        return { status: 204 };
      }
    },
  });
  await go(page, "settings/webhook");
  await page.getByLabel("凭据名称").fill("MoviePilot");
  await page.getByRole("button", { name: "签发凭据" }).click();
  await page.getByText("vane_deadbeef01", { exact: true }).waitFor();
  await page.getByText("MoviePilot", { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  await page.getByRole("button", { name: "我已保存，关闭提示" }).click();
  assert.equal(await page.getByText("vane_deadbeef01").count(), 0);
  await page.getByRole("button", { name: "吊销" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("已吊销", { exact: true }).waitFor();
  assert.deepEqual(calls, [{ create: { name: "MoviePilot" } }, { revoke: "wc-1" }]);
});

test("managed password survives login and does not offer online rotation", async t => {
  const page = await consolePage(t, {autoLogin:false, sessionHandle(req, session) {
    if (req.method() === "GET") return {status:401,headers:{"x-vane-login":"managed"},json:{}};
    if (req.method() === "PUT") {
      session.active = true;
      session.csrf = "a".repeat(64);
      return {json:{csrf_token:session.csrf,expires_at:session.expires_at}};
    }
  }});
  await page.getByLabel("管理密码",{exact:true}).fill("fixture-pass");
  await page.getByRole("button",{name:"进入控制台"}).click();
  await page.getByRole("button",{name:"退出"}).waitFor();
  await go(page,"settings/security");
  await page.getByText("管理密码由环境变量指定").waitFor();
  assert.equal(await page.getByLabel("当前管理密码").count(),0);
});

test("admin password change validates locally, rotates browser CSRF session, and shows reset environment hint", async (t) => {
  const newCsrf = "b".repeat(64);
  const passwordCalls = [];
  let sawNewCsrf = false;
  const page = await consolePage(t, {
    sessionHandle(req, session) {
      if (req.method() === "GET" && session.active) {
        return {
          headers: { "x-vane-login": "password" },
          json: { csrf_token: session.csrf, expires_at: session.expires_at },
        };
      }
    },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/session/password" && req.method() === "POST") {
        const body = req.postDataJSON();
        passwordCalls.push(body);
        if (body.current_password === "wrong-current-pass") {
          return { status: 400, json: { error: { code: "invalid_current_password", message: "当前密码不正确" } } };
        }
        return { json: { csrf_token: newCsrf, expires_at: "2099-12-06T16:00:00Z" } };
      }
      if (path === "/api/v1/recovery/pause" && req.method() === "POST") {
        sawNewCsrf = req.headers()["x-vane-csrf"] === newCsrf;
        return { json: { recovery: { held: true, prepared_at: "2026-12-19T00:00:00Z", admitted_at: null } } };
      }
    },
  });
  await page.reload();
  await go(page, "settings/security");
  await page.getByRole("heading", { name: "修改管理密码" }).waitFor();
  await page.getByLabel("当前管理密码").fill("wrong-current-pass");
  await page.getByLabel("新管理密码（至少 8 位）").fill("rotate99");
  await page.getByLabel("确认新密码").fill("different-secret-99");
  await page.getByRole("button", { name: "更新管理密码" }).click();
  await page.getByText("两次输入的新密码须完全一致").waitFor();
  assert.equal(passwordCalls.length, 0);

  await page.getByLabel("确认新密码").fill("rotate99");
  await page.getByRole("button", { name: "更新管理密码" }).click();
  await page.getByText("当前密码不正确").waitFor();

  await page.getByLabel("当前管理密码").fill("original-secret-11");
  await page.getByRole("button", { name: "更新管理密码" }).click();
  await page.getByText("管理密码已更新，其他设备会话已失效").waitFor();
  assert.equal(passwordCalls.length, 2);

  // Subsequent authenticated mutations automatically use the rotated CSRF token.
  await go(page, "settings/reference");
  await page.getByRole("button", { name: "暂停后台调度" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("已进入维护暂停模式").waitFor();
  assert.equal(sawNewCsrf, true);

  // Logging out in password mode displays the environment reset hint.
  await page.getByRole("button", { name: "退出" }).click();
  await page.getByText(/VANE_ADMIN_PASSWORD/).waitFor();
});

test("managed STRM migration previews affected files asynchronously and executes after confirmation", async t => {
  const requests = [];
  let latestJob = null;
  let polls = 0;
  const page = await consolePage(t, {
    extra: {
      "/api/v1/settings/nas": {
        ip: "192.168.1.20",
        resolver_port: 10032,
        managed_videos: 12,
        version: "v1",
        base: "http://192.168.1.20:10032",
      },
    },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/settings/nas/strm-migration/jobs/latest" && req.method() === "GET") {
        if (latestJob && latestJob.status === "running") {
          polls += 1;
          if (polls >= 1) {
            latestJob = {
              ...latestJob,
              status: "completed",
              finished_at: "2026-12-20T05:00:02Z",
              progress: { ...latestJob.progress, completed_tasks: 1, current_task_name: null, scanned: 12, already_current: 2, eligible: 8, rewritten: latestJob.dry_run ? 0 : 8, missing: 1, conflicts: 1, errors: 0 },
              report: {
                dry_run: latestJob.dry_run,
                target_base: "http://192.168.1.20:10032",
                total_scanned: 12,
                already_current: 2,
                eligible: 8,
                rewritten: latestJob.dry_run ? 0 : 8,
                missing: 1,
                conflicts: 1,
                errors: 0,
                tasks: [{
                  task_id: "t1",
                  task_name: "电影库",
                  local_root: "/media/movies",
                  status: "ok",
                  scanned: 12,
                  already_current: 2,
                  eligible: 8,
                  rewritten: latestJob.dry_run ? 0 : 8,
                  missing: 1,
                  conflicts: 1,
                  errors: 0,
                  conflict_samples: ["Demo/edited.strm"],
                }],
              },
            };
          }
        }
        return { json: { job: latestJob } };
      }
      if (path !== "/api/v1/settings/nas/strm-migration/jobs" || req.method() !== "POST") return;
      const body = req.postDataJSON();
      requests.push(body);
      polls = 0;
      latestJob = {
        job_id: body.dry_run ? "job-preview" : "job-exec",
        status: "running",
        dry_run: body.dry_run,
        target_base: "http://192.168.1.20:10032",
        progress: {
          total_tasks: 1,
          completed_tasks: 0,
          current_task_name: "电影库",
          total_videos: 12,
          scanned: 6,
          already_current: 1,
          eligible: 4,
          rewritten: body.dry_run ? 0 : 4,
          missing: 1,
          conflicts: 0,
          errors: 0,
        },
        report: null,
        error: null,
        started_at: "2026-12-20T05:00:00Z",
        finished_at: null,
      };
      return { status: 202, json: latestJob };
    },
  });
  await go(page, "settings/nas");
  const execute = page.getByRole("button", { name: "执行批量改写" });
  assert.equal(await execute.isDisabled(), true);
  await page.getByRole("button", { name: "预览待迁移 STRM" }).click();
  await page.getByText("预览结果（未写入）").waitFor();
  await page.getByText("跳过样本：Demo/edited.strm").waitFor();
  assert.equal(await execute.isDisabled(), false);
  await execute.click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("checkbox").click();
  await dialog.getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("执行完成").waitFor();
  assert.deepEqual(requests, [{ dry_run: true }, { dry_run: false }]);
});

test("organizer editor enables append_folder for SEASONS layout and forwards existing season entries in sample preview", async t => {
  const previewPayloads = [];
  const savedPayloads = [];
  const seriesRule = {
    ...organizerRule,
    target_dir_path: "/Series/Show (2024)",
    config: { ...organizerConfig, cleanup_mode: "KEEP", layout: "SEASONS" },
  };
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [seriesRule], write_enabled: false } },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/previews/organizer-rule") {
        previewPayloads.push(req.postDataJSON());
        return { json: { ...organizerPlan, traces: organizerTraces } };
      }
      if (path === "/api/v1/organizer/rules/org1" && req.method() === "PATCH") {
        savedPayloads.push(req.postDataJSON());
        return { json: { ...seriesRule, ...req.postDataJSON() } };
      }
    },
  });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "编辑" }).click();
  const appendSwitch = page.getByRole("switch", { name: /追加到已选作品目录/ });
  await appendSwitch.waitFor();
  await appendSwitch.click();
  const existingBox = page.getByLabel("试跑时模拟已有文件（每行一个，仅用于样本）");
  await existingBox.fill("Season 01/Show - S01E01.mkv");
  await page.getByText("用样本测试整理规则").click();
  await Promise.all([
    page.waitForResponse(r => new URL(r.url()).pathname === "/api/v1/previews/organizer-rule" && r.request().method() === "POST"),
    page.getByRole("button", { name: "试跑" }).click(),
  ]);
  await page.getByRole("button", { name: "保存收件箱" }).click();
  await page.getByRole("heading", { name: "编辑收件箱" }).waitFor({ state: "detached" });
  assert.equal(previewPayloads[0].config.layout, "SEASONS");
  assert.equal(previewPayloads[0].config.append_folder, "Show (2024)");
  assert.deepEqual(previewPayloads[0].existing_target_names, ["Season 01/Show - S01E01.mkv"]);
  assert.equal(savedPayloads[0].config.layout, "SEASONS");
  assert.equal(savedPayloads[0].config.append_folder, "Show (2024)");
});

test("single server saves without path mapping or explicit port", async t => {
  const writes = [];
  const page = await consolePage(t, {
    extra: {
      "/api/v1/settings/nas": { ip: "192.168.1.20", base: "http://192.168.1.20:10032", strict: true, proxy_port: 10033 },
      "/api/v1/media-servers": [],
    },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/media-servers/test" && req.method() === "POST") {
        return { json: [{ id: "lib-1", name: "Movies" }] };
      }
      if (path === "/api/v1/media-servers" && req.method() === "POST") {
        const body = req.postDataJSON();
        writes.push(body);
        return { status: 201, json: { id: "srv-new", ...body } };
      }
    },
  });
  await go(page, "media/servers/new");
  await page.getByLabel("服务器名称").fill("家庭 Emby");
  await page.getByLabel("上游地址").fill("http://192.168.1.20:8096");
  await page.getByLabel("API Key").fill("secret-key");
  await page.getByRole("button", { name: "保存服务器" }).first().click();
  await page.waitForURL("**/#/media/servers/srv-new");
  assert.equal(writes.length, 1);
  assert.equal(writes[0].listen_port, 10033);
  assert.equal(writes[0].resolver_host, undefined);
  assert.deepEqual(writes[0].resolver_allow_cidrs, undefined);
});

test("NAS settings stay in place after saving and hides STRM migration when zero managed videos exist", async t => {
  let saved = false;
  const page = await consolePage(t, {
    handle(req) {
      if (new URL(req.url()).pathname === "/api/v1/settings/nas") {
        if (req.method() === "PUT") {
          saved = true;
          return { json: { ip: "192.168.1.20", resolver_port: 10032, managed_videos: 0, version: "v1", base: "http://192.168.1.20:10032", strict: true, proxy_port: 10033 } };
        }
        return { json: saved
          ? { ip: "192.168.1.20", resolver_port: 10032, managed_videos: 0, version: "v1", base: "http://192.168.1.20:10032", strict: true, proxy_port: 10033 }
          : { ip: null, resolver_port: 10032, managed_videos: 0, version: null, base: "http://vane:10032", strict: true, proxy_port: 10033 } };
      }
    },
  });
  await go(page, "settings/nas");
  await page.getByLabel("NAS IP").fill("192.168.1.20");
  assert.equal(await page.getByText("受管 STRM 地址迁移").count(), 0);
  await page.getByRole("button", { name: "保存 NAS 地址" }).click();
  await page.getByText("NAS 地址已保存").waitFor();
  assert.equal(new URL(page.url()).hash,"#/settings/nas");
});

test("output directory picker creates a new subdirectory under /media and enters it for selection", async t => {
  const dirs = [];
  const created = [];
  const page = await consolePage(t, {
    handle(req) {
      const url = new URL(req.url());
      if (url.pathname === "/api/v1/output-directories" && req.method() === "GET") {
        const p = url.searchParams.get("path") || "";
        return { json: { directories: p === "" ? dirs : [], truncated: false } };
      }
      if (url.pathname === "/api/v1/output-directories" && req.method() === "POST") {
        const body = req.postDataJSON();
        created.push(body);
        dirs.push(body.name);
        return { status: 201, json: { path: body.name, absolute_path: `/media/${body.name}` } };
      }
    },
  });
  await go(page, "tasks/new");
  await page.getByRole("button", { name: "浏览本地目录" }).click();
  await page.getByLabel("新建子目录名称").fill("Movies");
  await page.getByRole("button", { name: "新建子目录" }).click();
  const pick = page.getByRole("button", { name: "选用当前目录" });
  await page.waitForFunction(() => {
    const btn = [...document.querySelectorAll("button")].find(b => b.textContent?.includes("选用当前目录"));
    return btn && !btn.disabled;
  });
  await pick.click();
  assert.equal(await page.getByLabel("本地输出目录（容器内路径）").inputValue(), "/media/Movies");
  assert.deepEqual(created, [{ parent: "", name: "Movies" }]);
});

test("organizer editor enables merge_existing_folders for library-root SEASONS rules", async t => {
  const previewPayloads = [];
  const savedPayloads = [];
  const seriesRule = {
    ...organizerRule,
    target_dir_path: "/Series",
    config: { ...organizerConfig, cleanup_mode: "KEEP", layout: "SEASONS" },
  };
  const page = await consolePage(t, {
    extra: { "/api/v1/organizer/rules": { rules: [seriesRule], write_enabled: false } },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/previews/organizer-rule") {
        previewPayloads.push(req.postDataJSON());
        return { json: { ...organizerPlan, traces: organizerTraces } };
      }
      if (path === "/api/v1/organizer/rules/org1" && req.method() === "PATCH") {
        savedPayloads.push(req.postDataJSON());
        return { json: { ...seriesRule, ...req.postDataJSON() } };
      }
    },
  });
  await go(page, "storage/organizer");
  await page.getByRole("button", { name: "编辑" }).click();
  const mergeSwitch = page.getByRole("switch", { name: /同名剧集自动追加到已有目录/ });
  await mergeSwitch.waitFor();
  await mergeSwitch.click();
  const existingBox = page.getByLabel("试跑时模拟已有文件（每行一个，仅用于样本）");
  await existingBox.fill("Show (2024)/Season 01/Show - S01E01.mkv");
  await page.getByText("用样本测试整理规则").click();
  await Promise.all([
    page.waitForResponse(r => r.url().endsWith("/api/v1/previews/organizer-rule") && r.ok()),
    page.getByRole("button", { name: "试跑" }).click(),
  ]);
  await page.getByRole("button", { name: "保存收件箱" }).click();
  await page.getByRole("heading", { name: "编辑收件箱" }).waitFor({ state: "detached" });
  assert.equal(previewPayloads[0].config.merge_existing_folders, true);
  assert.equal(previewPayloads[0].config.append_folder, undefined);
  assert.deepEqual(previewPayloads[0].existing_target_names, ["Show (2024)/Season 01/Show - S01E01.mkv"]);
  assert.equal(savedPayloads[0].config.merge_existing_folders, true);
});

test("new media server accepts empty mapping and uses global resolver settings", async t => {
  const writes = [];
  const page = await consolePage(t, {
    handle(req) {
      if (new URL(req.url()).pathname === "/api/v1/media-servers" && req.method() === "POST") {
        writes.push(req.postDataJSON());
        return { status: 201, json: { id: "srv-new", ...req.postDataJSON() } };
      }
    },
  });
  await go(page, "media/servers/new");
  await page.getByLabel(/访问域名/).fill("home.example");
  await page.getByLabel("服务器名称").fill("测试服");
  await page.getByLabel("上游地址").fill("http://192.168.1.30:8096");
  await page.getByLabel("API Key").fill("secret");
  await page.getByRole("button", { name: "保存服务器" }).first().click();
  await page.waitForFunction(()=>location.hash.indexOf("srv-new")>=0);
  assert.equal(writes.length,1);
  assert.deepEqual(writes[0].path_prefix_map,[]);
});

test("scoped API keys can be created, shown once, and revoked under integration settings", async t => {
  let keys = [];
  const page = await consolePage(t, {
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/api-keys" && req.method() === "GET") {
        return { json: keys };
      }
      if (path === "/api/v1/api-keys" && req.method() === "POST") {
        const body = req.postDataJSON();
        assert.deepEqual(body.scopes,["download_push"]);
        assert.deepEqual(body.push,{account_id:"acct",target:"sync:a",directory_id:"1234567890123456789",use_default:true});
        const created = {
          id: "key-1",
          name: body.name,
          scopes: body.scopes,
          enabled: true,
          created_at: "2026-12-20T05:00:00Z",
          revoked_at: null,
          token: "vane_key_" + "a".repeat(64),
        };
        keys = [{ ...created, token: undefined }];
        return { status: 201, json: created };
      }
      if (path === "/api/v1/api-keys/key-1" && req.method() === "DELETE") {
        keys = keys.map(k => ({ ...k, enabled: false, revoked_at: "2026-12-20T05:05:00Z" }));
        return { status: 204 };
      }
    },
  });
  await go(page, "settings/webhook");
  await page.getByRole("heading", { name: "分域 API 密钥" }).waitFor();
  await page.getByLabel("密钥用途名称").fill("油猴脚本");
  assert.ok(await page.getByRole("button",{name:"签发密钥"}).isDisabled());
  await page.getByLabel("推送账号").selectOption("acct");
  await page.getByLabel("推送目标").selectOption("sync:a");
  await page.getByRole("button", { name: "签发密钥" }).click();
  await page.getByText("vane_key_" + "a".repeat(64)).waitFor();
  await page.getByRole("button", { name: "吊销" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "确认", exact: true }).click();
  await page.getByText("已吊销", { exact: true }).waitFor();
});

test("server playback address respects Host routing and disabled servers", async t => {
  const page=await consolePage(t,{extra:{"/api/v1/media-servers":[
    server("srv-1","主服",{route_host:"emby.local",listen_port:10033}),
    server("srv-2","停用",{enabled:false,listen_port:10034}),
  ]}});
  await go(page,"media/servers");
  await page.getByText("http://emby.local:10033",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"复制播放入口"}).count(),1);
  assert.match(await page.getByRole("link",{name:"链路自检",exact:true}).getAttribute("href"),/media_server_id=srv-1/);
  await go(page,"media/servers/srv-1");
  await page.getByText("http://emby.local:10033",{exact:true}).waitFor();
  await go(page,"media/servers/srv-2");
  await page.getByLabel("服务器名称").waitFor();
  assert.equal(await page.getByRole("button",{name:"复制播放入口"}).count(),0);
});

test("task removal names the released root and only stops work after confirmation", async t => {
  const source = task("a","电影");
  source.summary.active_run = {id:"running",status:"RUNNING"};
  const deletes = [];
  const page = await consolePage(t, {handle(req) {
    const url = new URL(req.url());
    if (url.pathname !== "/api/v1/sync-tasks/a") return;
    if (req.method() !== "DELETE") return {json:source};
    deletes.push(url.search);
    return {status:204};
  }});
  await go(page, "tasks/a/settings");
  await page.getByRole("tab",{name:"同步与高级",exact:true}).click();
  const button = page.getByRole("button", {name:"停止并删除同步任务",exact:true});
  await button.click();
  const dialog = page.getByRole("dialog",{name:"确认操作"});
  await dialog.getByText(source.local_root,{exact:false}).waitFor();
  await dialog.getByRole("button",{name:"取消",exact:true}).click();
  assert.deepEqual(deletes,[]);
  await button.click();
  await dialog.getByRole("button",{name:"确认",exact:true}).click();
  await page.waitForURL("**/#/tasks");
  assert.deepEqual(deletes,["?stop=true"]);
});

test("playback diagnostics link internal failures, export filtered rows and clear", async (t) => {
  let enabled = false;
  const common = {at_ms: Date.now(), method: "GET", elapsed_ms: 52, listener: "client", player: "VidHub", steps: []};
  const rows = [
    {...common, id: "progress", kind: "progress", status: 204, action: "passthrough", position_ticks: "750000000"},
    {...common, id: "stream", kind: "stream", status: 500, action: "origin", reason: "playback_policy", resource: "shared", range: "bytes=321-"},
    {...common, id: "internal", kind: "resolve", status: 404, action: "reject", reason: "resolver_scope", resource: "shared", listener: "internal"},
  ];
  let reads = 0;
  const page = await consolePage(t, {clock:true, handle(req) {
    if (new URL(req.url()).pathname !== "/api/v1/playback-diagnostics") return;
    if (req.method() === "GET") reads++;
    if (req.method() === "PUT") {
      enabled = req.postDataJSON().enabled;
      return {status: 204};
    }
    return {json: {remaining_secs: enabled ? 900 : 0, capacity: 200, rows: enabled ? rows : []}};
  }});
  await go(page, "media/diagnostics");
  const start = page.getByText("开启诊断 15 分钟");
  await start.waitFor();
  await page.waitForLoadState("networkidle");
  const before = reads;
  await page.clock.runFor(65000);
  assert.equal(reads, before);
  await start.click();
  await page.getByText(/进度 00:01:15/).waitFor();
  await page.getByLabel("筛选播放追踪").fill("stream");
  await page.getByText("最新在前 · 1 条").waitFor();
  await page.locator("summary").filter({hasText: "500"}).click();
  await page.getByText(/Range bytes=321-/).waitFor();
  await page.getByText("同一片源 · shared").first().click();
  await page.getByText("最新在前 · 2 条").waitFor();
  await page.locator("summary").filter({hasText: "404"}).click();
  await page.getByText(/内部取源范围和转发头/).waitFor();
  const download = page.waitForEvent("download");
  await page.getByText("导出脱敏记录").click();
  assert.deepEqual(JSON.parse(await readFile(await (await download).path(), "utf8")), rows.slice(1));
  await page.getByText("停止并清空").click();
  await start.waitFor();
  assert.equal(enabled, false);
});

test("automatic prewarm counters and retry stay separate from manual scans", async (t) => {
  let retries = 0;
  let all = false;
  const page = await consolePage(t, {handle(req) {
    const path = new URL(req.url()).pathname;
    if (path.endsWith("/prewarm/run") && req.method() === "POST") {
      all = new URL(req.url()).searchParams.get("all") === "true";
      return {json:{}};
    }
    if (path.endsWith("/prewarm/retry") && req.method() === "POST") {
      retries++;
      return {json:{queued:2}};
    }
    if (path.endsWith("/prewarm")) {
      const view = prewarm({automatic_pending: retries ? 3 : 1, automatic_failed: retries ? 0 : 2, automatic_warmed: 7, automatic_skipped: 4});
      view.config.auto_new = true;
      if (all) Object.assign(view.state, {checked:1, warmed:1, backfill:{checked:100,warmed:10,skipped:90,failed:0}});
      return {json:view};
    }
  }});
  await go(page,"tasks/a/media");
  await page.getByText("已补齐 7").waitFor();
  await page.getByText("已跳过 4").waitFor();
  await page.getByRole("button",{name:"重试失败项"}).click();
  await page.getByText("待处理 3").waitFor();
  assert.equal(retries,1);
  assert.equal(await page.getByRole("button",{name:"重试失败项"}).count(),0);
  await page.getByRole("button",{name:"补齐存量"}).click();
  await page.getByText("存量补热 · 累计已检查 101").waitFor();
  await page.getByText("已补齐 11").waitFor();
});

test("activity logs filter and group playback, search titles and reveal technical details on mobile", async t => {
  const page = await consolePage(t, {viewport:{width:390,height:844},handle(req) {
    const {pathname,searchParams:p}=new URL(req.url());
    if (pathname !== "/api/v1/logs") return;
    const row = {id:"1",node_id:"all",at:"2026-12-08T01:00:00Z",kind:"playback",category:"playback",level:"INFO",
      title:"星际穿越",summary:"VidHub · 直链跳转 · HTTP 302 · 直链缓存命中",repeats:p.get("grouped")==="true"?3:1,
      target:"vane_proxy::access",message:"playback_access",fields:{status:"302"},omitted_fields:0};
    if(p.get("category")==="prewarm" && p.get("q")==="星际穿越" && p.get("level")==="WARN"){
      Object.assign(row,{kind:"service",category:"prewarm",level:"WARN",summary:"探测失败，5 分钟后重试"});
    }
    return {json:{items:[row],scope:"local_archive",next_before:null,sources:[]}};
  }});
  await go(page,"activity/logs");
  await page.getByText("× 3").waitFor();
  await page.getByText("星际穿越").click();
  await page.getByText("status=302").waitFor();
  await page.getByLabel("合并重复请求").uncheck();
  await page.getByText("× 3").waitFor({state:"detached"});
  await page.getByLabel("日志类型").selectOption("prewarm");
  await page.getByLabel("仅异常").check();
  await page.getByLabel("关键词",{exact:true}).fill("星际穿越");
  await page.getByRole("button",{name:"搜索日志"}).click();
  await page.getByText(/探测失败，5 分钟后重试/).waitFor();
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth <= innerWidth),true);
});

test("download filters persist across pages, resolve a directory once and limit selection to matches", async t => {
  const reads = [], lookups = [];
  const a = offlineTask(1, "电影甲", {status:"PENDING", wp_path_id:"1234567890123456789"});
  const b = offlineTask(2, "电影乙", {status:"COMPLETED", wp_path_id:"0"});
  const c = offlineTask(3, "电影丙", {status:"FAILED"});
  const page = await consolePage(t,{ viewport:{width:390,height:844}, handle(req) {
    const url = new URL(req.url());
    if(url.pathname.endsWith("/offline-tasks")) {
      const index=Number(url.searchParams.get("page"));
      reads.push(index);
      return {json:offlinePage(index===1 ? [a,b] : [b,c],index)};
    }
    if(url.pathname.endsWith("/directories")){
      const id=url.searchParams.get("parent_id");
      lookups.push(id);
      return {json:{current:{id,path:"/影视/待整理",name:"待整理"},directories:[],breadcrumbs:[]}};
    }
  }});
  await go(page,"storage/downloads");
  await page.getByText("保存目录 · /Movies",{exact:true}).waitFor();
  await page.getByText("保存目录 · /",{exact:true}).waitFor();
  const filter = text => page.getByRole("group",{name:"下载状态"}).getByRole("button",{name:text,exact:true}).click();
  await filter("下载中");
  await page.getByText("等待分配",{exact:true}).waitFor();
  await filter("已完成");
  assert.equal(await page.getByText("电影甲",{exact:true}).count(),0);
  await filter("失败");
  await page.getByText("本页没有匹配的云下载任务").waitFor();
  await page.getByRole("button",{name:"下一页"}).click();
  await page.getByText("电影丙",{exact:true}).waitFor();
  assert.deepEqual(lookups,[]);
  await page.getByRole("button",{name:"查询路径"}).click();
  await page.getByText("保存目录 · /影视/待整理").waitFor();
  await filter("全部");
  await page.getByLabel("搜索云下载任务").fill("待整理");
  await page.getByLabel("全选本页云下载").check();
  await page.getByText("已选 1 项").waitFor();
  await page.getByLabel("搜索云下载任务").fill("电影");
  await page.getByText(/本页 2 项 · 匹配 2 项/).waitFor();
  assert.equal(await page.getByRole("button",{name:"删除选中记录"}).count(),0);
  assert.deepEqual(reads,[1,2]);
  assert.deepEqual(lookups,["9007199254740997"]);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
});

test("foreground idle keeps an active download polling until completion", async t => {
  let done = false, reads = 0;
  const page = await consolePage(t,{clock:true,handle(req){
    if (new URL(req.url()).pathname.endsWith("/offline-tasks")) {
      reads++;
      return {json:offlinePage([offlineTask(1,"下载测试",{status:done?"COMPLETED":"DOWNLOADING"})],1)};
    }
  }});
  await page.clock.pauseAt(new Date("2026-12-06T04:00:10Z"));
  await go(page,"storage/downloads");
  await page.getByText("下载测试").waitFor();
  await page.clock.fastForward(130000);
  await page.getByText("空闲暂停",{exact:true}).waitFor();
  await page.waitForLoadState("networkidle");
  const before = reads;
  done = true;
  await page.clock.runFor(30001);
  await page.getByText(/自动刷新已暂停/).first().waitFor();
  assert.equal(reads,before+1);
  await page.clock.fastForward(600000);
  await page.waitForLoadState("networkidle");
  assert.equal(reads,before+1);
});

test("download polling pauses hidden, coalesces completions and slows down when idle", async t => {
  const quotas = [];
  let reads = 0, done = false;
  const page = await consolePage(t,{clock:true,handle(req){
    const path=new URL(req.url()).pathname;
    if (path.endsWith("/offline-quota")) {
      quotas.push(req.method());
      return {json:{quota:{count:"1500",used:"5",surplus:"1495",package:[]},updated_at:null,error:null}};
    }
    if(path.endsWith("/offline-tasks")){
      reads++;
      return {json:offlinePage([1,2].map(n=>offlineTask(n,"影片"+n,{status:done?"COMPLETED":"DOWNLOADING"})),1)};
    }
  }});
  await page.clock.pauseAt(new Date("2026-12-06T04:00:10Z"));
  await go(page,"storage/downloads");
  await page.clock.runFor(50);
  await page.getByText("影片1").waitFor();
  await page.getByText("1495 次").waitFor();
  const visible=async value=>page.evaluate(on=>{
    Object.defineProperty(document,"visibilityState",{configurable:true,value:on?"visible":"hidden"});
    document.dispatchEvent(new Event("visibilitychange"));
  },value);
  await page.clock.fastForward(29000);
  assert.equal(reads,1);
  await visible(false);
  await page.clock.fastForward(620000);
  assert.equal(reads,1);
  assert.deepEqual(quotas,["GET"]);
  const response = endpoint => page.waitForResponse(r=>new URL(r.url()).pathname.endsWith(endpoint));
  const resumed = Promise.all([response("offline-quota"),response("offline-tasks")]);
  await visible(true);
  await page.clock.runFor(10);
  await resumed;
  await page.waitForLoadState("networkidle");
  assert.equal(reads,2);
  assert.deepEqual(quotas,["GET","GET"]);
  await visible(false);
  await visible(true);
  done=true;
  await page.clock.fastForward(30000);
  await page.getByText(/每 5 分钟刷新一页/).waitFor();
  assert.equal(reads,3);
  await page.clock.fastForward(59000);
  assert.equal(quotas.length,2);
  const refreshed = response("offline-quota");
  await page.clock.fastForward(1100);
  await refreshed;
  assert.deepEqual(quotas,["GET","GET","POST"]);
  assert.equal(reads,3);
  await page.clock.fastForward(240000);
  await page.getByText("空闲暂停",{exact:true}).waitFor();
  assert.equal(reads,3);
  const idle = response("offline-tasks");
  await page.keyboard.press("Shift");
  await idle;
  assert.equal(reads,4);
  assert.equal(quotas.length,3);
  await page.getByRole("button",{name:"暂停轮询"}).click();
  await page.clock.fastForward(610000);
  assert.equal(reads,4);
  assert.equal(quotas.length,3);
  await go(page,"overview");
  await page.getByRole("heading", { name:"最近影片", exact:true }).waitFor();
  await page.clock.fastForward(610000);
  assert.equal(quotas.length,3);
  assert.equal(reads,4);
});

test("download polling refreshes idle quota at ten minutes and merges accepted submissions before leaving", async t => {
  const requests = [];
  let added = 0;
  const page = await consolePage(t,{clock:true,handle(req){
    const path=new URL(req.url()).pathname;
    if(path.endsWith("/offline-quota")){
      requests.push(req.method());
      return {json:{quota:{count:"9",used:String(added),surplus:String(9-added),package:[]},updated_at:null,error:null}};
    }
    if(path.endsWith("/offline-tasks")){
      if(req.method()==="POST"){
        added++;
        return {json:{results:[{index:0,success:true,code:0,message:"已添加",info_hash:offlineTask(added).info_hash}]}};
      }
      const tasks=Array.from({length:added},(_,i)=>offlineTask(i+1,"已提交"+(i+1),{status:"COMPLETED",wp_path_id:null}));
      return {json:offlinePage(tasks,1,{page_count:"1",count:String(added),next_page:null})};
    }
  }});
  await page.clock.pauseAt(new Date("2026-12-06T04:00:10Z"));
  await go(page,"storage/downloads");
  await page.getByText(/页面可见时每 10 分钟刷新/).waitFor();
  await page.getByText("9 次").first().waitFor();
  await page.clock.fastForward(599000);
  assert.deepEqual(requests,["GET"]);
  const nextQuota=()=>page.waitForResponse(r=>r.url().endsWith("/offline-quota"));
  await page.clock.fastForward(1100);
  await page.getByText("空闲暂停",{exact:true}).waitFor();
  assert.deepEqual(requests,["GET"]);
  const idle=nextQuota();
  await page.keyboard.press("Shift");
  await page.clock.runFor(10);
  await idle;
  for (const id of ["abc","def"]) {
    await page.getByRole("button",{name:"添加云下载"}).click();
    await page.getByPlaceholder("magnet:?xt=urn:btih:...").fill("magnet:?xt=urn:btih:"+id);
    await page.getByRole("button",{name:"保存到网盘根目录"}).click();
    const submitted=page.waitForResponse(r=>r.url().includes("/offline-tasks?") && r.request().method()==="GET");
    await page.getByRole("button",{name:"提交添加（1）"}).click();
    await submitted;
    await page.getByRole("dialog").waitFor({state:"hidden"});
  }
  assert.equal(added,2);
  await page.getByText("提交目录 · /",{exact:true}).last().waitFor();
  await page.clock.fastForward(59000);
  assert.deepEqual(requests,["GET","GET"]);
  const refreshed=nextQuota();
  await page.clock.fastForward(1100);
  await refreshed;
  await page.getByText("7 次").waitFor();
  assert.deepEqual(requests,["GET","GET","POST"]);
  await go(page,"overview");
  await page.getByRole("heading",{name:"最近影片",exact:true}).waitFor();
  await page.clock.fastForward(700000);
  assert.equal(requests.length,3);
});

test("download pagination jumps directly, polls the visible page and recovers from a smaller page count", async t => {
  const reads = [];
  let last = 25;
  let fail = false;
  const page = await consolePage(t, {clock:true, handle(req) {
    const url = new URL(req.url());
    if (!url.pathname.endsWith("/offline-tasks")) return;
    const n = Number(url.searchParams.get("page"));
    reads.push(n);
    if (fail) return {json:offlinePage([],n,{error:"读取测试失败",updated_at:null})};
    return {json:offlinePage(n > last ? [] : [offlineTask(n, "任务页"+n)], n, {
      page_count:String(last), count:last===25?"733":"720", next_page:n<last?String(n+1):null,
    })};
  }});
  await page.clock.pauseAt(new Date("2026-12-06T04:00:10Z"));
  await go(page,"storage/downloads");
  const button = name => page.getByRole("button",{name,exact:true});
  const at = n => page.getByText("任务页"+n,{exact:true}).waitFor();
  await at(1);
  await page.getByText(/共 733 项/).waitFor();
  assert.equal(await button("上一页").isDisabled(),true);
  await page.getByLabel("全选本页云下载").check();
  const input = page.getByLabel("云下载页码");
  for (const invalid of ["0","26","1.5"]) {
    await input.fill(invalid);
    await button("跳转").click();
    assert.deepEqual(reads,[1]);
  }
  await input.fill("25");
  await input.press("Enter");
  await at(25);
  await page.getByText("第 25 / 25 页").waitFor();
  assert.equal(await button("下一页").isDisabled(),true);
  assert.equal(await page.getByLabel("全选本页云下载").isChecked(),false);
  const polled = page.waitForResponse(r=>r.url().endsWith("/offline-tasks?page=25"));
  await page.clock.fastForward(31000);
  await polled;
  await page.waitForLoadState("networkidle");
  assert.deepEqual(reads,[1,25,25]);
  last=24;
  await button("刷新云下载列表").click();
  await at(24);
  await page.getByText("第 24 / 24 页").waitFor();
  await button("上一页").click();
  await at(23);
  fail=true;
  await button("下一页").click();
  await page.getByText("读取测试失败").waitFor();
  await at(23);
  fail=false;
  await input.fill("2");
  await button("跳转").click();
  await at(2);
  assert.deepEqual(reads,[1,25,25,25,24,23,24,2]);
});

test("download deletion returns to the previous page when the last record is removed", async t => {
  const reads = [];
  let deleted = false;
  const page = await consolePage(t, {handle(req) {
    const url = new URL(req.url());
    if (url.pathname.endsWith("/offline-tasks/"+offlineTask(2).info_hash) && req.method()==="DELETE") {
      deleted = true;
      return {status:204};
    }
    if (!url.pathname.endsWith("/offline-tasks")) return;
    const n = Number(url.searchParams.get("page"));
    reads.push(n);
    return {json:offlinePage([offlineTask(n,"记录"+n)], n,
      deleted ? {page_count:"1", count:"30", next_page:null} : {})};
  }});
  await go(page,"storage/downloads");
  await page.getByRole("button",{name:"下一页"}).click();
  await page.getByText("记录2",{exact:true}).waitFor();
  await page.getByLabel("全选本页云下载").check();
  await page.getByRole("button",{name:"删除选中记录"}).click();
  await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
  await page.getByText("第 1 / 1 页").waitFor();
  assert.equal(deleted,true);
  assert.deepEqual(reads,[1,2,1]);
});

test("drive browser previews a targetless policy and confirms rename without archive or cleanup", async t => {
  const root={id:"0",name:"",path:"/"};
  const inbox={id:"10",name:"视频",path:"/视频"};
  const video={id:"100",name:"旧片名.mkv",size_bytes:"200000000"};
  const policy={...organizerRule,manual:true,source_dir_id:"",source_dir_path:"",target_dir_id:"",target_dir_path:"",
    config:{...organizerConfig,cleanup_mode:"DELETE"},rule_hash:"b".repeat(64)};
  let selection;
  const page=await consolePage(t,{handle(req){
    const url=new URL(req.url());
    if(url.pathname.endsWith("/organizer/rules"))return {json:{rules:[policy],write_enabled:true}};
    if(url.pathname.endsWith("/directories"))return {json:url.searchParams.get("parent_id")==="10" ?
      {current:inbox,breadcrumbs:[root,inbox],directories:[],files:[video],next_offset:null} :
      {current:root,breadcrumbs:[root],directories:[inbox],files:[],next_offset:null}};
    if(url.pathname.endsWith("/previews/organizer-rule") || url.pathname.endsWith("/selection")){
      const payload=req.postDataJSON();
      if(payload.review) selection=payload;
      const source=(payload.review ?? payload).entries[0];
      return {json:{...organizerPlan,source_path:inbox.path,target_path:inbox.path,rule_hash:policy.rule_hash,
        items:[{...organizerPlan.items[0],item_id:"ready",cleanup:[],remove_source_dir:false,folder_name:null,
          source:{source_id:video.id,source_name:video.name,is_dir:false},files:[{source,target_name:"新片名.mkv"}]}],
        rename_only:true,cleanup_mode:"KEEP",write_enabled:true,execution_supported_item_ids:["ready"]}};
    }
  }});
  await go(page,"storage/files");
  const button=name=>page.getByRole("button",{name,exact:true});
  await button("视频").dblclick();
  await page.getByLabel("选择 旧片名.mkv",{exact:true}).check();
  await page.getByLabel("整理策略",{exact:true}).selectOption("org1");
  const mode=page.getByLabel("原地改名",{exact:true});
  assert.equal(await mode.isChecked(),true);
  await mode.uncheck();
  await button("选择本次归档目标").waitFor();
  await mode.check();
  await button("核对执行计划").click();
  await page.getByRole("region",{name:"预演结果"}).waitFor();
  assert.equal(selection.rename_only,true);
  assert.equal(selection.target_dir_id,undefined);
  assert.equal(selection.target_dir_path,undefined);
  assert.ok(await page.getByRole("region",{name:"预演结果"}).getByLabel("选择 旧片名.mkv",{exact:true}).isChecked());
  await button("执行选中整理（1）").click();
  const dialog=page.getByRole("dialog",{name:"确认操作"});
  await dialog.getByText(/原地改名 1 项.*不移动、不清理.*仅改名 · 所在目录不在同步范围内/).waitFor();
  await page.keyboard.press("Escape");
});

test("drive browser creates a manual strategy, selects mixed entries across pages and only previews", async t => {
  const root = {id:"0",name:"",path:"/"};
  const inbox = {id:"10",name:"下载目录",path:"/下载目录"};
  const archive = {id:"20",name:"归档目录",path:"/归档目录"};
  const alternate = {id:"40",name:"家庭电影",path:"/家庭电影"};
  const policy = {...organizerRule,manual:true,name:"电影策略",source_dir_id:"",source_dir_path:"",
    target_dir_path:archive.path,config:{...organizerConfig,cleanup_mode:"DELETE"},rule_hash:"b".repeat(64)};
  let created, selected;
  const reads=[], calculations=[];
  const writes=[];
  const page=await consolePage(t,{viewport:{width:390,height:844},extra:{
    "/api/v1/sync-tasks":[task("movies","家庭影院",{remote_root_path:alternate.path}),
      task("other","其他账号",{account_id:"other",remote_root_path:archive.path})]
  },handle(req){
    const url=new URL(req.url());
    if(url.pathname.endsWith("/organizer/rules")){
      if(req.method()==="POST"){created=req.postDataJSON();policy.config=created.config;return {status:201,json:policy};}
      return {json:{rules:created?[policy]:[],write_enabled:true}};
    }
    if(url.pathname.endsWith("/directories")){
      const parent=url.searchParams.get("parent_id");
      reads.push(parent);
      if(parent==="90")return {json:{current:{id:"90",path:"/下载目录/影片目录"},directories:[],files:[],next_offset:null}};
      const more=url.searchParams.get("offset")==="100";
      if(parent==="40")return {json:{current:alternate,breadcrumbs:[root,alternate],directories:[],next_offset:null}};
      if(parent==="20")return {json:{current:archive,breadcrumbs:[root,archive],directories:[],next_offset:null}};
      if(parent==="10")return {json:{current:inbox,breadcrumbs:[root,inbox],
        directories:more?[]:[{id:"90",name:"影片目录",path:"/下载目录/影片目录"}],
        files:more?[{id:"9007199254740995",name:"独立电影.mkv",size_bytes:"9999999999"}]:
          [{id:"102",name:"跳过我.mp4",size_bytes:"100000000"}],next_offset:more?null:"100"}};
      return {json:{current:root,breadcrumbs:[root],directories:[inbox,archive,alternate],files:[],next_offset:null}};
    }
    if(url.pathname.endsWith("/previews/organizer-rule")){
      const body = req.postDataJSON();
      calculations.push(body);
      const video=body.entries.find(e => !e.is_dir);
      const name=body.edits[0]?.file_stem ?? "原名";
      return {json:{items:[{...organizerPlan.items[0],cleanup:[],remove_source_dir:false,source:{source_id:video.file_id,source_name:video.name,is_dir:false},
        files:[{source:video,target_name:name+".mkv"}]}],naming_groups:[{source_id:video.file_id,videos:[video]}]}};
    }
    if(url.pathname.endsWith("/selection")){
      selected=req.postDataJSON();
      return {json:{...organizerPlan,target_path:selected.target_dir_path,addon_order:selected.addon_order,source_path:inbox.path,rule_hash:policy.rule_hash,cleanup_mode:"DELETE",write_enabled:true,execution_supported_item_ids:["ready"]}};
    }
    if(url.pathname.endsWith("/execute"))writes.push(req.postDataJSON());
  }});
  await go(page,"storage/files");
  const button=name=>page.getByRole("button",{name,exact:true});
  await button("下载目录").dblclick();
  await page.getByLabel("选择 影片目录").check();
  await button("加载更多").click();
  await page.getByLabel("搜索当前目录").fill("独立");
  await page.getByLabel("选择 独立电影.mkv").check();
  await page.getByText("已选 2 / 200 项").waitFor();
  await button("新增策略").click();
  const editor=page.getByRole("dialog",{name:"新增整理策略"});
  assert.equal(await editor.getByText("收件箱目录",{exact:true}).count(),0);
  assert.equal(await editor.getByRole("switch",{name:/定时检查/}).count(),0);
  await editor.getByLabel("策略名称").fill("电影策略");
  await editor.getByLabel("选择归档目标目录").click();
  await editor.getByRole("button",{name:/归档目录/}).filter({hasText:"归档目录"}).click();
  await editor.getByRole("button",{name:"选择当前目录"}).click();
  await editor.getByRole("tab",{name:"附属文件与清理"}).click();
  await editor.getByLabel("杂项清理方式").selectOption("DELETE");
  await editor.getByText(/其余图片、NFO 和未匹配字幕保留原位/).waitFor();
  assert.equal(await editor.getByRole("switch",{name:/保留图片/}).count(),0);
  await editor.getByRole("switch",{name:"同名 NFO 跟随视频"}).click();
  await editor.getByRole("switch",{name:"字幕跟随视频"}).click();
  await editor.getByRole("tab",{name:"命名规则"}).click();
  await button("添加 LTX 后缀").click();
  await button("自定义附加策略").click();
  assert.equal(await button("保存策略").isDisabled(),true);
  await editor.getByLabel("附加策略名称").fill("收藏");
  await editor.getByLabel("标记内容").fill("精选");
  await editor.getByLabel("分隔符",{exact:true}).fill("_");
  await editor.getByLabel("标记位置").selectOption("PREFIX");
  await editor.getByLabel("文件夹名",{exact:true}).check();
  await button("应用附加策略").click();
  await button("上移 收藏").click();
  await button("保存策略").click();
  await editor.waitFor({state:"hidden"});
  assert.equal(created.manual,true);
  assert.deepEqual(created.config.addon_order,["收藏","LTX"]);
  assert.deepEqual(created.config.addons[0],{name:"LTX",text:"LTX",position:"SUFFIX",file:true,folder:false,separator:"-"});
  assert.equal(created.config.addons[1].folder,true);
  assert.equal(created.config.cleanup_mode,"DELETE");
  assert.equal(created.config.preserve_sidecars,true);
  assert.equal(created.config.keep_subtitles,true);
  assert.equal(created.config.follow_nfo,true);
  assert.ok(!created.config.follow_images);
  assert.equal(created.target_dir_id,"20");
  assert.equal(created.source_dir_id,"");
  await page.getByLabel("整理策略",{exact:true}).selectOption("org1");
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  await button("下移 收藏").click();
  await page.getByText("执行顺序 · 电影策略 → LTX → 收藏").waitFor();
  await button("恢复默认组合").click();
  await page.getByText("执行顺序 · 电影策略 → 收藏 → LTX").waitFor();
  await page.getByLabel("启用附加策略 收藏").uncheck();
  const renameOnly = page.getByLabel("原地改名", {exact:true});
  const beforeRename = [...reads];
  await renameOnly.check();
  await page.getByRole("region",{name:"实时整理预览"}).getByText("原名.mkv",{exact:true}).waitFor();
  assert.equal(calculations.at(-1).config.rename_only,true);
  assert.equal(calculations.at(-1).config.cleanup_mode,"KEEP");
  assert.deepEqual(reads,beforeRename);
  assert.equal(await button("更改本次归档目标").count(), 0);
  await renameOnly.uncheck();
  await page.getByText(/归档至 .*归档目录.*仅整理 · 归档目标不在同步范围内/).waitFor();
  await button("更改本次归档目标").click();
  await page.getByRole("region",{name:"网盘目录选择"}).getByRole("button",{name:/家庭电影/}).click();
  await button("选择当前目录").click();
  await page.getByText(/归档至 .*家庭电影.*预计入库 · 家庭影院.*nas-emby/).waitFor();
  await button("加载所选文件夹预览").click();
  await button("修正 独立电影.mkv").click();
  const loaded=reads.slice();
  const live=page.getByRole("region",{name:"实时整理预览"});
  await live.getByLabel("视频基名").fill("修正名称");
  await live.getByText("修正名称.mkv",{exact:true}).waitFor();
  await page.getByLabel("启用附加策略 收藏").check();
  await page.waitForFunction(() => !document.querySelector('[aria-label="实时整理预览"] [role=status]'));
  await page.getByLabel("启用附加策略 收藏").uncheck();
  await live.getByText("修正名称.mkv",{exact:true}).waitFor();
  assert.deepEqual(reads,loaded);
  assert.equal(reads.filter(id => id==="90").length,1);
  assert.equal(selected,undefined);
  assert.ok(calculations.length>=3);
  assert.equal(calculations.at(-1).entries.length,2);
  assert.equal(calculations.at(-1).edits[0].file_id,"9007199254740995");
  await button("核对执行计划").click();
  await page.getByRole("region",{name:"预演结果"}).waitFor();
  assert.deepEqual(selected,{review:{rule_hash:policy.rule_hash,entries:calculations.at(-1).entries,edits:calculations.at(-1).edits},target_dir_id:"40",target_dir_path:alternate.path,addon_order:["LTX"],account_id:"acct",rule_hash:policy.rule_hash,parent_id:"10",parent_path:inbox.path,ids:["90","9007199254740995"]});
  await page.getByText(/下载目录 → .*家庭电影/).waitFor();
  await button("查看杂项").click();
  const detail=page.getByRole("dialog",{name:"拟清理的杂项"});
  await detail.getByText(/清空后的原目录/).waitFor();
  await detail.getByText(/按父目录分批移入 115 回收站/).waitFor();
  await page.keyboard.press("Escape");
  await detail.waitFor({state:"hidden"});
  await page.getByLabel("选择 ABP-123-ch",{exact:true}).check();
  await button("执行选中整理（1）").click();
  const dialog=page.getByRole("dialog",{name:"确认操作"});
  await dialog.getByText(/家庭电影.*预计入库 · 家庭影院.*nas-emby/).waitFor();
  await dialog.getByRole("button",{name:"确认",exact:true}).click();
  await dialog.getByText(/1 个文件（100 字节）、1 个空目录 移入 115 回收站/).waitFor();
  const approve=dialog.getByRole("button",{name:"确认",exact:true});
  assert.equal(await approve.isDisabled(),true);
  await dialog.getByLabel("我已核对要清理的文件和目录").check();
  assert.equal(await approve.isEnabled(),true);
  await dialog.getByRole("button",{name:"取消",exact:true}).click();
  assert.deepEqual(writes,[]);
  await button("返回网盘选择").click();
  await page.getByText("已选 2 / 200 项").waitFor();
});

test("unknown driver cannot inherit 115 login or switch to another download account", async t => {
  const other = account("acct", "其他网盘", {driver_kind:"unknown"});
  const page = await consolePage(t, {extra:{
    "/api/v1/accounts":[other, account("second", "另一账号")],
    "/api/v1/accounts/acct":other,
  }});
  await go(page, "storage/sources/acct?tab=auth");
  await page.getByText("未知驱动", {exact:true}).first().waitFor();
  assert.equal(await page.getByRole("button", {name:/扫码/}).count(), 0);
  await go(page, "storage/downloads?account_id=acct");
  await page.getByText("所选账号不支持云下载或已不可用").waitFor();
});

test("directory only account does not offer organizer or load task events", async t => {
  const reads = [];
  const page = await consolePage(t, {
    extra:{"/api/v1/accounts":[account("acct","仅目录",{capabilities:{sync:true}})]},
    handle(req) { reads.push(new URL(req.url()).pathname); },
  });
  await go(page,"tasks/a/sync");
  await page.getByRole("button", {name:"选择目录", exact:true}).waitFor();
  await go(page,"storage/organizer");
  await page.getByText("当前账号不支持整理。").waitFor();
  assert.ok(!reads.includes("/api/v1/sync-tasks/a/events"));
});

test("empty driver registry never requests 115 settings or opens the login dialog", async t => {
  const reads = [];
  const page = await consolePage(t, {
    extra:{"/api/v1/drivers":[],"/api/v1/accounts":[]},
    handle(req) { reads.push(new URL(req.url()).pathname); },
  });
  await go(page,"storage/sources?add=overview");
  await page.getByText("暂无可用的扫码登录驱动。").waitFor();
  assert.equal(await page.getByRole("dialog").count(), 0);
  await go(page,"storage/drivers");
  await page.getByText("暂无可配置的扫码登录驱动。").waitFor();
  assert.ok(!reads.includes("/api/v1/settings/115"));
});

test("basic login preserves the draft and never requests a web session", async t => {
  const writes = [];
  const page = await consolePage(t, {handle(req) {
    if (!req.url().includes("/accounts/115/")) return;
    const path = new URL(req.url()).pathname;
    if (req.method() === "DELETE") {
      writes.push([path, "DELETE"]);
      return {status:204};
    }
    if (req.method() !== "POST") return;
    writes.push([path, req.postDataJSON()]);
    return {json:{session_id:"only", qrcode_content:"basic", expires_at:new Date(Date.now()+60000).toISOString()}};
  }});
  await go(page, "storage/sources?add=overview");
  const dialog = page.getByRole("dialog");
  const events = dialog.getByRole("checkbox", {name:/开启事件同步/});
  await dialog.getByLabel("账号名称").fill("仅基础");
  assert.ok(await events.isChecked());
  await events.uncheck();
  assert.equal(await dialog.getByLabel("账号名称").inputValue(), "仅基础");
  await dialog.getByRole("button", {name:"生成授权二维码"}).click();
  await dialog.getByText("等待 115 手机端扫码…").waitFor();
  assert.deepEqual(writes,[["/api/v1/accounts/115/device-code",{account_name:"仅基础"}]]);
  assert.ok(await events.isDisabled());
  const regenerated = page.waitForResponse(res => res.url().endsWith("/device-code"));
  await dialog.getByRole("button", {name:"重新生成二维码"}).click();
  await regenerated;
  await dialog.getByText("等待 115 手机端扫码…").waitFor();
  assert.deepEqual(writes.slice(1), [["/api/v1/accounts/115/device-code/only","DELETE"],writes[0]]);
  const closed = page.waitForResponse(res => res.url().endsWith("/device-code/only"));
  await page.keyboard.press("Escape");
  await dialog.waitFor({state:"hidden"});
  await closed;
  assert.deepEqual(writes.slice(3), [["/api/v1/accounts/115/device-code/only","DELETE"]]);
});

test("partial combined login is cancelled before switching to basic login", async t => {
  const writes = [];
  const page = await consolePage(t, { handle(req) {
    const path = new URL(req.url()).pathname;
    if (!path.includes("/accounts/115/")) return;
    if (req.method() !== "GET") writes.push(req.method()+" "+path);
    if (path.endsWith("device-code")) return {json:{session_id:"new",qrcode_content:"basic",expires_at:new Date(Date.now()+60000).toISOString()}};
    return {json:{session_id:"mixed", state:req.method()==="DELETE" ? "cancelled" : "partial", cookie_ready:true, can_retry:true}};
  }});
  await go(page,"storage/sources?add=overview");
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("账号名称").fill("保留名称");
  await dialog.getByRole("button",{name:"生成授权二维码"}).click();
  await dialog.getByRole("button",{name:"改为仅授权基础功能"}).click();
  await dialog.getByRole("button",{name:"生成授权二维码"}).click();
  await dialog.getByText("等待 115 手机端扫码…").waitFor();
  assert.equal(await dialog.getByLabel("账号名称").inputValue(),"保留名称");
  assert.deepEqual(writes,["POST /api/v1/accounts/115/combined-auth","DELETE /api/v1/accounts/115/combined-auth/mixed","POST /api/v1/accounts/115/device-code"]);
});

test("expired event login can be renewed independently while basic login stays active", async t => {
  const acct = account("acct","现有账号",{events:{configured:true,enabled:false,issue_code:"AUTH_REQUIRED"}});
  const page = await consolePage(t,{extra:{"/api/v1/accounts":[acct]}});
  await go(page,"storage/sources/acct?tab=auth");
  await page.getByText("需重新授权",{exact:true}).waitFor();
  await page.getByRole("button",{name:"扫码授权事件同步"}).waitFor();
  assert.equal(await page.getByRole("button",{name:"启用事件同步"}).count(),0);
  await page.getByRole("button",{name:"扫码更新登录"}).first().click();
  assert.equal(await page.getByRole("checkbox",{name:/同时更新并开启事件同步/}).isChecked(),false);
});

test("event support alone does not imply combined login", async t => {
  const driver = {...registeredDriver, capabilities:{...registeredDriver.capabilities, combined_login:false}};
  const page = await consolePage(t, {extra:{"/api/v1/drivers":[driver]}});
  await go(page,"storage/sources?add=overview");
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("账号名称").waitFor();
  assert.equal(await dialog.getByRole("checkbox",{name:/开启事件同步/}).count(),0);
});

test("whole drive selection requires explicit confirmation and cancel writes nothing",async t=>{
  const writes=[];
  const root={id:"0",name:"",path:"/"};
  const page=await consolePage(t,{extra:{
    "/api/v1/accounts/acct/directories":{current:root,breadcrumbs:[root],directories:[],next_offset:null},
  },handle(req){if(req.method()==="POST")writes.push(req.url());}});
  await go(page,"tasks/new");
  await page.getByRole("button",{name:"浏览目录",exact:true}).click();
  await page.getByRole("button",{name:"选择当前目录",exact:true}).click();
  await page.getByLabel("同步目录名称",{exact:true}).fill("全盘");
  await page.getByLabel("本地输出目录（容器内路径）").fill("/media/all");
  await page.getByRole("button",{name:"创建同步目录"}).click();
  await page.getByText(/确认将整个网盘/).waitFor();
  await page.getByRole("dialog").getByRole("button",{name:"取消"}).click();
  assert.deepEqual(writes,[]);
});

test("multiple matching libraries retain the binding and only confirmed refresh is posted",async t=>{
  const writes=[];
  const binding={media_server_id:"srv-1",library_id:"42"};
  const page=await consolePage(t,{extra:{
    "/api/v1/sync-tasks/a/servers":[{...binding,task_id:"a"}],
    "/api/v1/media-servers/srv-1/libraries":[
      {id:"42",name:"电影",locations:["/media"]},
      {id:"43",name:"新片",locations:["/media/a"]},
      {id:"44",name:"其他",locations:["/media/ab"]},
    ],
  },handle(req){
    if(req.method()!=="GET"){
      writes.push([new URL(req.url()).pathname,req.postDataJSON()]);
      return {status:202,json:{queued:true}};
    }
  }});
  await go(page,"tasks/a/media");
  await page.getByText("多个库覆盖此目录，请选择").waitFor();
  assert.equal(await page.getByLabel("绑定媒体库 nas-emby").inputValue(),"42");
  assert.equal(await page.getByRole("button",{name:/选择 其他/}).count(),0);
  for(const action of ["取消","确认"]){
    await page.getByRole("button",{name:/刷新目标媒体库/}).click();
    assert.deepEqual(writes,[]);
    await page.getByRole("dialog").getByRole("button",{name:action,exact:true}).click();
  }
  await page.getByText(/已提交刷新/).waitFor();
  assert.deepEqual(writes,[["/api/v1/sync-tasks/a/media-refresh",binding]]);
});

test("suggested output creates one child only on save and refuses an existing entry", async t=>{
  const writes=[];
  const page=await consolePage(t,{handle(req){
    if(req.method()!=="POST")return;
    writes.push([new URL(req.url()).pathname,req.postDataJSON()]);
    return {status:409,json:{error:"conflict",message:"同名目录或文件已存在"}};
  }});
  await go(page,"tasks/new");
  await selectMovieDirectory(page);
  assert.deepEqual(writes,[]);
  await page.getByText(/保存时新建/).waitFor();
  const response=page.waitForResponse(r=>r.url().endsWith("/output-directories"));
  await page.getByRole("button",{name:"创建同步目录"}).click();
  assert.equal((await response).status(),409);
  assert.deepEqual(writes,[["/api/v1/output-directories",{parent:"",name:"Movies"}]]);
});

test("disabled inbox requires new inventory before authorization", async t => {
  const rule = {...organizerRule, updated_at:"2026-12-26T01:00:00Z", enabled:false, config:{...organizerRule.config, cleanup_mode:"KEEP", auto_execute:true}};
  const writes = [];
  const page = await consolePage(t, {handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/organizer/rules") return {json:{rules:[rule]}};
    if (path === "/api/v1/organizer/rules/org1" && req.method() === "PATCH") {
      writes.push(req.postDataJSON());
      Object.assign(rule,{enabled:true,baseline_revision:"new",protected_count:3});
      return {json:rule};
    }
  }});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"核对存量并启用"}).click();
  assert.deepEqual(writes,[]);
  await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
  await page.getByText(/已保护 3 项存量/).waitFor();
  assert.deepEqual(writes,[{enabled:true,expected_updated_at:rule.updated_at}]);
});

test("organizer previews the longest matching primary, each output and the refresh destination", async t => {
  const primary = task("primary","影视入库",{remote_root_path:"/Archive"});
  primary.summary.bound_servers[0].library_id="lib7";
  const output=task("child","副本",{source_task_id:"primary",remote_root_path:"/Archive",summary:{bound_servers:[]}});
  const rule={...organizerRule,enabled:true,config:{...organizerRule.config,cleanup_mode:"KEEP",auto_execute:true}};
  const page=await consolePage(t,{handle(req) {
    const path=new URL(req.url()).pathname;
    if(path==="/api/v1/organizer/rules") return {json:{rules:[rule,{...rule,id:"org2",name:"库外",target_dir_path:"/Archive2"}]}};
    if(path==="/api/v1/sync-tasks") return {json:[primary,output,task("other","另一个账号",{account_id:"another",remote_root_path:"/Archive"}),task("short","短前缀",{remote_root_path:"/Arch"})]};
  }});
  await go(page,"storage/organizer");
  await page.getByText(/影视入库.*primary.*刷新 nas-emby.*库 lib7.*child.*仅生成 STRM/).waitFor();
  await page.getByText("仅整理 · 归档目标不在同步范围内").waitFor();
  await page.getByRole("button",{name:"编辑",exact:true}).first().click();
  await page.getByRole("dialog").getByText(/影视入库.*刷新 nas-emby/).waitFor();
});

test("global composer keeps links through account setup without fetching download feeds", async t => {
  let connected = false;
  const requests = [];
  const page = await consolePage(t, {handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/accounts") return {json:connected ? [account("acct","新增账号")] : []};
    if (path.endsWith("/combined-auth")) return {json:{session_id:"setup",state:"pending"}};
    if (path.endsWith("/combined-auth/setup") && req.method() === "GET") {
      connected = true;
      return {json:{session_id:"setup",state:"authorized",account_id:"acct"}};
    }
    if (path.includes("/offline-")) requests.push(path);
  }});
  await go(page,"settings/nas");
  await page.getByRole("button",{name:"添加下载",exact:true}).click();
  const dialog = page.getByRole("dialog",{name:"添加云下载任务"});
  const text = dialog.getByRole("textbox");
  const links = "magnet:?xt=urn:btih:private-one\nhttps://example.test/private-two";
  await text.fill(links);
  await dialog.getByRole("button",{name:"添加网盘账号"}).click();
  await dialog.getByText("新增账号",{exact:true}).waitFor({state:"attached"});
  assert.equal(await text.inputValue(),links);
  assert.equal(await dialog.getByLabel("投递账号").inputValue(),"acct");
  assert.deepEqual(requests,[]);
  assert.equal(await page.evaluate(()=>JSON.stringify([localStorage,sessionStorage,location.href]).includes("private-")),false);
  await page.keyboard.press("Escape");
  assert.equal(new URL(page.url()).hash,"#/settings/nas");
});

test("global composer remembers confirmed destination, isolates partial failures and blocks stale targets", async t => {
  const writes = [];
  const target = task("m","电影");
  let valid = true;
  const page = await consolePage(t, {extra:{"/api/v1/sync-tasks":[target]},handle(req) {
    const url = new URL(req.url());
    if (url.pathname.endsWith("/directories")) {
      assert.equal(url.searchParams.get("parent_id"),target.remote_root_id);
      return {json:{current:{id:valid ? target.remote_root_id : "0",path:valid ? "/Movies" : "/"}}};
    }
    if (url.pathname.endsWith("/offline-tasks") && req.method()==="POST") {
      writes.push(req.postDataJSON());
      return {json:{results:writes.length===1 ? [{success:true,index:0},{success:false,index:1,code:1,message:"失败"}] : [{success:true,index:0}]}};
    }
  }});
  await go(page,"settings/nas");
  const open = page.getByRole("button",{name:"添加下载",exact:true});
  await open.click();
  const dialog = page.getByRole("dialog",{name:"添加云下载任务"});
  await dialog.getByRole("button",{name:/电影/}).click();
  await dialog.getByText(/预计入库 · 电影/).waitFor();
  const links = ["https://example.test/private-one","https://example.test/private-two"];
  const text = dialog.getByRole("textbox");
  await text.fill(links.join("\n"));
  const submit = dialog.getByRole("button",{name:/提交添加/});
  await submit.click();
  await dialog.getByText(/已添加 1 项，失败 1 项。输入框仅保留失败链接/).waitFor();
  assert.equal(await text.inputValue(),links[1]);
  await submit.click();
  await dialog.waitFor({state:"hidden"});
  assert.deepEqual(writes.map(w=>w.urls),[links,[links[1]]]);
  const receipt = page.getByRole("status").filter({hasText:"已添加 1 项，失败 0 项"});
  await receipt.getByText(/预计入库 · 电影/).waitFor();
  assert.equal(await receipt.getByRole("link",{name:"查看下载"}).getAttribute("href"),"#/storage/downloads?account_id=acct");
  assert.equal(await page.evaluate(()=>JSON.stringify([localStorage,sessionStorage]).includes("private-")),false);
  await open.click();
  await dialog.getByText(/预计入库 · 电影/).waitFor();
  await page.keyboard.press("Escape");
  valid = false;
  await open.click();
  await dialog.getByText(/上次目录无法确认/).waitFor();
  await text.fill(links[0]);
  assert.equal(await submit.isDisabled(),true);
  assert.equal(writes.length,2);
});

test("inline server creation preserves task draft and never binds implicitly", async t => {
  const servers = [];
  const writes = [];
  const page = await consolePage(t,{handle(req){
    const path = new URL(req.url()).pathname;
    if (req.method()==="POST") writes.push(path);
    if(path==="/api/v1/media-servers/added/libraries") return {json:[]};
    if(path==="/api/v1/media-servers") {
      if(req.method()==="POST") {
        servers.push(server("added","新增服务器",{server_kind:req.postDataJSON().server_kind}));
        return {json:servers[0]};
      }
      return {json:servers};
    }
  }});
  await go(page,"tasks/new");
  const name = page.getByLabel("同步目录名称");
  await name.fill("保留目录名称");
  await page.getByRole("tab",{name:"媒体库",exact:true}).click();
  await page.getByRole("button",{name:"添加媒体服务器"}).click();
  const dialog = page.getByRole("dialog",{name:"添加媒体服务器"});
  const hint = page.getByText(/建议先生成 STRM.*手动扫描一次媒体库/);
  assert.equal(await hint.count(), 0);
  await dialog.getByLabel("服务类型").selectOption("JELLYFIN");
  await hint.waitFor();
  await dialog.getByLabel("服务器名称").fill("新增服务器");
  await dialog.getByLabel("上游地址").fill("http://192.168.1.20:8096");
  await dialog.getByLabel("API Key").fill("PRIVATE-SERVER-KEY");
  await dialog.getByRole("button",{name:"保存服务器"}).first().click();
  await dialog.waitFor({state:"hidden"});
  assert.equal(await page.getByRole("switch",{name:/新增服务器/}).isChecked(),false);
  assert.equal(await hint.count(), 0);
  await page.getByRole("switch",{name:/新增服务器/}).click();
  await hint.waitFor();
  assert.equal(await name.inputValue(),"保留目录名称");
  assert.deepEqual(writes,["/api/v1/media-servers"]);
  assert.equal(await page.evaluate(()=>JSON.stringify([localStorage,sessionStorage]).includes("PRIVATE-SERVER-KEY")),false);
});

test("inline AI setup updates choices without saving the policy or authorizing an external provider", async t => {
  const providers = [];
  const writes = [];
  const page = await consolePage(t,{extra:{"/api/v1/organizer/rules":{rules:[organizerRule],write_enabled:false}},handle(req){
    const path = new URL(req.url()).pathname;
    if(req.method()==="PUT" || req.method()==="PATCH") writes.push(path);
    if(path==="/api/v1/settings/organizer-ai") {
      if(req.method()==="PUT") providers.push({slot:1,version:"new",model:"New",local:false,endpoint:"https://example.test/chat"});
      return {json:{providers,version:null,endpoint:"",model:"",response_mode:"json_schema"}};
    }
  }});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"编辑",exact:true}).click();
  const editor = page.getByRole("dialog",{name:"编辑收件箱"});
  await editor.locator("summary").filter({hasText:"命名验收 ·"}).click();
  await editor.getByRole("button",{name:"载入番号方案"}).click();
  await editor.getByRole("switch",{name:/正则命名失败时调用 AI/}).check();
  await editor.getByRole("button",{name:"配置 AI 接口"}).click();
  const dialog = page.getByRole("dialog",{name:"AI 命名接口"});
  await dialog.getByRole("textbox").nth(0).fill("https://example.test/chat");
  await dialog.getByRole("textbox").nth(1).fill("New");
  await dialog.locator('input[type=password]').fill("PRIVATE-AI-KEY");
  await dialog.getByRole("button",{name:"保存接口"}).click();
  await dialog.waitFor({state:"hidden"});
  const service = editor.getByRole("combobox",{name:"AI 命名服务"});
  assert.equal(await service.locator("option[value=new]").count(),0);
  await editor.getByRole("switch",{name:/允许选择外部服务/}).check();
  await service.locator("option[value=new]").waitFor({state:"attached"});
  assert.equal(await service.inputValue(),"");
  assert.deepEqual(writes,["/api/v1/settings/organizer-ai"]);
});

test("mobile composer explains automatic archive gates and rejects ambiguous receipts", async t => {
  const rule = {...organizerRule, config:{...organizerRule.config,auto_execute:true},baseline_revision:"v1"};
  const rules = {rules:[rule]};
  rule.baseline_revision = null;
  const source = account("acct","网盘");
  const output = task("movies","电影",{remote_root_path:"/Archive",summary:{
    ...task("movies","电影").summary,
    bound_servers:[{name:"家庭影院",library_id:"42",enabled:true}],
  }});
  let writes = 0;
  const page = await consolePage(t,{viewport:{width:390,height:844},hasTouch:true,handle(req){
    const path = new URL(req.url()).pathname;
    if (path==="/api/v1/accounts") return {json:[source]};
    if (path==="/api/v1/sync-tasks") return {json:[output]};
    if (path==="/api/v1/organizer/rules") return {json:rules};
    if (path.endsWith("/offline-tasks") && req.method()==="POST") {
      writes++;
      return {json:{results:[{index:0,success:true},{index:0,success:false}]}};
    }
  }});
  const open = page.getByRole("navigation",{name:"底部导航"}).getByRole("button",{name:"添加下载"});
  const dialog = page.getByRole("dialog",{name:"添加云下载任务"});
  await open.tap();
  await dialog.getByRole("button",{name:/下载收件箱/}).tap();
  const refresh = () => page.evaluate(()=>window.dispatchEvent(new Event("vane:refresh")));
  await dialog.getByText(/请先核对存量/).waitFor();
  rule.baseline_revision = "v1";
  source.events.enabled = false;
  await refresh();
  await dialog.getByText(/事件不可用，需手动整理/).waitFor();
  source.events.enabled = true;
  await refresh();
  await dialog.getByText(/自动归档至 .*Archive.*预计入库.*家庭影院.*42/).waitFor();
  assert.equal(await dialog.evaluate(el=>el.scrollWidth>el.clientWidth),false);
  assert.equal(writes,0);
  await dialog.getByRole("textbox").fill("https://example.test/one\nhttps://example.test/two");
  await dialog.getByRole("button",{name:/提交添加/}).tap();
  await dialog.getByText(/下载回执不完整/).waitFor();
  await page.keyboard.press("Escape");
  await open.tap();
  await dialog.getByText("已核对，允许重提").waitFor();
  assert.equal(await dialog.getByRole("button",{name:/提交添加/}).isDisabled(),true);
  assert.equal(writes,1);
});

test("idle sync refreshes only progress and resumes unrelated lists once", async t => {
  const reads = [];
  const counts = {active_runs:"1",tasks_total:"1"};
  const page = await consolePage(t,{clock:true,extra:{"/api/v1/overview":{counts}},handle(req) {
    if (req.method()==="GET") reads.push(new URL(req.url()).pathname);
  }});
  await go(page,"activity/files");
  await page.clock.pauseAt(new Date("2026-12-06T04:00:10Z"));
  await page.clock.fastForward(125000);
  await page.getByText("仅更新进度",{exact:true}).waitFor();
  await page.waitForLoadState("networkidle");
  reads.length = 0;
  const tick = page.waitForResponse(r => r.url().endsWith("/overview"));
  await page.clock.runFor(10000);
  await tick;
  await page.waitForLoadState("networkidle");
  assert.deepEqual(reads,["/api/v1/overview"]);
  const resumed = page.waitForResponse(r => new URL(r.url()).pathname === "/api/v1/media-files");
  await page.keyboard.press("Shift");
  await resumed;
  await page.waitForLoadState("networkidle");
  assert.deepEqual(reads,["/api/v1/overview","/api/v1/media-files"]);
});

test("mobile conflict rows fit the screen and open the exact repair without incidental writes", async t => {
  const file = managedFile("f1",{status:"CONFLICT_CREATE",remote_rel_path:"电影/"+ "Movie".repeat(18)+".mkv"});
  const writes = [];
  const page = await consolePage(t,{viewport:{width:360,height:740},hasTouch:true,
    extra:{"/api/v1/media-files":{items:[file],next:null},
      "/api/v1/media-files/f1":{file,task:task("a","电影"),local:{state:"UNTRACKED"}}},
    handle(req) {
      if(req.url().endsWith("/repair")) {
        writes.push(req.postDataJSON());
        return {json:{run_id:"repair1"}};
      }
    }});
  await go(page,"activity/files?task_id=a&status=CONFLICT_CREATE,CONFLICT_MOVE");
  const row = page.locator("tr").filter({hasText:file.remote_rel_path});
  await row.waitFor();
  assert.equal(await row.evaluate(el=>el.scrollWidth <= el.clientWidth && el.getBoundingClientRect().right <= innerWidth),true);
  await row.getByRole("checkbox").tap();
  assert.equal(await page.getByRole("dialog").count(),0);
  await row.getByRole("button").tap();
  const dialog = page.getByRole("dialog");
  await dialog.getByText(/请核对目标路径/).waitFor();
  assert.deepEqual(writes,[]);
  await dialog.getByRole("button",{name:"重试此文件"}).tap();
  await page.waitForURL("**/#/activity/runs?task_id=a&run_id=repair1");
  assert.deepEqual(writes,[{action:"RETRY",files:[{id:file.id,row_version:file.row_version}]}]);
});

for (const combined of [true,false]) {
  test("mobile reauthorization defers hidden QR checks and resumes once " + (combined?"combined":"basic"), async t => {
    const acct = account("acct","现有账号",{events:{configured:combined,enabled:combined}});
    const checks = [];
    const page = await consolePage(t,{clock:true,viewport:{width:390,height:760},hasTouch:true,
      extra:{"/api/v1/accounts/acct":acct},handle(req){
        const path = new URL(req.url()).pathname;
        if (!path.includes("/accounts/115/")) return;
        if (req.method() !== "DELETE" && (path.endsWith("/combined-auth/qr") || path.endsWith("/poll"))) checks.push(path);
        return {json:{session_id:"qr",state:"pending",qrcode_content:"fixture",expires_at:"2026-12-06T04:04:00Z"}};
      }});
    await go(page,"storage/sources/acct?tab=auth");
    await page.getByRole("button",{name:"扫码更新登录"}).first().tap();
    await page.clock.pauseAt(new Date("2026-12-06T04:00:10Z"));
    const dialog = page.getByRole("dialog");
    assert.equal(await dialog.getByRole("checkbox",{name:/同时更新并开启事件同步/}).isChecked(),combined);
    await dialog.getByRole("button",{name:"生成授权二维码"}).click();
    await dialog.locator("canvas").waitFor();
    const visible = value => page.evaluate(state=>{
      Object.defineProperty(document,"visibilityState",{configurable:true,value:state});
      document.dispatchEvent(new Event("visibilitychange"));
    },value);
    await visible("hidden");
    await page.clock.runFor(30000);
    assert.equal(checks.length,0);
    const resumed = page.waitForResponse(r=>r.url().endsWith(combined?"/combined-auth/qr":"/poll"));
    await visible("visible");
    await resumed;
    assert.equal(checks.length,1);
    assert.equal(await dialog.evaluate(el=>el.scrollWidth>el.clientWidth),false);
    await page.keyboard.press("Escape");
    await page.clock.runFor(5000);
    assert.equal(checks.length,1);
  });
}

test("command palette debounces local film search and opens the selected output", async t => {
  const searches = [], remote = [];
  const file=managedFile("f1",{remote_rel_path:"Movies/测试影片.mkv"});
  const page=await consolePage(t,{extra:{"/api/v1/media-files/f1":{file,task:{id:"a",name:"电影",remote_root_path:"/Movies",local_root:"/out"},local:{state:"MISSING"}}},
    handle(req){
      const url=new URL(req.url());
      if (/directories|drive-browser|remote-files/.test(url.pathname)) remote.push(url.pathname);
      if(url.pathname==="/api/v1/media-files" && url.searchParams.has("q")){
        searches.push(Object.fromEntries(url.searchParams));
        return {json:{items:[{...file,id:"f2",task_id:"b",local_rel_path:"alternate.strm"},file],next:null}};
      }
    }});
  await page.keyboard.press("Control+k");
  const palette=page.getByRole("dialog",{name:"快捷命令面板"});
  const input=palette.getByRole("combobox");
  await input.fill("测试");
  await input.fill("测试影片");
  const hits = palette.getByRole("option",{name:/测试影片/});
  await hits.nth(1).waitFor();
  assert.equal(await hits.count(), 2);
  await hits.filter({hasText:"f1.strm"}).click();
  assert.ok(!page.url().includes("activity/files"));
  await page.getByRole("dialog",{name:"文件详情与进度"}).getByRole("heading",{name:"测试影片.mkv"}).waitFor();
  await page.keyboard.press("Escape");
  await page.getByRole("heading",{name:"最近影片",exact:true}).waitFor();
  assert.deepEqual(searches,[{category:"VIDEO",status:"ACTIVE",limit:"8",q:"测试影片"}]);
  assert.deepEqual(remote,[]);
});

test("new downloads never implicitly reuse the root directory", async t => {
  const writes=[];
  const page=await consolePage(t,{handle(req) {
    if(req.method()==="POST" && req.url().endsWith("/offline-tasks")){
      writes.push(req.postDataJSON());
      return {json:{results:[{index:0,success:true}]}};
    }
  }});
  await go(page,"settings/nas");
  const open=page.getByRole("button",{name:"添加下载",exact:true});
  const dialog=page.getByRole("dialog",{name:"添加云下载任务"});
  for (let i=0;i<2;i++){
    await open.click();
    await dialog.getByText("请选择保存位置").waitFor();
    await dialog.getByRole("textbox").fill("https://example.test/sample");
    const submit=dialog.getByRole("button",{name:/提交添加/});
    assert.ok(await submit.isDisabled());
    if(i===0){
      await dialog.getByRole("button",{name:"保存到网盘根目录"}).click();
      await submit.click();
      await dialog.waitFor({state:"hidden"});
    }
  }
  assert.deepEqual(writes.map(w=>w.wp_path_id),["0"]);
});

test("home distinguishes an incomplete initial scan from a successful root scan", async t => {
  const tasks=["sampled","failed","cancelled","complete"].map(state => task(state,state,{
    has_records:true,summary:{...task("a","").summary,initial_scan:state}
  }));
  const page=await consolePage(t,{extra:{"/api/v1/sync-tasks":tasks}});
  await page.getByRole("link",{name:/sampled.*子目录已扫描/}).waitFor();
  await page.getByRole("link",{name:/failed.*扫描未完成/}).waitFor();
  await page.getByRole("link",{name:/cancelled.*扫描已取消/}).waitFor();
  assert.equal(await page.getByRole("link",{name:/^complete/}).count(),0);
});

test("palette keeps keyboard selection visible and focus on the query", async t => {
  const page = await consolePage(t, { viewport: { width: 390, height: 640 } });
  await page.keyboard.press("Control+k");
  const input = page.getByRole("combobox", { name: /搜索影片/ });
  await input.press("ArrowUp");
  const active = page.getByRole("option", { selected: true });
  await page.waitForFunction(() => {
    const option = document.querySelector('[role="option"][aria-selected="true"]');
    const list = option?.closest('[role="listbox"]');
    return list?.scrollTop > 0 && option.getBoundingClientRect().bottom <= list.getBoundingClientRect().bottom + 1;
  });
  assert.equal(await input.getAttribute("aria-activedescendant"), await active.getAttribute("id"));
  assert.ok(await input.evaluate(el => el === document.activeElement));
  await input.press("ArrowDown");
  assert.equal(await active.innerText().then(text => text.trim()), "首页");
});

test("both themes keep normal text legible on panels and solid buttons", async t => {
  const page = await consolePage(t, { autoLogin: false });
  for (const theme of ["light", "dark"]) {
    const colors = await page.evaluate(theme => {
      document.documentElement.dataset.theme = theme;
      const css = getComputedStyle(document.documentElement);
      return Object.fromEntries(Array.from(css).filter(k => k.startsWith("--")).map(k =>
        [k.slice(2), css.getPropertyValue(k).trim()]));
    }, theme);
    const luminance = hex => (hex.length === 4 ? hex.slice(1).replace(/./g, "$&$&") : hex.slice(1)).match(/../g).reduce((sum, pair, i) => {
      const channel = parseInt(pair, 16) / 255;
      return sum + [0.2126, 0.7152, 0.0722][i] *
        (channel <= .04045 ? channel / 12.92 : ((channel + .055) / 1.055) ** 2.4);
    }, 0);
    const check = (fg, bg) => {
      const a = luminance(fg), b = luminance(bg);
      assert.ok((Math.max(a,b) + .05) / (Math.min(a,b) + .05) >= 4.5, theme + " " + fg + " on " + bg);
    };
    for (const bg of ["bg", "surface", "surface-subtle", "sidebar"])
      for (const fg of ["text", "text-secondary", "muted", "accent", "brand"]) check(colors[fg], colors[bg]);
    check(colors["primary-fg"], colors["primary-bg"]);
    check(colors["primary-fg"], colors["primary-hover"]);
    check("#ffffff", colors["danger-solid"]);
    check(colors.accent, colors["accent-soft"]);
    const button = page.getByRole("button",{name:"进入控制台",exact:true});
    await button.hover();
    const [fg,bg] = await button.evaluate(async el => {
      await Promise.all(el.getAnimations().map(a=>a.finished));
      const style = getComputedStyle(el);
      const hex = color => "#" + color.match(/\d+/g).map(c=>Number(c).toString(16).padStart(2,"0")).join("");
      return [hex(style.color),hex(style.backgroundColor)];
    });
    assert.equal(bg,colors["primary-hover"].toLowerCase());
    check(fg,bg);
  }
});

test("multiple drive cards never probe the cloud until one space query is requested", async t => {
  const calls = [];
  const page = await consolePage(t, {
    extra: { "/api/v1/accounts": [account("one","账号一"), account("two","账号二")] },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (/\/(profile|directories|offline-tasks|offline-quota)$/.test(path)) {
        calls.push([req.method(), path]);
        return {json:{user:{used_bytes:"100",total_bytes:"200"},updated_at:"2026-12-06T04:00:00Z"}};
      }
    },
  });
  await go(page,"storage/sources");
  const card = page.getByRole("article", {name:"网盘账号 账号二"});
  await card.waitFor();
  await page.getByLabel("刷新数据").click();
  await page.waitForLoadState("networkidle");
  assert.deepEqual(calls, []);
  await card.getByRole("button",{name:"查询空间"}).click();
  await card.getByText(/已用/).waitFor();
  await go(page,"overview");
  await page.getByRole("heading",{name:"最近影片"}).waitFor();
  await go(page,"storage/sources");
  await card.getByText(/已用/).waitFor();
  assert.deepEqual(calls, [["POST","/api/v1/accounts/two/profile"]]);
});

test("new account defaults use the original version and never patch existing accounts", async t => {
  const path = "/api/v1/settings/115/default-limits";
  let snapshot = { version: null, limits: account("acct","主 115").limits };
  const writes = [];
  const page = await consolePage(t, {handle(req) {
    const url = new URL(req.url());
    if (req.method() !== "GET") writes.push([req.method(), url.pathname, req.postDataJSON()]);
    if (url.pathname !== path) return;
    if (req.method() === "PUT") snapshot = { ...req.postDataJSON(), version:"v2" };
    return {json:snapshot};
  }});
  await go(page,"storage/drivers");
  await page.getByText("新账号默认限速",{exact:true}).click();
  const rate = page.getByLabel("目录列举速率（次/秒）");
  await rate.fill("0.5");
  const save = page.getByRole("button",{name:"保存默认限速"});
  await save.click();
  await page.getByText("已保存新账号默认限速").waitFor();
  await rate.fill("0.75");
  await save.click();
  await page.waitForLoadState("networkidle");
  assert.deepEqual(writes, [null,"v2"].map((version,i) =>
    ["PUT",path,{version,limits:{...account("acct","主 115").limits,list_qps:i ? 0.75 : 0.5}}]));
});

test("drive folder creation is explicit, preserves large IDs and never replays uncertain writes", async t => {
  const root = {id:"0", path:"/", name:"网盘根目录"};
  const folder = {id:"9007199254740997", path:"/旅行", name:"旅行"};
  const created = [];
  const page = await consolePage(t,{viewport:{width:390,height:844},handle(req) {
    const url = new URL(req.url());
    if (!url.pathname.endsWith("/directories")) return;
    if (req.method() === "POST") {
      created.push(req.postDataJSON());
      return created.length === 1 ? {json:folder} : {status:502,body:"unknown"};
    }
    const current = url.searchParams.get("parent_id") === "0" ? root : folder;
    return {json:{current, breadcrumbs:current === root ? [root] : [root,folder], can_create_directory:true,
      directories:[],files:[],next_offset:null}};
  }});
  await go(page,"storage/files");
  const create = page.getByRole("button",{name:"新建文件夹",exact:true});
  const modal = page.getByRole("dialog",{name:"新建网盘文件夹"});
  await create.click();
  await modal.getByLabel("文件夹名称").fill("旅行");
  assert.deepEqual(created,[]);
  const confirm = modal.getByRole("button",{name:"创建并进入"});
  await confirm.evaluate(button => { button.click(); button.click(); });
  await page.getByRole("navigation",{name:"网盘路径"}).getByText("旅行").waitFor();
  await create.click();
  await modal.getByLabel("文件夹名称").fill("第二站");
  await confirm.click();
  await modal.getByRole("alert").filter({hasText:"刷新目录核对"}).waitFor();
  assert.ok(await confirm.isDisabled());
  assert.deepEqual(created,[
    {parent_id:"0",parent_path:"/",name:"旅行"},
    {parent_id:folder.id,parent_path:folder.path,name:"第二站"},
  ]);
});

test("completed download opens its exact directory and drive selection stays local", async t => {
  const id = "9007199254740993111";
  const current = {id,name:"保存位置",path:"/保存位置"};
  const reads = [];
  const page = await consolePage(t,{handle(req) {
    const url = new URL(req.url());
    if (url.pathname.endsWith("/offline-tasks")) return {json:offlinePage([offlineTask(1,"电影",{status:"COMPLETED",wp_path_id:id})],1)};
    if (url.pathname.endsWith("/directories")) {
      reads.push(url.searchParams.get("parent_id"));
      return {json:{current,breadcrumbs:[current],directories:[],files:["甲","乙","丙","丁"].map((name,i)=>({name,id:String(i+1),size_bytes:"10"})),next_offset:null}};
    }
  }});
  await go(page,"storage/downloads");
  await page.getByRole("link",{name:"在网盘中打开"}).click();
  const row = name => page.getByText(name,{exact:true});
  const count = n => page.getByText("已选 "+n+" / 200 项",{exact:true}).waitFor();
  await row("甲").click();
  await row("乙").click({modifiers:["Meta"]});
  await count(2);
  await row("丙").click({modifiers:["Shift"]});
  await count(3);
  await page.keyboard.press("Control+a");
  await count(4);
  await page.keyboard.press("Escape");
  assert.equal(await page.getByLabel("整理策略",{exact:true}).isVisible(),false);
  await row("乙").click({button:"right"});
  await page.getByRole("group",{name:"更多操作 乙"}).getByText("应用策略整理").click();
  await count(1);
  assert.equal(await page.getByLabel("选择 乙").isChecked(),true);
  await page.getByRole("button",{name:"下载到此处",exact:true}).click();
  await page.getByRole("dialog").getByText("/保存位置",{exact:true}).first().waitFor();
  assert.deepEqual(reads,[id]);
});

test("task tabs reveal the first invalid hidden filter and preserve core fields", async t => {
  const writes=[];
  const page=await consolePage(t,{handle(req){if(req.method()!=="GET") writes.push(req.url());}});
  await go(page,"tasks/new");
  await selectMovieDirectory(page);
  const tab = name => page.getByRole("tab",{name,exact:true});
  assert.equal(await page.getByLabel("账号",{exact:true}).count(),0);
  await tab("同步内容").click();
  await page.getByText("自定义过滤",{exact:true}).click();
  const size = page.getByRole("spinbutton",{name:/最小视频体积/});
  await size.fill("-1");
  await page.getByText("自定义过滤",{exact:true}).click();
  await tab("媒体库").click();
  assert.equal(await page.getByText(/播放预热 ·/).count(),0);
  await page.getByRole("button",{name:"创建同步目录"}).click();
  await size.waitFor();
  assert.equal(await tab("同步内容").getAttribute("aria-selected"),"true");
  await tab("核心配置").click();
  assert.equal(await page.getByLabel("同步目录名称").inputValue(),"Movies");
  assert.deepEqual(writes,[]);
});

test("task creation rechecks a concurrent NAS address change before creating any output", async t=>{
  let changed=false;
  const writes=[];
  const page=await consolePage(t,{handle(req){
    const path=new URL(req.url()).pathname;
    if(req.method()!=="GET") writes.push(path);
    if(path!=="/api/v1/settings/nas") return;
    if(req.method()==="PUT"){
      assert.deepEqual(req.postDataJSON(),{ip:"vane",resolver_port:19432,version:"first"});
      changed=true;
      return {status:409,json:{}};
    }
    return {json:changed?{host:"another",version:"updated",base:"http://another:19432"}:
      {ip:null,host:null,resolver_port:19432,version:"first",base:"http://localhost:19432"}};
  }});
  await go(page,"tasks/new");
  await selectMovieDirectory(page);
  await page.getByLabel("NAS IP").fill("vane");
  const create=page.getByRole("button",{name:"创建同步目录"});
  await create.click();
  await page.getByRole("alert").filter({hasText:"another:19432"}).waitFor();
  assert.equal(await create.isDisabled(),true);
  assert.equal(await page.getByLabel("同步目录名称").inputValue(),"Movies");
  assert.deepEqual(writes,["/api/v1/settings/nas"]);
});

test("sampled task prompts full scan without starting one on selection", async t=>{
  const writes=[];
  const page=await consolePage(t,{handle(req){
    const path=new URL(req.url()).pathname;
    if(path==="/api/v1/sync-tasks/a")return {json:task("a","试扫",{summary:{...task("a","").summary,initial_scan:"sampled"}})};
    if(path.endsWith("/a/run")){writes.push(req.postDataJSON());return {status:202,json:{request_id:"full",task_id:"a",mode:"FULL"}};}
  }});
  await go(page,"tasks/a/sync");
  await page.getByText(/试扫完成，继续扫描整个目录/).waitFor();
  await page.getByRole("button",{name:/选用任务根目录/}).click();
  assert.deepEqual(writes,[]);
  await page.getByRole("button",{name:"扫描整个同步目录"}).click();
  await page.waitForURL("**/#/tasks/a/sync?request_id=full");
  assert.deepEqual(writes.map(r=>[r.mode,r.directory]),[["FULL","/"]]);
});

test("dashboard opens filtered human activity without provider reads or technical fields", async t=>{
  const remote=[];
  const at="2026-12-06T04:00:00Z";
  const page=await consolePage(t,{viewport:{width:390,height:844},extra:{
    "/api/v1/overview/recent":{videos:[{id:"f1",task_id:"a",path:"Test.strm",library:"电影",created_at:at}],downloads:[],organizing:[]},
    "/api/v1/logs":{items:[{kind:"playback",at,message:"raw-internal-field",fields:{status:"302",file:"f1",task_id:"a"}}]},
    "/api/v1/media-files/f1":{file:managedFile("f1"),task:{id:"a",name:"电影",local_root:"/media",remote_root_path:"/Movies"},local:{state:"MATCHES",checked_at:at}},
  },handle(req){if(/offline-tasks|offline-quota|\/browse|\/profile|\/media-refresh/.test(req.url())) remote.push(req.url());}});
  await page.getByText("42 部").waitFor();
  await page.getByText("直放 8 · 转码回源 2").waitFor();
  await page.getByRole("link",{name:"查看全部活动"}).click();
  const search = page.getByRole("searchbox",{name:"搜索近期活动"});
  await page.getByRole("button",{name:"运行记录",exact:true}).click();
  await page.getByRole("button",{name:"返回近期活动"}).click();
  await search.fill("test.strm");
  await page.getByRole("button",{name:/已登记 · Test/}).click();
  await page.getByText("Test.strm",{exact:true}).waitFor();
  await page.keyboard.press("Escape");
  assert.equal(await page.getByText("已返回直放地址").count(),0);
  await search.fill("");
  await page.getByRole("tab",{name:"播放",exact:true}).click();
  assert.equal(await page.getByText(/已登记 · Test|raw-internal-field|删除审批/).count(),0);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),390);
  await page.getByRole("button",{name:/已返回直放地址/}).click();
  await page.getByText(/代理请求记录无法确认/).waitFor();
  assert.deepEqual(remote,[]);
  await page.getByRole("button",{name:"查看文件进度"}).click();
  await page.getByRole("dialog",{name:"文件详情与进度"}).waitFor();
  await page.keyboard.press("Escape");
  await page.getByRole("dialog",{name:"活动详情"}).waitFor();
});

test("delete approvals only appear for a task with pending files", async t=>{
  const reads=[];
  const source=task("a","电影");
  source.summary.pending_delete_count="1";
  const page=await consolePage(t,{extra:{"/api/v1/sync-tasks/a":source},handle(req){
    const url=new URL(req.url());
    if(url.pathname==="/api/v1/pending-deletes") reads.push(url.searchParams.get("task_id"));
  }});
  await go(page,"tasks/b/files");
  await page.getByRole("heading",{name:"托管文件管理"}).waitFor();
  assert.equal(await page.getByRole("tab",{name:/删除审批/}).count(),0);
  assert.deepEqual(reads,[]);
  await go(page,"tasks/a/files?view=approvals");
  await page.getByRole("tab",{name:/删除审批/,selected:true}).waitFor();
  await page.waitForLoadState("networkidle");
  assert.deepEqual(reads,["a"]);
});

test("task tabs preserve the issued secret until acknowledged",async t=>{
  const page=await consolePage(t,{handle(req){
    if(req.url().endsWith("/a/webhook-clients") && req.method()==="POST") return {status:201,json:{token:"fixture-once"}};
  }});
  await go(page,"tasks/a/settings");
  const tab=name=>page.getByRole("tab",{name,exact:true}).click();
  await tab("同步与高级");
  await page.getByLabel("凭据名称").fill("Demo");
  await page.getByRole("button",{name:"签发凭据"}).click();
  const once=page.getByText("fixture-once",{exact:true});
  await once.waitFor();
  await tab("核心配置");
  await tab("同步与高级");
  await once.waitFor();
  await go(page,"tasks");
  await page.getByRole("dialog").getByRole("button",{name:"取消"}).click();
  await once.waitFor();
  await page.getByRole("button",{name:"我已保存，关闭提示"}).click();
  await once.waitFor({state:"detached"});
});

test("conflict and approval badges open different scoped views",async t=>{
  const a=task("a","电影");
  Object.assign(a.summary,{pending_delete_count:"3",conflict_count:"2"});
  const page=await consolePage(t,{extra:{"/api/v1/sync-tasks":[a]}});
  await go(page,"tasks");
  const query=page.waitForRequest(r=>r.url().includes("/media-files?"));
  await page.getByRole("link",{name:/冲突 2/}).click();
  const params=new URL((await query).url()).searchParams;
  assert.equal(params.get("task_id"),"a");
  assert.equal(params.get("status"),"CONFLICT_CREATE,CONFLICT_MOVE");
  await go(page,"tasks");
  await page.getByRole("link",{name:/待审删除 3/}).click();
  await page.getByRole("tab",{name:/删除审批/,selected:true}).waitFor();
});

test("expired naming restores only the unchanged draft and requires a new review",async t=>{
  let reads=0,naming=0;
  const source=organizerPlan.items[0].source;
  const page=await consolePage(t,{extra:{"/api/v1/organizer/rules":{rules:[organizerRule]}},handle(req){
    const path=new URL(req.url()).pathname;
    if(path.endsWith("/org1/plan")){
      reads++;
      const videos=["A","B"].map((name,i)=>({file_id:String(100+i),name:name+".mp4",mtime:i?reads:1}));
      return {json:{...organizerPlan,run_id:"op"+reads,cleanup_mode:"KEEP",write_enabled:true,
        execution_supported_item_ids:["ready"],naming_groups:[{...source,videos}]}};
    }
    if(path.endsWith("/naming")){
      naming++;
      return {status:409,json:{error:{code:"organizer_preview_stale",message:"draft unavailable"}}};
    }
  }});
  await go(page,"storage/organizer");
  await page.getByRole("button",{name:"直接核对执行计划"}).click();
  const select=page.getByLabel("选择 "+source.source_name,{exact:true});
  await select.check();
  const stem=n=>page.getByLabel("视频基名 "+n+".mp4",{exact:true});
  await stem("A").fill("保留名称");
  await stem("B").fill("已换源");
  await page.getByRole("button",{name:"应用命名修改"}).click();
  await page.getByRole("button",{name:"重新预览",exact:true}).click();
  await page.getByText(/1 个命名修改因来源或策略变化未恢复/).waitFor();
  assert.equal(await stem("A").inputValue(),"保留名称");
  assert.notEqual(await stem("B").inputValue(),"已换源");
  assert.ok(await select.isChecked());
  assert.ok(await page.getByRole("button",{name:"执行选中整理（1）"}).isDisabled());
  assert.equal(naming,1);
});

test("task retry keeps saved NAS and created output across partial failures",async t=>{
  const writes=[];
  const page=await consolePage(t,{extra:{"/api/v1/settings/nas":{host:null,resolver_port:10032,version:"initial"}},handle(req){
    if(req.method()==="GET")return;
    const path=new URL(req.url()).pathname;
    writes.push(path);
    if(path.endsWith("/nas"))return {json:{host:"nas",base:"http://nas:10032",version:"saved"}};
    if(path.endsWith("/output-directories") && writes.length>2)return {json:{path:"/media/Movies"}};
    return {status:409,json:{error:{message:"请核对创建参数"}}};
  }});
  await go(page,"tasks/new");
  await selectMovieDirectory(page);
  await page.getByLabel("NAS IP").fill("nas");
  const submit=page.getByRole("button",{name:"创建同步目录"});
  for(let i=0;i<3;i++){
    await submit.click();
    await page.getByText(/同步目录尚未创建/).waitFor();
    if(i)await page.getByText(/已新建输出目录/).waitFor();
  }
  assert.deepEqual(writes.map(path=>path.split("/").pop()),["nas","output-directories","output-directories","sync-tasks","sync-tasks"]);
});

test("drive actions prefill inbox and task without writing or probing another directory",async t=>{
  const root={id:"0",path:"/",name:""};
  const folder={id:"9007199254740998",path:"/日常",name:"日常"};
  const reads=[],writes=[];
  const page=await consolePage(t,{handle(req){
    const url=new URL(req.url());
    if(req.method()!=="GET")writes.push(url.pathname);
    if(url.pathname.endsWith("/directories")){
      reads.push(url.searchParams.get("parent_id"));
      return {json:{current:root,breadcrumbs:[root],directories:[folder],files:[],next_offset:null}};
    }
  }});
  await go(page,"storage/files");
  const entry=page.getByRole("button",{name:"日常",exact:true});
  await entry.click();
  await entry.click({button:"right"});
  await page.getByRole("button",{name:"设为收件箱"}).click();
  assert.equal(await page.getByLabel("收件箱目录路径").inputValue(),folder.path);
  await page.getByRole("dialog").getByRole("button",{name:"取消",exact:true}).click();
  await entry.click({button:"right"});
  await page.getByRole("button",{name:"设为同步目录"}).click();
  assert.equal(await page.getByLabel("远端根路径").inputValue(),folder.path);
  assert.equal(await page.getByLabel("本地输出目录（容器内路径）").inputValue(),"/media/日常");
  assert.deepEqual(reads,["0"]);
  assert.deepEqual(writes,[]);
});
