import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { test } from "node:test";
import { chromium } from "playwright-core";

const task = (id, name, fields = {}) => ({
  id, name, account_id: "acct", remote_root_id: "1234567890123456789", remote_root_path: "/Movies",
  local_root: "/media/" + id, enabled: true, has_records: true, cron_expr: null, incremental_cron_expr: null,
  incremental_watermark: null, delete_budget: { video: { max_count: 50, min_count: 5, percent: 1 }, meta: { max_count: 200, min_count: 20, percent: 5 } },
  soft_delete_scans: 2, max_component_bytes: 240, fsync_files: false, ...fields,
});
const account = (id, name) => ({ id, name, status: "ACTIVE", ip_scope: "GLOBAL", refresh_token_expires_at: "2027-12-03T00:00:00Z",
  limits: {list_qps: 1, downurl_qps: 1, qpm: 120, qph: 1200, p0_reserve_ratio: 0.35, p2_max_hour_utilization: 0.5, sync_cooldown_secs: 1800, playback_cooldown_secs: 60},
  quota_state: {window_snapshot: null, refresh_cooldown_until: null, sync_cooldown_until: null, playback_cooldown_until: null},
});
const prewarm = () => ({config: {enabled: false, cron_expr: "0 0 18 * * *", interval_secs: 60, max_items: 100}, next_run_at: null,
  state: {status: "IDLE", checked: 0, warmed: 0, skipped: 0, failed: 0, message: null}});
const managedFile = (id, fields = {}) => ({
  id, task_id: "a", file_id: "9223372036854775800", category: "VIDEO", status: "ACTIVE",
  remote_rel_path: id + ".mkv", local_rel_path: id + ".strm", pending_target_path: null,
  size_bytes: "1073741824", sha1: null, remote_mtime: null, last_seen_at: "2026-12-03T00:00:00Z",
  row_version: "9007199254740993", missing_scans: 0, delete_protected: false, can_retry: true, can_rebuild_strm: true, ...fields,
});

async function consolePage(t, { runs = [], pending = [], review, handle, extra = {}, clock = false } = {}) {
  const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  page.setDefaultTimeout(5000);
  if (clock) await page.clock.install({ time: new Date("2026-12-03T04:00:00Z") });
  const tasks = [
    task("a", "电影"),
    task("b", "剧集"),
  ];
  const data = {
    "/healthz": { status: "ok", database: "ok", version: "0.3.0" },
    "/api/v1/accounts": [],
    "/api/v1/media-servers": [],
    "/api/v1/sync-tasks": tasks,
    "/api/v1/sync-runs": runs,
    "/api/v1/pending-deletes": pending,
    "/api/v1/nodes": [],
    "/api/v1/sync-tasks/a/servers": [],
    "/api/v1/sync-tasks/a/prewarm": prewarm(),
    "/api/v1/sync-tasks/a/events": {items:[]},
    ...extra,
  };
  const files = {
    "/": ["index.html", "text/html"],
    "/assets/app.js": ["assets/app.js", "text/javascript"],
    "/assets/app.css": ["assets/app.css", "text/css"],
  };
  await page.route("**/*", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (handle) {
      const response = await handle(route.request());
      if (response) { await route.fulfill(response); return; }
    }
    if (files[path]) {
      const [file, contentType] = files[path];
      await route.fulfill({
        body: await readFile(new URL("../dist/" + file, import.meta.url)),
        contentType,
      });
    } else if (["POST", "PUT", "PATCH", "DELETE"].includes(route.request().method()) && review) {
      await route.fulfill(review(path, route.request().postDataJSON(), route.request().method()));
    } else if (path in data) {
      await route.fulfill({ json: data[path] });
    } else {
      await route.abort();
    }
  });
  await page.goto("http://vane.test/");
  await page.getByLabel("管理员令牌").fill("test");
  await page.getByRole("button", { name: "进入控制面" }).click();
  await page.getByRole("heading", { name: "近期运行" }).waitFor();
  const nav = await page.getByRole("navigation", { name: "主导航" }).boundingBox();
  for (const button of await page.getByRole("navigation", { name: "主导航" }).getByRole("button").all()) {
    const bounds = await button.boundingBox();
    assert.ok(bounds.x >= nav.x && bounds.x + bounds.width <= nav.x + nav.width + 1, "all navigation remains visible on mobile");
  }
  return page;
}

test("run details distinguish stored zeroes, missing stats and unfinished runs", async (t) => {
  const common = {
    task_id: "a",
    mode: "FULL",
    started_at: "2026-12-02T00:00:00Z",
    failed_dirs: 2,
  };
  const page = await consolePage(t, {
    runs: [
      {
        ...common,
        id: "r1",
        run_seq: 1,
        status: "COMPLETED",
        finished_at: "2026-12-02T01:02:03Z",
        stats: {
          created: 12,
          moved: 0,
          conflicts_move: 3,
          frozen: 4,
          cross_root_skipped: 5,
        },
      },
      {
        ...common,
        id: "r2",
        run_seq: 2,
        status: "RUNNING",
        finished_at: null,
        stats: {},
      },
    ],
  });
  const toggle = page.getByRole("button", { name: "电影 · #1" });
  await toggle.click();
  for (const [label, expected] of Object.entries({
    耗时: "1 小时 2 分 3 秒",
    新增: "12",
    移动: "0",
    移动冲突: "3",
    冻结待审: "4",
    跨根跳过: "5",
    失败目录: "2",
  })) {
    assert.equal(
      await page.getByText(label, { exact: true }).locator("+ dd").innerText(),
      expected,
    );
  }
  assert.equal(await page.getByText("创建冲突", { exact: true }).count(), 0);
  await page.getByRole("button", { name: "电影 · #2" }).click();
  await page.getByText("暂无已记录的文件统计。").waitFor();
  assert.equal(
    await page.getByText("耗时", { exact: true }).locator("+ dd").innerText(),
    "运行中",
  );
  assert.equal(await toggle.getAttribute("aria-expanded"), "false");
});

test("prewarm settings are task-scoped, disabled by default and show persisted progress", async (t) => {
  const endpoint = "/api/v1/sync-tasks/a/prewarm";
  let state = { config: { enabled: false, cron_expr: "0 0 18 * * *", interval_secs: 60, max_items: 100 }, next_run_at: null, state: { status: "IDLE", checked: 0, warmed: 0, skipped: 0, failed: 0, message: null } };
  const calls = [];
  const page = await consolePage(t, {
    extra: { [endpoint]: state, "/api/v1/sync-tasks/a/servers": [] },
    review(path, body) {
      calls.push({path, body});
      Object.assign(state, { config: body, state: {...state.state, status: "WAITING", message: "等待播放空闲、后台配额或冷却结束", checked: 7, warmed: 2, skipped: 5} });
      return {json:state};
    },
  });
  await page.getByRole("button", {name:"同步任务", exact:true}).click();
  await page.getByRole("button", {name:/电影/}).click();
  const region = page.getByRole("region", {name:"MediaInfo 预热"});
  await region.getByText(/NFO Saver 后/).waitFor();
  assert.equal(await region.getByLabel("启用定时预热").isChecked(),false);
  await region.getByLabel("启用定时预热").check();
  await region.getByLabel("探测间隔（秒）").fill("30");
  await region.getByLabel("每轮最多检查条目").fill("50");
  await region.getByRole("button",{name:"保存预热设置"}).click();
  await region.getByText(/已检查 7/).waitFor();
  assert.deepEqual(calls[0],{path:endpoint,body:{enabled:true,cron_expr:"0 0 18 * * *",interval_secs:30,max_items:50}});
  await region.getByLabel("启用定时预热").uncheck();
  await region.getByRole("button",{name:"保存预热设置"}).click();
  await page.getByRole("status").filter({hasText:"预热设置已保存"}).waitFor();
  assert.equal(calls[1].body.enabled,false);
});

test("task-scoped selection survives arrivals, mixed outcomes and partial request failure", async (t) => {
  const item = (id, task_id = "a") => ({
    id,
    task_id,
    file_id: "1234567890123456789",
    local_rel_path: id + ".strm",
  });
  const pending = ["one", "two", "three", "four"].map((id) => item(id));
  pending.push(item("series", "b"));
  const calls = [];
  const page = await consolePage(t, {
    pending,
    review(path, body) {
      calls.push({ path, body });
      if (calls.length === 1) {
        pending.splice(0, 3);
        return {
          json: {
            resolved: ["one"],
            cancelled_reappeared: ["two"],
            skipped_stale: [{ id: "three", reason: "stale" }],
            left_pending: 1,
            aborted: "quota",
          },
        };
      }
      if (calls.length === 2) {
        pending.splice(
          pending.findIndex((p) => p.id === "four"),
          1,
        );
        return { status: 500, json: { error: { message: "模拟部分失败" } } };
      }
      return {
        json: {
          resolved: ["new"],
          cancelled_reappeared: [],
          skipped_stale: [],
          left_pending: 0,
          aborted: null,
        },
      };
    },
  });
  await page.getByRole("button", { name: "删除审批" }).click();
  const movies = page.getByRole("region", { name: /电影/ });
  const series = page.getByRole("region", { name: /剧集/ });
  const approve = movies.getByRole("button", { name: "批准删除所选" });
  const reject = movies.getByRole("button", { name: "驳回所选" });
  assert(await approve.isDisabled());
  await movies.getByLabel("全选当前显示项").check();
  pending.push(item("new"));
  await page.getByRole("button", { name: "刷新" }).click();
  await movies.getByLabel(/new.strm/).waitFor();
  assert.equal(await movies.getByLabel(/new.strm/).isChecked(), false);
  assert.equal(
    await movies
      .getByLabel("全选当前显示项")
      .evaluate((node) => node.indeterminate),
    true,
  );
  assert(
    await series.getByRole("button", { name: "批准删除所选" }).isDisabled(),
  );
  await movies.getByLabel("跳过远端复核").check();
  const dialogs = [];
  let cancelSecond = true;
  page.on("dialog", async (d) => {
    dialogs.push(d.message());
    if (cancelSecond && dialogs.length === 2) await d.dismiss();
    else await d.accept();
  });
  await approve.click();
  assert.equal(calls.length, 0);
  assert.equal(dialogs.length, 2);
  cancelSecond = false;
  await approve.click();
  await page.getByRole("status").filter({ hasText: "复核中止" }).waitFor();
  assert.deepEqual(calls[0], {
    path: "/api/v1/pending-deletes/approve",
    body: {
      task_id: "a",
      ids: ["one", "two", "three", "four"],
      skip_remote_recheck: true,
    },
  });
  const report = await page.getByRole("status").innerText();
  for (const s of [
    "已批准删除 1",
    "远端重现并撤销 1",
    "记录已变化并跳过 1",
    "仍待审批 1",
  ])
    assert(report.includes(s));
  await movies.getByLabel("全选当前显示项").check();
  assert.equal(await movies.getByLabel("跳过远端复核").isChecked(), false);
  await reject.click();
  await page.getByRole("alert").filter({ hasText: "模拟部分失败" }).waitFor();
  assert.deepEqual(calls[1].body, { task_id: "a", ids: ["four", "new"] });
  assert.equal(await movies.getByLabel(/four.strm/).count(), 0);
  await reject.click();
  await page.getByRole("status").filter({ hasText: "已驳回 1" }).waitFor();
  assert.deepEqual(calls[2], {
    path: "/api/v1/pending-deletes/reject",
    body: { task_id: "a", ids: ["new"] },
  });
});

test("media server editor preserves, updates and clears resolver host and IPv4/IPv6 CIDRs", async (t) => {
  const server = {id:"s",name:"隔离媒体",server_kind:"EMBY",upstream_url:"http://emby:8096",route_host:"media.test",listen_port:null,path_prefix_map:[],enabled:true,resolver_host:"emby.internal",resolver_allow_cidrs:["172.20.0.10/32","2001:db8::/64"]};
  const calls = [];
  const page = await consolePage(t, {extra:{"/api/v1/media-servers":[server]},review(path,body){calls.push({path,body});Object.assign(server,body);return {json:server};}});
  await page.getByRole("button",{name:"媒体服务器",exact:true}).click();
  await page.getByRole("button",{name:/隔离媒体/}).click();
  assert.equal(await page.getByLabel("内部解析 Host").inputValue(),"emby.internal");
  assert.equal(await page.getByLabel("内部解析来源 CIDR").inputValue(),"172.20.0.10/32\n2001:db8::/64");
  await page.getByLabel("内部解析 Host").fill("other.internal");
  await page.getByLabel("内部解析来源 CIDR").fill("10.2.0.10/32, ::ffff:10.2.0.11/128\n2001:db8:1::/64");
  await Promise.all([
    page.waitForResponse(r=>r.request().method()==="PATCH"),
    page.getByRole("button",{name:"保存服务器"}).click(),
  ]);
  await page.getByRole("status").filter({hasText:"媒体服务器已保存"}).waitFor();
  assert.equal(calls[0].path,"/api/v1/media-servers/s");
  assert.equal(calls[0].body.resolver_host,"other.internal");
  assert.deepEqual(calls[0].body.resolver_allow_cidrs,["10.2.0.10/32","::ffff:10.2.0.11/128","2001:db8:1::/64"]);
  assert.equal("api_key" in calls[0].body,false);
  await page.getByLabel("内部解析 Host").fill("");
  await page.getByLabel("内部解析来源 CIDR").fill("");
  await Promise.all([
    page.waitForResponse(r=>r.request().method()==="PATCH"),
    page.getByRole("button",{name:"保存服务器"}).click(),
  ]);
  await page.getByRole("status").filter({hasText:"媒体服务器已保存"}).waitFor();
  assert.equal(calls[1].body.resolver_host,null);
  assert.deepEqual(calls[1].body.resolver_allow_cidrs,[]);
});

test("account management saves flat limits, confirms disable/delete and respects owned tasks", async (t) => {
  const accounts = [account("acct", "主账号"), account("free", "空账号")];
  const calls = [];
  const page = await consolePage(t, { extra: { "/api/v1/accounts": accounts }, review(path, body, method) {
    calls.push({ path, body, method });
    const index = accounts.findIndex((a) => path.endsWith("/" + a.id));
    if (method === "DELETE") { accounts.splice(index, 1); return { status: 204 }; }
    const { name, status, ip_scope, ...limits } = body;
    Object.assign(accounts[index], name ? {name} : {}, status ? {status} : {}, ip_scope ? {ip_scope} : {});
    Object.assign(accounts[index].limits, limits);
    return { json: accounts[index] };
  }});
  await page.getByRole("button", { name: "网盘账号", exact: true }).click();
  await page.getByRole("button", { name: /主账号/ }).click();
  assert(await page.getByRole("button", { name: "删除账号", exact: true }).isDisabled());
  await page.getByLabel("账号名称", { exact: true }).fill("家庭账号");
  await page.getByLabel("每分钟取链上限").fill("90");
  await page.getByRole("button", { name: "保存设置" }).click();
  await page.getByRole("status").filter({ hasText: "账号设置已保存" }).waitFor();
  assert.equal(calls[0].body.name, "家庭账号");
  assert.equal(calls[0].body.qpm, 90);
  assert.equal("limits" in calls[0].body, false);
  let allow = false;
  page.on("dialog", (d) => allow ? d.accept() : d.dismiss());
  await page.getByRole("button", { name: "停用账号" }).click();
  assert.equal(calls.length, 1);
  allow = true;
  await page.getByRole("button", { name: "停用账号" }).click();
  await page.getByRole("button", { name: "启用账号" }).waitFor();
  assert.deepEqual(calls[1].body, {status: "DISABLED"});
  await page.getByRole("button", { name: "启用账号" }).click();
  await page.getByRole("button", { name: "停用账号" }).waitFor();
  assert.deepEqual(calls[2].body, {status: "ACTIVE"});
  await page.getByRole("button", { name: /空账号/ }).click();
  await page.getByRole("button", { name: "删除账号", exact: true }).click();
  await page.getByRole("status").filter({hasText: "账号已删除"}).waitFor();
  assert.equal(calls[3].path, "/api/v1/accounts/free");
  assert.equal(calls[3].method, "DELETE");
});

test("task settings round trip zero budgets, preserve drafts on refresh and require named deletion", async (t) => {
  const tasks = [task("a", "电影", { enabled: false })];
  const calls = [];
  const page = await consolePage(t, {clock: true, extra: {"/api/v1/accounts": [account("acct", "主账号")], "/api/v1/sync-tasks": tasks},
    review(path, body, method) {
      calls.push({path, body, method});
      if (method === "DELETE") {tasks.splice(0); return {status: 204};}
      if (path.endsWith("/run")) return {json: {status: "started"}};
      Object.assign(tasks[0], body);
      return {json: tasks[0]};
    }});
  await page.getByRole("button", {name:"同步任务", exact:true}).click();
  await page.getByRole("button", {name:/电影/}).click();
  assert.equal(await page.getByLabel("远端根目录 ID", {exact:true}).count(), 0);
  await page.getByLabel("任务名称").fill("我的电影");
  await page.getByText("高级设置 · 删除保护与文件写入", {exact:true}).click();
  await page.getByLabel("连续缺失扫描次数").fill("3");
  await page.getByLabel("文件名单段上限（字节）").fill("130");
  await page.getByLabel("每个文件写入后同步到磁盘").check();
  await page.getByLabel("视频 · 数量上限").fill("0");
  await page.getByLabel("视频 · 比例规则起算数量").fill("1");
  assert.equal(await page.getByLabel("视频 · 比例规则起算数量").evaluate((n) => n.validity.valid), false);
  await page.getByLabel("视频 · 比例规则起算数量").fill("0");
  await page.getByLabel("视频 · 比例阈值（%）").fill("0");
  assert.equal(await page.getByLabel("全量 · 常用计划", {exact:true}).count(), 0);
  await page.getByLabel("增量 · 常用计划", {exact:true}).selectOption({label:"每 15 分钟"});
  const refreshed = page.waitForResponse((r) => new URL(r.url()).pathname === "/api/v1/sync-tasks");
  await page.clock.runFor(10001);
  await refreshed;
  assert.equal(await page.getByLabel("任务名称").inputValue(), "我的电影");
  assert.equal(await page.getByLabel("连续缺失扫描次数").inputValue(), "3");
  assert.equal(await page.getByLabel("全量 Cron · UTC", {exact:true}).count(), 0);
  await page.getByRole("button", {name:"保存任务", exact:true}).click();
  await page.getByRole("status").filter({hasText:"任务已保存"}).waitFor();
  assert.deepEqual(calls[0].body.delete_budget.video, {max_count:0, min_count:0, percent:0});
  assert.deepEqual(calls[0].body.delete_budget.meta, {max_count:200, min_count:20, percent:5});
  assert.equal(calls[0].body.fsync_files,true);
  assert.equal(calls[0].body.soft_delete_scans,3);
  assert.equal(calls[0].body.max_component_bytes,130);
  assert.equal(calls[0].body.incremental_cron_expr,"0 */15 * * * *");
  assert.equal("remote_root_id" in calls[0].body,false);
  page.on("dialog", (d) => d.type() === "prompt" ? d.accept("错误名称") : d.accept());
  await page.getByRole("button", {name:"运行增量", exact:true}).click();
  await page.getByRole("status").filter({hasText:"运行请求已受理"}).waitFor();
  assert.deepEqual(calls[1].body,{mode:"INCREMENTAL",force:true});
  await page.getByRole("button", {name:"删除任务", exact:true}).click();
  assert.equal(calls.length,2);
  page.removeAllListeners("dialog");
  page.on("dialog", (d) => d.accept("我的电影"));
  await page.getByRole("button", {name:"删除任务", exact:true}).click();
  await page.getByRole("status").filter({hasText:"任务已删除，本地文件已保留"}).waitFor();
  assert.equal(calls[2].method,"DELETE");
});

test("unused task roots remain editable and external IDs stay strings", async (t) => {
  const value = task("a","电影",{has_records:false});
  const calls = [];
  const page = await consolePage(t,{extra:{"/api/v1/accounts":[account("acct","主账号")],"/api/v1/sync-tasks":[value]},review(path,body){calls.push({path,body});Object.assign(value,body);return {json:value};}});
  await page.getByRole("button",{name:"同步任务",exact:true}).click();
  await page.getByRole("button",{name:/电影/}).click();
  await page.getByLabel("远端根目录 ID",{exact:true}).fill("9876543210987654321");
  await page.getByLabel("远端根路径",{exact:true}).fill("/Series");
  await page.getByLabel("本地媒体目录").fill("/media/Series");
  await page.getByRole("button",{name:"保存任务",exact:true}).click();
  await page.getByRole("status").filter({hasText:"任务已保存"}).waitFor();
  assert.equal(calls[0].body.remote_root_id,"9876543210987654321");
  assert.equal(calls[0].body.local_root,"/media/Series");
});

test("history uses server filters and stable cursors, ignores stale responses and refreshes", async (t) => {
  const run = (i) => ({id:"r"+i,task_id:"a",run_seq:i,mode:"FULL",status:"COMPLETED",started_at:"2026-12-03T00:00:00Z",finished_at:null,stats:{},failed_dirs:0});
  const rows = Array.from({length:25},(_,i)=>run(25-i));
  let reads = 0;
  let fail = false;
  let releaseOld;
  const oldResponse = new Promise((resolve)=>{releaseOld=resolve;});
  const queries = [];
  const page = await consolePage(t,{clock:true, handle:async(request)=>{
    const u = new URL(request.url());
    if(u.pathname !== "/api/v1/sync-runs" || !u.search) return;
    queries.push(u.searchParams);
    reads++;
    if(fail) return {status:503,json:{error:{message:"历史暂时不可用"}}};
    if(u.searchParams.get("task_id")==="b") {await oldResponse;return {json:[{...run(999),task_id:"b"}]};}
    let selected = rows.filter((r)=>!u.searchParams.has("mode")||r.mode===u.searchParams.get("mode"));
    selected = selected.filter((r)=>!u.searchParams.has("status")||r.status===u.searchParams.get("status"));
    const cursor = u.searchParams.get("before");
    if(cursor) selected = selected.slice(selected.findIndex((r)=>r.id===cursor)+1);
    return {json:selected.slice(0,Number(u.searchParams.get("limit")))};
  }});
  await page.getByRole("button",{name:"运行记录",exact:true}).click();
  await page.getByRole("button",{name:"电影 · #25"}).waitFor();
  await page.getByRole("button",{name:"下一页",exact:true}).click();
  await page.getByRole("button",{name:"电影 · #5"}).waitFor();
  assert.equal(queries.at(-1).get("before"),"r6");
  rows.unshift(run(26));
  await page.clock.runFor(10001);
  await page.getByRole("button",{name:"电影 · #5"}).waitFor();
  assert.equal(await page.getByRole("button",{name:"电影 · #6",exact:true}).count(),0);
  await page.getByRole("button",{name:"回到最新",exact:true}).click();
  await page.getByRole("button",{name:"电影 · #26"}).waitFor();
  await Promise.all([page.waitForRequest((r)=>r.url().includes("task_id=b")), page.getByLabel("筛选任务").selectOption("b")]);
  await page.getByLabel("筛选任务").selectOption("a");
  await page.getByRole("button",{name:"电影 · #26"}).waitFor();
  releaseOld();
  await page.getByLabel("筛选状态").selectOption("RUNNING");
  await page.getByText("还没有同步运行记录。").waitFor();
  assert.equal(queries.at(-1).get("status"),"RUNNING");
  assert.equal(await page.getByRole("button",{name:/#999/}).count(),0);
  fail=true;
  await page.getByLabel("筛选模式").selectOption("INCREMENTAL");
  await page.getByRole("alert").filter({hasText:"历史暂时不可用"}).waitFor();
  assert(await page.getByRole("button",{name:"下一页",exact:true}).isDisabled());
  await page.getByLabel("自动刷新",{exact:true}).selectOption("0");
  const count=reads;
  await page.clock.runFor(30001);
  assert.equal(reads,count);
});

test("prewarm polling preserves unsaved settings and node failures preserve the last snapshot", async (t) => {
  const state=prewarm();
  const nodes=[{node_id:"nas-proxy",last_seen_at:"2026-12-03T03:59:55Z",snapshot_etag:'"snapshot-v1"'}];
  let unavailable=false;
  const page=await consolePage(t,{clock:true,extra:{"/api/v1/sync-tasks/a/prewarm":state},handle(request){
    if(new URL(request.url()).pathname==="/api/v1/nodes") return unavailable ? {status:503,json:{error:{message:"节点暂时不可用"}}} : {json:nodes};
  }});
  await page.getByRole("button",{name:"同步任务",exact:true}).click();
  await page.getByRole("button",{name:/电影/}).click();
  const region=page.getByRole("region",{name:"MediaInfo 预热"});
  await region.getByLabel("探测间隔（秒）").fill("90");
  await region.getByLabel("启用定时预热").check();
  state.state.checked=9;
  await page.clock.runFor(10001);
  await region.getByText(/已检查 9/).waitFor();
  assert.equal(await region.getByLabel("探测间隔（秒）").inputValue(),"90");
  assert(await region.getByLabel("启用定时预热").isChecked());
  await page.getByRole("button",{name:"节点与运维",exact:true}).click();
  await page.getByText("nas-proxy",{exact:true}).waitFor();
  unavailable=true;
  await page.clock.runFor(10001);
  await page.getByRole("alert").filter({hasText:"节点暂时不可用"}).waitFor();
  assert.equal(await page.getByText("nas-proxy",{exact:true}).count(),1);
  unavailable=false;
  nodes.splice(0);
  await page.clock.runFor(10001);
  await page.getByText("当前没有已登记的活跃代理节点。").waitFor();
  const folder=new URL("../../target/web-panel-review/",import.meta.url);
  await mkdir(folder,{recursive:true});
  await page.screenshot({path:new URL("operations-mobile.png",folder).pathname,fullPage:true});
  await page.setViewportSize({width:1440,height:1000});
  await page.screenshot({path:new URL("operations-desktop.png",folder).pathname,fullPage:true});
});

test("directory picker follows pagination and canonical breadcrumbs without losing large IDs", async (t) => {
  const largeId = "9223372036854775800";
  const root = {id:"0",name:"网盘根目录",path:"/"};
  const folder = {id:largeId,name:"电影",path:"/电影"};
  const requests = [], writes = [];
  const page = await consolePage(t, {
    extra:{"/api/v1/accounts":[account("acct","115")], "/api/v1/sync-tasks":[task("a","待配置",{has_records:false})]},
    handle(req) {
      const url = new URL(req.url());
      if (!url.pathname.endsWith("/directories")) return;
      requests.push(url.searchParams);
      if (url.searchParams.get("parent_id") === largeId) return {json:{current:folder,breadcrumbs:[root,folder],directories:[],next_offset:null}};
      return {json:{current:root,breadcrumbs:[root],directories:url.searchParams.get("offset") === "100" ? [folder] : [],next_offset:url.searchParams.get("offset") === "100" ? null : "100"}};
    },
    review(path,body) { writes.push({path,body}); return {json:{}}; },
  });
  await page.getByRole("button",{name:"同步任务",exact:true}).click();
  await page.getByRole("button",{name:/待配置/}).click();
  await page.getByRole("button",{name:"浏览网盘目录"}).click();
  const picker = page.getByRole("region",{name:"网盘目录选择"});
  await picker.getByText("此页没有子目录。仍有下一页可查看。").waitFor();
  await picker.getByRole("button",{name:"下一页目录"}).click();
  await picker.getByRole("button",{name:"打开 电影"}).click();
  await picker.getByRole("button",{name:"选择当前目录"}).click();
  assert.equal(await page.getByLabel("远端根目录 ID").inputValue(),largeId);
  assert.equal(await page.getByLabel("远端根路径").inputValue(),"/电影");
  assert.deepEqual(requests.map(q => [q.get("parent_id"),q.get("offset")]), [["0","0"],["0","100"],[largeId,"0"]]);
  await page.getByRole("button",{name:"保存任务",exact:true}).click();
  await page.getByRole("status").filter({hasText:"任务已保存"}).waitFor();
  assert.equal(writes[0].body.remote_root_id,largeId);
  assert.equal(writes[0].body.remote_root_path,"/电影");
  await page.getByRole("button",{name:"浏览网盘目录"}).click();
  await picker.getByRole("button",{name:"选择当前目录"}).waitFor();
  await mkdir(new URL("../../target/web-panel-review/",import.meta.url),{recursive:true});
  await page.screenshot({path:new URL("../../target/web-panel-review/directory-mobile.png",import.meta.url).pathname,fullPage:true});
});

test("closing directory picker fences stale responses and account changes clear selected roots", async (t) => {
  let release;
  const root = {id:"0",name:"网盘根目录",path:"/"};
  const page = await consolePage(t, {
    extra:{"/api/v1/accounts":[account("acct","原账号"),account("other","另一个账号")],"/api/v1/sync-tasks":[task("a","可编辑",{has_records:false})]},
    async handle(req) {
      if (!new URL(req.url()).pathname.endsWith("/directories")) return;
      await new Promise(resolve => {release=resolve;});
      return {json:{current:root,breadcrumbs:[root],directories:[],next_offset:null}};
    },
  });
  await page.getByRole("button",{name:"同步任务",exact:true}).click();
  await page.getByRole("button",{name:/可编辑/}).click();
  const requested=page.waitForRequest(req=>req.url().includes("/directories?"));
  await page.getByRole("button",{name:"浏览网盘目录"}).click(); await requested;
  await page.getByRole("button",{name:"关闭目录选择"}).click();
  await page.getByLabel("账号",{exact:true}).selectOption("other");
  release();
  assert.equal(await page.getByRole("region",{name:"网盘目录选择"}).count(),0);
  assert.equal(await page.getByLabel("远端根目录 ID").inputValue(),"0");
  assert.equal(await page.getByLabel("远端根路径").inputValue(),"/");
});

test("stop targets the displayed run, confirms and prevents repeated requests", async (t) => {
  const run={id:"run-stop",task_id:"a",run_seq:7,mode:"FULL",status:"RUNNING",started_at:"2026-12-03T00:00:00Z",finished_at:null,stats:{}};
  const requests=[];
  const page=await consolePage(t,{
    runs:[run],review(path,body){requests.push(path);Object.assign(run,{cancel_requested:true});return {status:202,json:{status:"cancelling"}};},
  });
  page.once("dialog",dialog=>dialog.dismiss());
  await page.getByRole("button",{name:"停止同步 #7"}).click();
  assert.equal(requests.length,0);
  page.once("dialog",dialog=>dialog.accept());
  await page.getByRole("button",{name:"停止同步 #7"}).click();
  await page.getByRole("status").filter({hasText:"停止请求已受理"}).waitFor();
  assert.deepEqual(requests,["/api/v1/sync-runs/run-stop/cancel"]);
  assert.equal(await page.getByRole("button",{name:"正在停止…"}).isDisabled(),true);
  Object.assign(run,{status:"CANCELLED",finished_at:"2026-12-03T00:01:00Z"});
  await page.getByRole("button",{name:/↻.*刷新/}).click();
  await page.getByText("已停止",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"正在停止…"}).count(),0);
});

test("manual prewarm queues saved settings without enabling cron or erasing drafts", async (t) => {
  const endpoint="/api/v1/sync-tasks/a/prewarm";
  const state=prewarm(),requests=[];
  const page=await consolePage(t,{
    extra:{[endpoint]:state},
    review(path,body,method){requests.push({path,body,method});Object.assign(state,{manual_requested:true,next_run_at:"2026-12-03T00:00:00Z"});return {status:202,json:state};},
  });
  await page.getByRole("button",{name:"同步任务",exact:true}).click();
  await page.getByRole("button",{name:/电影/}).click();
  const region=page.getByRole("region",{name:"MediaInfo 预热"});
  await region.getByLabel("探测间隔（秒）").fill("90");
  await region.getByRole("button",{name:"立即预热一次"}).click();
  await page.getByRole("status").filter({hasText:"单次预热已排队"}).waitFor();
  assert.equal(requests[0].path,endpoint+"/run");
  assert.equal(requests[0].method,"POST");
  assert.equal(requests[0].body,null);
  assert.equal(await region.getByLabel("启用定时预热").isChecked(),false);
  assert.equal(await region.getByLabel("探测间隔（秒）").inputValue(),"90");
  assert.equal(await region.getByRole("button",{name:"立即预热一次"}).isDisabled(),true);
});

test("live run details refresh counts, string IDs and issues, then stop polling terminal runs", async (t) => {
  let reads = 0;
  const progress = { stage: "LISTING", updated_at: "2026-12-03T04:00:00Z", processed_files: 0, total_files: null, activities: [{kind:"QUOTA",path:null,file_id:"9007199254740993"}], issues: [], dropped_issues: 0 };
  const running = {id:"live",task_id:"a",run_seq:8,mode:"FULL",status:"RUNNING",failed_dirs:0,started_at:"2026-12-03T04:00:00Z",finished_at:null,stats:{pages:1},progress};
  const page = await consolePage(t, { clock:true,runs:[running], handle(request) {
    if (new URL(request.url()).pathname === "/api/v1/sync-runs/live") {
      ++reads;
      return {json: reads === 1 ? running : {...running,status:"COMPLETED",finished_at:"2026-12-03T04:00:02Z",stats:{created:1},progress:{...progress,stage:"FINISHED",updated_at:"2026-12-03T04:00:02Z",processed_files:2,total_files:2,activities:[],issues:[{code:"CREATE_CONFLICT",path:"电影/A.mkv",file_id:"9007199254740993",at:"2026-12-03T04:00:02Z"}]}}};
    }
  }});
  await page.getByRole("button",{name:"电影 · #8"}).click();
  await page.getByText("等待配额（可能正在为播放让步）").waitFor();
  await page.clock.runFor(2200);
  await page.getByText("电影/A.mkv",{exact:true}).waitFor();
  assert.equal(await page.getByText("文件处理",{exact:true}).locator("+ dd").innerText(),"2 / 2");
  assert.match(await page.getByLabel("同步运行详情").innerText(),/9007199254740993/);
  assert.equal(await page.getByRole("button", {name:"停止同步 #8"}).count(), 0, "detail completion also updates its parent row");
  const after = reads;
  await page.clock.runFor(4500);
  assert.equal(reads,after,"terminal detail stops polling");
  const folder = new URL("../../target/web-panel-review/",import.meta.url);
  await mkdir(folder,{recursive:true});
  await page.screenshot({path:new URL("run-detail-mobile.png",folder).pathname,fullPage:true});
});

test("deployment diagnostics preserve incomplete checks and clear transient playback credentials", async (t) => {
  const requests=[];
  const server={id:"server",name:"家庭影院",server_kind:"EMBY",upstream_url:"http://emby:8096",enabled:true,path_prefix_map:[]};
  const report={task_id:"a",media_server_id:"server",checked_at:"2026-12-03T04:00:00Z",checks:[
    {id:"filesystem",title:"挂载目录与写入权限",status:"PASS",detail:"临时文件已清理",advice:""},
    {id:"mapping",title:"媒体条目与路径映射",status:"WARN",detail:"未找到匹配样本",advice:"检查路径映射和媒体库扫描"},
    {id:"playback",title:"用户播放 302",status:"SKIP",detail:"样本尚未匹配到媒体条目",advice:"先修复路径映射"},
  ]};
  const page=await consolePage(t,{extra:{"/api/v1/media-servers":[server],"/api/v1/sync-tasks/a/servers":[{media_server_id:"server",library_id:null}],"/api/v1/sync-tasks/a/diagnostic-samples":[{id:"sample",path:"电影/A.strm"}]},handle(request){
    if(new URL(request.url()).pathname === "/api/v1/sync-tasks/a/diagnostics") {requests.push(request.postDataJSON());return {json:report};}
  }});
  await page.getByRole("navigation").getByRole("button",{name:/节点与运维/}).click();
  await page.getByText("播放验证与样本定位",{exact:true}).click();
  await page.getByLabel("验证用户播放 302").check();
  await page.getByLabel("实际代理地址").fill("https://media.example.com/");
  await page.getByLabel("媒体用户令牌（临时）").fill("never-store-user-secret");
  await page.getByRole("button",{name:"运行自检",exact:true}).click();
  await page.getByLabel("自检结果").waitFor();
  assert.equal(requests[0].playback.proxy_base,"https://media.example.com");
  assert.equal(requests[0].sample_id,"sample");
  assert.equal(requests[0].playback.user_token,"never-store-user-secret");
  assert.equal(await page.getByLabel("媒体用户令牌（临时）").inputValue(),"");
  assert.match(await page.getByLabel("自检结果").innerText(),/2 项待确认或未验证/);
  assert.doesNotMatch(await page.getByLabel("自检结果").innerText(),/never-store-user-secret/);
  assert.equal(await page.evaluate(()=>JSON.stringify({...localStorage,...sessionStorage})).then(s=>s.includes("never-store-user-secret")),false);
  const folder=new URL("../../target/web-panel-review/",import.meta.url);
  await mkdir(folder,{recursive:true});
  await page.screenshot({path:new URL("diagnostics-mobile.png",folder).pathname,fullPage:true});
  await page.setViewportSize({width:1440,height:1000});
  await page.screenshot({path:new URL("diagnostics-desktop.png",folder).pathname,fullPage:true});
});

test("switching diagnostic tasks discards late reports", async (t) => {
  let release, started=false;
  const wait=new Promise(resolve=>{release=resolve;});
  const server={id:"s",name:"媒体",enabled:true};
  const page=await consolePage(t,{extra:{"/api/v1/media-servers":[server],"/api/v1/sync-tasks/a/servers":[{media_server_id:"s"}],"/api/v1/sync-tasks/b/servers":[{media_server_id:"s"}],"/api/v1/sync-tasks/a/diagnostic-samples":[],"/api/v1/sync-tasks/b/diagnostic-samples":[]},async handle(request){
    if(new URL(request.url()).pathname==="/api/v1/sync-tasks/a/diagnostics"){started=true;await wait;return {json:{checks:[{id:"late",title:"旧任务报告",status:"FAIL",detail:"old",advice:""}]}};}
  }});
  await page.getByRole("navigation").getByRole("button",{name:/节点与运维/}).click();
  await page.getByRole("button",{name:"运行自检",exact:true}).click();
  await page.getByRole("status").waitFor();
  assert.equal(started,true);
  await page.getByLabel("自检任务").selectOption("b");
  release();
  await page.getByRole("button",{name:"运行自检",exact:true}).waitFor();
  assert.equal(await page.getByText("旧任务报告",{exact:true}).count(),0);
});

test("managed file selection spans pages, keeps original versions and clears on filter changes", async (t) => {
  const calls = [];
  let version = "9007199254740993";
  const page = await consolePage(t, { handle(request) {
    const url = new URL(request.url());
    if (url.pathname === "/api/v1/media-files") {
      const next = url.searchParams.get("after") === "one";
      return {json: {items: [managedFile(next ? "two" : "one", {row_version: version})], next: next ? null : "one"}};
    }
    if (url.pathname.endsWith("/repair")) {
      calls.push(request.postDataJSON());
      return calls.length === 1 ? {status: 409, json: {error: {message: "选择已变化，请重新选择"}}} : {json: {status: "started", run_id: "repair"}};
    }
  }});
  await page.getByRole("button", {name: "托管文件", exact: true}).click();
  assert.equal(await page.getByLabel("选择 one.mkv", {exact: true}).isEnabled(), false);
  await page.getByLabel("文件所属任务").selectOption("a");
  await page.getByLabel("选择 one.mkv", {exact: true}).check();
  await page.getByRole("button", {name: "下一页", exact: true}).click();
  await page.getByLabel("选择 two.mkv", {exact: true}).check();
  await page.getByText("已选 2 / 100", {exact:true}).waitFor();
  version = "9007199254740994";
  await page.getByRole("button", {name: "刷新文件列表", exact: true}).click();
  await page.getByRole("button", {name: "重试选中", exact:true}).click();
  await page.getByRole("alert").filter({hasText:"选择已变化"}).waitFor();
  assert.deepEqual(calls[0], {action: "RETRY", files: [{id: "one", row_version: "9007199254740993"}, {id: "two", row_version: "9007199254740993"}]});
  await page.getByText("已选 2 / 100", {exact:true}).waitFor();
  await page.getByLabel("文件状态").selectOption("CONFLICT_CREATE");
  await page.getByText("已选 0 / 100", {exact:true}).waitFor();
  await page.getByLabel("选择 one.mkv", {exact: true}).check();
  await page.getByRole("button", {name: "重试选中", exact:true}).click();
  await page.getByRole("status").filter({hasText:"已提交 1 个文件重试"}).waitFor();
  assert.equal(calls[1].files[0].row_version, "9007199254740994");
  await page.getByText("已选 0 / 100", {exact:true}).waitFor();
});

test("managed file details show real local state and rebuild only missing STRMs", async (t) => {
  const calls = [];
  let local = "MISSING";
  const file = managedFile("Movie", {remote_rel_path:"电影/<img onerror=alert(1)>.mkv", pending_target_path:"目标/Movie.strm"});
  const page = await consolePage(t, { handle(request) {
    const url = new URL(request.url());
    if (url.pathname === "/api/v1/media-files") return {json:{items:[file], next:null}};
    if (url.pathname === "/api/v1/media-files/Movie") return {json:{file, task:{id:"a",name:"电影",remote_root_path:"/远端",local_root:"/media/a"}, local:{state:local,checked_at:"2026-12-03T00:00:00Z"}}};
    if (url.pathname.endsWith("/repair")) { calls.push(request.postDataJSON()); local="MATCHES"; return {json:{status:"started",run_id:"repair"}}; }
  }});
  await page.getByRole("button", {name:"托管文件", exact:true}).click();
  await page.getByLabel("文件所属任务").selectOption("a");
  await page.getByRole("button", {name:/电影\/<img/}).click();
  const detail = page.getByRole("region", {name:"文件详情"});
  await detail.getByRole("heading", {name:"本地缺失"}).waitFor();
  await detail.getByText("9223372036854775800", {exact:true}).waitFor();
  await detail.getByText("/media/a/目标/Movie.strm", {exact:true}).waitFor();
  assert.equal(await page.locator("img").count(),0,"paths are rendered as text");
  await mkdir(new URL("../../target/web-files-review/", import.meta.url), {recursive:true});
  await page.screenshot({path:new URL("../../target/web-files-review/files-mobile.png",import.meta.url).pathname,fullPage:true});
  await page.setViewportSize({width:1440,height:1100});
  await page.screenshot({path:new URL("../../target/web-files-review/files-desktop.png",import.meta.url).pathname,fullPage:true});
  await detail.getByRole("button", {name:"补建此 STRM"}).click();
  await detail.getByRole("heading", {name:"内容匹配"}).waitFor();
  assert.deepEqual(calls, [{action:"REBUILD_STRM",files:[{id:"Movie",row_version:"9007199254740993"}]}]);
  assert.equal(await detail.getByRole("button", {name:"补建此 STRM"}).isEnabled(), false);
  local="DIFFERENT";
  await detail.getByRole("button", {name:"刷新文件详情"}).click();
  await detail.getByRole("heading", {name:"内容不一致"}).waitFor();
  await detail.getByText(/自行移开占位文件/).waitFor();
});

test("managed files discard old task responses and submit only the displayed task", async (t) => {
  let resolveA;
  const calls=[];
  const page=await consolePage(t,{handle(request){
    const url=new URL(request.url());
    if(url.pathname==="/api/v1/media-files"){
      const task=url.searchParams.get("task_id");
      if(task==="a")return new Promise((resolve)=>{resolveA=resolve;});
      return {json:{items:[managedFile(task==="b"?"Series":"Initial",{task_id:task||"a"})],next:null}};
    }
    if(url.pathname.endsWith("/repair")){calls.push({path:url.pathname,body:request.postDataJSON()});return{json:{status:"started"}};}
  }});
  await page.getByRole("button",{name:"托管文件",exact:true}).click();
  const pendingA=page.waitForRequest((r)=>r.url().includes("media-files?")&&r.url().includes("task_id=a"));
  await page.getByLabel("文件所属任务").selectOption("a");
  await pendingA;
  await page.getByLabel("文件所属任务").selectOption("b");
  await page.getByLabel("选择 Series.mkv",{exact:true}).check();
  resolveA({json:{items:[managedFile("OldMovie")],next:null}});
  await page.getByRole("button",{name:"重试选中",exact:true}).click();
  await page.getByRole("status").filter({hasText:"已提交"}).waitFor();
  assert.equal(calls[0].path,"/api/v1/sync-tasks/b/repair");
  assert.deepEqual(calls[0].body.files,[{id:"Series",row_version:"9007199254740993"}]);
  assert.equal(await page.getByText("OldMovie.mkv",{exact:true}).count(),0);
});

test("full scans require a deliberately selected directory and have no full cron", async (t) => {
  const calls=[];
  const page=await consolePage(t,{review(path,body){calls.push({path,body});return {json:{status:"started"}};},handle(req){
    const u=new URL(req.url());
    if(u.pathname==="/api/v1/accounts/acct/directories")return {json:{current:{id:"1234567890123456789",name:"Movies",path:"/Movies"},breadcrumbs:[{id:"0",name:"根",path:"/"},{id:"1234567890123456789",name:"Movies",path:"/Movies"}],directories:[],next_offset:null}};
  }});
  await page.getByRole("button",{name:"同步任务",exact:true}).click();await page.getByRole("button",{name:/电影/}).click();
  assert.equal(await page.getByRole("button",{name:"扫描所选目录",exact:true}).isDisabled(),true);
  assert.equal(await page.getByLabel("全量 · 常用计划",{exact:true}).count(),0);
  await page.getByRole("button",{name:"选择扫描目录",exact:true}).click();
  await page.getByRole("button",{name:"使用此扫描目录",exact:true}).click();
  assert.equal(await page.getByLabel("扫描目录（相对任务根）",{exact:true}).inputValue(),"/");
  await page.getByRole("button",{name:"扫描所选目录",exact:true}).click();
  await page.getByRole("status").filter({hasText:"指定目录扫描已受理"}).waitFor();
  assert.deepEqual(calls,[{path:"/api/v1/sync-tasks/a/run",body:{mode:"FULL",directory:"/"}}]);
});

test("event authorization displays a new QR and never asks for a chat Cookie",async(t)=>{
  const acct=account("acct","115 账号");acct.events={configured:false,enabled:false,pending:0,needs_review:0};
  let qr=0;
  const page=await consolePage(t,{extra:{"/api/v1/accounts":[acct]},handle(req){
    const u=new URL(req.url());
    if(u.pathname==="/api/v1/accounts/acct/events/qr")return {json:{session_id:"session-"+(++qr),qrcode:"https://115.com/qr/"+qr,expires_in:240}};
    if(u.pathname.startsWith("/api/v1/accounts/acct/events/qr/"))return {json:{status:"waiting"}};
  }});
  await page.getByRole("button",{name:"网盘账号",exact:true}).click();
  await page.getByRole("button",{name:/115 账号.*ACTIVE/}).click();
  await page.getByRole("button",{name:"扫码授权事件同步",exact:true}).click();
  await page.getByLabel("115 事件授权二维码",{exact:true}).waitFor();
  await page.getByRole("button",{name:"扫码授权事件同步",exact:true}).click();
  await page.getByLabel("115 事件授权二维码",{exact:true}).waitFor();assert.equal(qr,2);
});

test("event metrics preserve large counters and refresh queue age on account and task views", async(t)=>{
  const metrics={pending:3,needs_review:1,oldest_pending_at:"2026-12-03T03:57:00Z",batches:"4",directory_requests:"9007199254740993",merged_reconciliations:"125",quiet_seconds:15,max_wait_seconds:120,batch_max_hints:64};
  const acct=account("acct","主账号");
  acct.events={configured:true,enabled:true,pending:3,needs_review:1,metrics};
  let taskReads=0;
  const page=await consolePage(t,{clock:true,extra:{"/api/v1/accounts":[acct]},handle(req){
    if(new URL(req.url()).pathname==="/api/v1/sync-tasks/a/events") {
      taskReads++;
      return {json:{items:[],metrics:taskReads===1?metrics:{...metrics,pending:0,oldest_pending_at:null,batches:"5",directory_requests:"9007199254740994",merged_reconciliations:"127"}}};
    }
  }});
  await page.getByRole("button",{name:"网盘账号",exact:true}).click();
  await page.getByRole("button",{name:/主账号.*ACTIVE/}).click();
  const accountStats=page.getByRole("region",{name:"事件请求统计",exact:true});
  await accountStats.getByText("9007199254740993",{exact:true}).waitFor();
  await accountStats.getByText("3 分钟",{exact:true}).waitFor();
  assert.match(await accountStats.textContent(),/最长聚合等待 120 秒/);
  await page.getByRole("button",{name:"同步任务",exact:true}).click();
  await page.getByRole("button",{name:/电影/}).click();
  const taskStats=page.getByRole("region",{name:"事件处理队列",exact:true}).getByRole("region",{name:"事件请求统计",exact:true});
  await taskStats.getByText("9007199254740993",{exact:true}).waitFor();
  const refreshed=page.waitForResponse(r=>new URL(r.url()).pathname==="/api/v1/sync-tasks/a/events");
  await page.clock.runFor(10001);await refreshed;
  await taskStats.getByText("9007199254740994",{exact:true}).waitFor();
  await taskStats.getByText("127",{exact:true}).waitFor();
  await taskStats.getByText("无积压",{exact:true}).waitFor();
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),true);
});
