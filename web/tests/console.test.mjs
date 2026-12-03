import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { chromium } from "playwright-core";

async function consolePage(t, { runs = [], pending = [], review, extra = {} } = {}) {
  const browser = await chromium.launch({ channel: process.env.PLAYWRIGHT_CHANNEL });
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  page.setDefaultTimeout(5000);
  const tasks = [
    { id: "a", name: "电影" },
    { id: "b", name: "剧集" },
  ];
  const data = {
    "/healthz": { status: "ok" },
    "/api/v1/accounts": [],
    "/api/v1/media-servers": [],
    "/api/v1/sync-tasks": tasks,
    "/api/v1/sync-runs": runs,
    "/api/v1/pending-deletes": pending,
    ...extra,
  };
  const files = {
    "/": ["index.html", "text/html"],
    "/assets/app.js": ["assets/app.js", "text/javascript"],
    "/assets/app.css": ["assets/app.css", "text/css"],
  };
  await page.route("**/*", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (files[path]) {
      const [file, contentType] = files[path];
      await route.fulfill({
        body: await readFile(new URL("../dist/" + file, import.meta.url)),
        contentType,
      });
    } else if (["POST", "PUT", "PATCH"].includes(route.request().method()) && review) {
      await route.fulfill(review(path, route.request().postDataJSON()));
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
      state = { ...state, config: body, state: {...state.state, status: "WAITING", message: "等待播放空闲、后台配额或冷却结束", checked: 7, warmed: 2, skipped: 5} };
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
