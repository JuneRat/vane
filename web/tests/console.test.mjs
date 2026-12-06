import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { test } from "node:test";
import { chromium } from "playwright-core";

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
  sync_options: { exclude_dirs: [], exclude_files: [], min_video_bytes: 10485760, download_nfo: true, download_subtitles: true, download_images: true },
  ...fields,
});

test("sync preview uses unsaved filters and exact byte strings without saving the task", async (t) => {
  const previews = [], writes = [];
  const page = await consolePage(t, { handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/previews/sync-filter") {
      const body = req.postDataJSON(); previews.push(body);
      return {json:{included:false,category:body.sample.kind === "file" ? "VIDEO" : null,decision:{reason:"excluded_directory",pattern:"Extras",component:"Extras"}}};
    }
    if (["POST", "PUT", "PATCH", "DELETE"].includes(req.method())) writes.push(path);
  }});
  await go(page, "tasks/a/settings");
  await page.getByText("高级设置 · 同步过滤、元数据与删除保护", {exact:true}).click();
  await page.getByLabel("排除目录名（每行一条）", {exact:true}).fill(" Extras ");
  await page.getByLabel("最小视频体积（MiB）", {exact:true}).fill("2.5");
  await page.getByLabel("连续缺失扫描次数", {exact:true}).fill("");
  await page.getByLabel("样例目录（相对任务根）", {exact:true}).fill("Movie/Extras");
  await page.getByLabel("样例大小（字节）", {exact:true}).fill("18446744073709551615");
  await page.getByLabel("样例文件名", {exact:true}).press("Enter");
  await page.getByRole("button", {name:"试跑同步过滤",exact:true}).click();
  await page.getByRole("status").filter({hasText:"目录「Extras」命中排除规则「Extras」"}).waitFor();
  assert.deepEqual(previews[0].sync_options.exclude_dirs, ["Extras"]);
  assert.equal(previews[0].sync_options.min_video_bytes, 2621440);
  assert.equal(previews[0].sample.size_bytes, "18446744073709551615");
  await page.getByLabel("排除目录名（每行一条）", {exact:true}).fill("Extras\nTrailers");
  assert.equal(await page.getByRole("status").filter({hasText:"命中排除规则"}).count(), 0);
  await page.getByLabel("样例大小（字节）", {exact:true}).fill("18446744073709551616");
  assert.equal(await page.getByRole("status").filter({hasText:"命中排除规则"}).count(), 0);
  await page.getByRole("button", {name:"试跑同步过滤",exact:true}).click();
  await page.getByRole("alert").filter({hasText:"样例大小须为"}).waitFor();
  assert.equal(previews.length, 1, "invalid byte size is rejected before sending");
  await page.getByLabel("样例类型", {exact:true}).selectOption("directory");
  await page.getByRole("button", {name:"试跑同步过滤",exact:true}).click();
  await page.getByRole("status").filter({hasText:"命中排除规则"}).waitFor();
  assert.deepEqual(previews[1].sample, {kind:"directory",path:"Movie/Extras"});
  assert.deepEqual(writes, []);
});

test("playback preview submits draft order and clears results after edits and late responses", async (t) => {
  const previews = [], writes = [];
  let release;
  const page = await consolePage(t, { async handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/previews/playback-rules") {
      previews.push(req.postDataJSON());
      if (previews.length === 1) await new Promise((resolve) => { release = resolve; });
      if (previews.length === 3) return {status:400,json:{error:{message:"来源 IP 无效"}}};
      return {json:previews.length === 2 ? {action:"redirect",matched_rule_index:null} : {action:"origin",matched_rule_index:0}};
    }
    if (["POST", "PUT", "PATCH", "DELETE"].includes(req.method())) writes.push(path);
  }});
  t.after(() => release?.());
  await go(page, "settings");
  await page.getByRole("button", {name:"添加播放规则",exact:true}).click();
  await page.getByLabel("规则 1 播放方式", {exact:true}).selectOption("origin");
  await page.getByLabel("规则 1 客户端名称（每行一项）", {exact:true}).fill(" Infuse \nother");
  await page.getByLabel("模拟媒体用户 ID", {exact:true}).fill("9007199254740993");
  await page.getByLabel("模拟客户端名称", {exact:true}).fill("Infuse");
  const first = page.waitForRequest((req) => req.url().endsWith("/previews/playback-rules"));
  await page.getByRole("button", {name:"试跑播放规则",exact:true}).click();
  await first;
  assert.equal(await page.getByRole("button", {name:"试跑播放规则",exact:true}).isDisabled(), true);
  await page.getByLabel("模拟客户端名称", {exact:true}).fill("edited");
  release();
  await page.getByRole("button", {name:"试跑播放规则",exact:true}).click();
  await page.getByRole("status").filter({hasText:"未命中任何规则，使用默认直链"}).waitFor();
  assert.equal(await page.getByRole("status").filter({hasText:"首条命中规则"}).count(), 0);
  assert.deepEqual(previews[0].rules[0].clients, ["Infuse", "other"]);
  assert.equal(previews[0].sample.user_id, "9007199254740993");
  assert.equal(previews[0].sample.source_ip, null);
  await page.getByLabel("模拟来源 IP", {exact:true}).fill("bad");
  await page.getByRole("button", {name:"试跑播放规则",exact:true}).click();
  await page.getByRole("alert").filter({hasText:"来源 IP 无效"}).waitFor();
  await page.getByLabel("模拟来源 IP", {exact:true}).fill("2001:db8::1");
  await page.getByRole("button", {name:"添加播放规则",exact:true}).click();
  await page.getByLabel("规则 2 UA 子串（每行一项）", {exact:true}).fill("legacy");
  await page.getByRole("button", {name:"上移规则 2",exact:true}).click();
  await page.getByRole("button", {name:"试跑播放规则",exact:true}).click();
  await page.getByRole("status").filter({hasText:"首条命中规则 1"}).waitFor();
  assert.deepEqual(previews[3].rules[0].user_agents, ["legacy"]);
  await page.getByRole("button", {name:"移除规则 1",exact:true}).click();
  assert.equal(await page.getByRole("status").filter({hasText:"首条命中规则"}).count(), 0);
  assert.deepEqual(writes, []);
});

test("rule previews fit mobile and desktop themes with long explanations", async (t) => {
  const page = await consolePage(t, { extra:{"/api/v1/settings/policies":policySettings({playback_rules:{source:"startup",version:null,value:[{action:"origin",clients:[],user_agents:[],user_ids:[],source_cidrs:[]}]}})}, handle(req) {
    if (req.url().endsWith("/previews/sync-filter")) return {json:{included:false,category:"VIDEO",decision:{reason:"excluded_file",pattern:"长".repeat(128)}}};
    if (req.url().endsWith("/previews/playback-rules")) return {json:{action:"origin",matched_rule_index:0}};
  }});
  await mkdir(new URL("../../target/web-preview-review/",import.meta.url),{recursive:true});
  for (const route of ["tasks/a/settings", "settings"]) {
    await go(page, route);
    if (route.startsWith("tasks/")) await page.getByText("高级设置 · 同步过滤、元数据与删除保护", {exact:true}).click();
    const title = route.startsWith("tasks/") ? "试跑同步过滤" : "试跑播放规则";
    await page.getByRole("button", {name:title,exact:true}).click();
    await page.getByRole("status").filter({hasText:route.startsWith("tasks/") ? "命中排除规则" : "首条命中规则"}).waitFor();
    for (const width of [390, 1440]) {
      await page.setViewportSize({width,height:900});
      for (const theme of ["light","dark"]) {
        if (width===390) await page.getByRole("button",{name:"打开导航",exact:true}).click();
        await page.getByLabel("外观",{exact:true}).selectOption(theme);
        if (width===390) await page.getByRole("button",{name:"打开导航",exact:true}).click();
        assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
        await page.evaluate(() => window.scrollTo(0, 0));
        await page.screenshot({path:new URL(`../../target/web-preview-review/${route.startsWith("tasks/") ? "sync" : "playback"}-${width}-${theme}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
      }
    }
  }
});

test("task filters and automatic prewarm round trip independently", async (t) => {
  const current = task("a", "电影"), warm = prewarm();
  let saved;
  const page = await consolePage(t, { handle(req) {
    if (req.method() === "PATCH") { saved = req.postDataJSON(); Object.assign(current, saved); return { json: current }; }
    if (req.method() === "PUT" && req.url().endsWith("/prewarm")) { warm.config = req.postDataJSON(); return { json: warm }; }
  }});
  await go(page, "tasks/a/settings");
  await page.getByText("高级设置 · 同步过滤、元数据与删除保护", { exact: true }).click();
  await page.getByLabel("排除目录名（每行一条）", { exact: true }).fill("@eaDir\nExtras\n花絮");
  await page.getByLabel("排除文件名（每行一条）", { exact: true }).fill("*预告片*");
  await page.getByLabel("最小视频体积（MiB）", { exact: true }).fill("2.5");
  await page.getByLabel("下载网盘 NFO", { exact: true }).uncheck();
  await page.getByRole("button", { name: "保存任务", exact: true }).click();
  await page.getByRole("status").filter({ hasText: "任务已保存" }).waitFor();
  assert.deepEqual(saved.sync_options.exclude_dirs, ["@eaDir", "Extras", "花絮"]);
  assert.equal(saved.sync_options.min_video_bytes, 2621440);
  assert.equal(saved.sync_options.download_nfo, false);
  await go(page, "tasks/a/media");
  await page.getByLabel("新入库视频自动预热（事件、增量和路径触发）").check();
  await page.getByRole("button", { name: "保存预热设置" }).click();
  await page.getByRole("status").filter({ hasText: "预热设置已保存" }).waitFor();
  assert.equal(warm.config.auto_new, true);
  assert.equal(warm.config.enabled, false);
});

test("review hints prefill a live directory and batch only reviewed selection", async (t) => {
  const writes = [], queue = { items: [{id:"j",file_id:"9223372036854775800",name:"新剧",parent_id:"9",pending:false,needs_review:true},{id:"p",file_id:"2",name:"处理中",parent_id:"9",pending:true,needs_review:true}] };
  const page = await consolePage(t, { extra: { "/api/v1/sync-tasks/a/events": queue }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path.endsWith("/j/directory")) return { json: { directory: "Renamed/Season 1" } };
    if (path.endsWith("/events/batch")) { writes.push(req.postDataJSON()); queue.items=[]; return { json: { changed:1,skipped:0 } }; }
  }});
  await go(page, "tasks/a/sync");
  await page.getByRole("button", { name: "转到手动扫描父目录" }).first().click();
  await page.getByRole("status").filter({ hasText: "已填入父目录" }).waitFor();
  assert.equal(await page.getByLabel("扫描目录（相对任务根）").inputValue(), "Renamed/Season 1");
  await page.getByRole("button", { name: "选择全部待核对" }).click();
  await page.getByRole("button", { name: "批量重试（1）" }).click();
  await page.getByRole("status").filter({ hasText: "已批量重新核对" }).waitFor();
  assert.deepEqual(writes, [{ids:["j"],action:"retry"}]);
});
const account = (id, name) => ({
  id,
  name,
  status: "ACTIVE",
  ip_scope: "GLOBAL",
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
    window_snapshot: null,
    refresh_cooldown_until: null,
    sync_cooldown_until: null,
    playback_cooldown_until: null,
  },
});
const prewarm = () => ({
  automatic_pending: 0,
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
});

const offlineTask = (n, name, fields = {}) => ({
  info_hash: n.toString(16).padStart(40, "0"), name, status: "DOWNLOADING", percent_done: 14.16,
  size_bytes: "9007199254740993", file_id: "9007199254740995", wp_path_id: "9007199254740997",
  added_at: null, updated_at: "2026-12-05T01:00:00Z", ...fields,
});
const offlinePage = (tasks, page = 1, fields = {}) => ({
  page, page_count: "2", count: "31", next_page: page === 1 ? "2" : null,
  tasks, updated_at: "2026-12-05T01:00:00Z", error: null, ...fields,
});

const policySettings = (fields = {}) => ({
  revision: "9007199254740993",
  notifications: {source:"startup",version:null,value:{enabled:false,format:"webhook",url_configured:false,recipient_configured:false}},
  playback_rules: {source:"startup",version:null,value:[]},
  direct_link_rewrites: {source:"startup",version:null,value:[]},
  retention: {source:"startup",version:null,value:{days:0,count:0}},
  effect: {core_applied:true,core_revision:"9007199254740993",proxies:[]},
  ...fields,
});

test("cloud download batches choose a directory, prevent double submit and retry only failed links", async (t) => {
  let reads = 0;
  const writes = [];
  const root = { id: "0", name: "根目录", path: "/" }, destination = { id: "9007199254740997", name: "电影", path: "/电影" };
  const page = await consolePage(t, { extra: { "/api/v1/accounts": [account("acct", "115 账号")] }, async handle(req) {
    const path = new URL(req.url()).pathname;
    if (path.endsWith("/directories")) {
      const nested = new URL(req.url()).searchParams.get("parent_id") !== "0";
      return { json: { current: nested ? destination : root, breadcrumbs: nested ? [root, destination] : [root], directories: nested ? [] : [destination], next_offset: null } };
    }
    if (path.endsWith("/offline-tasks")) {
      if (req.method() === "GET") { reads++; return { json: offlinePage([offlineTask(1,"测试电影")]) }; }
      writes.push(req.postDataJSON());
      await new Promise((resolve) => setTimeout(resolve, 80));
      return { json: { results: writes.length === 1 ? [
        { index: 0, success: true, code: 0, message: "已添加", info_hash: offlineTask(1).info_hash },
        { index: 1, success: false, code: 1000012, message: "115 云下载配额已用完", info_hash: null },
      ] : [{ index: 0, success: true, code: 0, message: "已添加", info_hash: offlineTask(2).info_hash }] } };
    }
  }});
  await go(page,"accounts/acct/overview");
  assert.equal(reads,0,"other account sections do not fetch cloud tasks");
  await page.getByRole("tab",{name:"云下载",exact:true}).click();
  await page.getByText("测试电影",{exact:true}).waitFor();
  await page.getByRole("button",{name:"选择保存目录"}).click();
  await page.getByRole("button",{name:"打开 电影",exact:true}).click();
  await page.getByRole("button",{name:"选择当前目录"}).click();
  await page.getByText("保存目录：/电影",{exact:false}).waitFor();
  const draft=page.getByLabel("下载链接（每行一条）",{exact:true});
  await draft.fill("https://example.com/a?signature=PRIVATE\nhttps://example.com/b");
  const submit=page.getByRole("button",{name:"添加任务（2）",exact:true});
  await submit.evaluate((el)=>{el.click();el.click();});
  await page.getByRole("status").filter({hasText:"已添加 1 项，失败 1 项"}).waitFor();
  assert.equal(writes.length,1);
  assert.deepEqual(writes[0],{urls:["https://example.com/a?signature=PRIVATE","https://example.com/b"],wp_path_id:"9007199254740997"});
  assert.equal(await submit.isDisabled(),true);
  assert.equal(await draft.inputValue(),"https://example.com/a?signature=PRIVATE\nhttps://example.com/b");
  await page.getByText("第 2 条：115 云下载配额已用完（错误码 1000012）",{exact:true}).waitFor();
  await page.getByRole("button",{name:"仅保留失败链接"}).click();
  assert.equal(await draft.inputValue(),"https://example.com/b");
  await page.getByRole("button",{name:"添加任务（1）",exact:true}).click();
  await page.getByRole("status").filter({hasText:"已添加 1 项，失败 0 项"}).waitFor();
  assert.equal(writes.length,2);
  assert.deepEqual(writes[1].urls,["https://example.com/b"]);
  assert.equal(await draft.inputValue(),"");
  for (const width of [390,1440]) {
    await page.setViewportSize({width,height:900});
    for (const theme of ["light","dark"]) {
      if (width===390) await page.getByRole("button",{name:"打开导航"}).click();
      await page.getByLabel("外观",{exact:true}).selectOption(theme);
      if (width===390) await page.getByRole("button",{name:"打开导航"}).click();
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
      await page.screenshot({path:new URL(`../../target/web-offline-review/tasks-${width}-${theme}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
    }
  }
});

test("cloud task paging, polling and confirmed deletion preserve failed selections", async (t) => {
  let first=[offlineTask(1,"测试甲"),offlineTask(2,"测试乙",{status:"FAILED",percent_done:0})], reads=0;
  const writes=[];
  const page=await consolePage(t,{clock:true,extra:{"/api/v1/accounts":[account("acct","115 账号")]},handle(req){
    const path=new URL(req.url()).pathname;
    if (path.endsWith("/offline-tasks") && req.method()==="GET") { reads++; return {json:offlinePage(new URL(req.url()).searchParams.get("page")==="2"?[offlineTask(3,"第二页")]:first,Number(new URL(req.url()).searchParams.get("page")))}; }
    if (path.includes("/offline-tasks/") && req.method()!=="GET") {
      writes.push([req.method(),path,req.postDataJSON()]);
      if (req.method()==="DELETE") {
        if (path.endsWith(offlineTask(2).info_hash)) return {status:502,json:{error:{code:"offline_outcome_unknown",message:"115 返回结果不确定，请刷新任务列表核对后再操作"}}};
        first=first.filter((t)=>!path.endsWith(t.info_hash));
      } else first=[];
      return {status:204};
    }
  }});
  await go(page,"accounts/acct/offline");
  await page.getByText("测试甲",{exact:true}).waitFor();
  await page.getByLabel("选择 测试甲",{exact:true}).check();
  await page.getByRole("button",{name:"下一页任务"}).click();
  await page.getByText("第二页",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"删除选中（0）"}).isDisabled(),true);
  await page.getByRole("button",{name:"上一页任务"}).click();
  await page.getByText("测试甲",{exact:true}).waitFor();
  const auto=page.getByLabel("每 15 秒自动刷新",{exact:true});
  await auto.uncheck();
  const count=reads; await page.clock.runFor(30001); assert.equal(reads,count);
  await auto.check();
  await page.getByLabel("自动刷新", { exact: true }).selectOption("0");
  await page.clock.runFor(30001);
  assert.equal(reads, count, "global off also stops cloud task polling");
  await page.getByLabel("自动刷新", { exact: true }).selectOption("10");
  const refreshed=page.waitForResponse((r)=>new URL(r.url()).pathname.endsWith("/offline-tasks") && r.request().method()==="GET");
  await page.clock.runFor(15001); await refreshed; assert.equal(reads,count+1);
  await page.getByLabel("选择本页全部任务",{exact:true}).check();
  await page.getByRole("button",{name:"删除选中（2）"}).click();
  await page.getByRole("dialog").getByText("删除账号「115 账号」的 2 项云下载任务记录？",{exact:false}).waitFor();
  assert.equal(writes.length,0);
  await page.getByRole("dialog").getByRole("button",{name:"取消",exact:true}).click();
  assert.equal(writes.length,0);
  await page.getByRole("button",{name:"删除选中（2）"}).click();
  await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
  await page.getByRole("status").filter({hasText:"已删除 1 项任务记录，1 项未确认删除"}).waitFor();
  assert.equal(await page.getByLabel("选择 测试乙",{exact:true}).isChecked(),true);
  assert.equal(writes.length,2);
  await page.getByRole("button",{name:"清理已完成",exact:true}).click();
  await page.getByRole("dialog").getByText("包含其他页",{exact:false}).waitFor();
  await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
  await page.getByRole("status").filter({hasText:"已清理已完成任务记录"}).waitFor();
  assert.deepEqual(writes[2],["POST","/api/v1/accounts/acct/offline-tasks/clear",{scope:"COMPLETED"}]);
  await page.getByRole("button",{name:"清理失败",exact:true}).click();
  await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
  await page.getByRole("status").filter({hasText:"已清理失败任务记录"}).waitFor();
  assert.deepEqual(writes[3][2],{scope:"FAILED"});
});

test("cloud download uncertain submissions and stale snapshots require review before further actions",async(t)=>{
  let stale=true, writes=0, known=true;
  const current=account("acct","115 账号");
  const page=await consolePage(t,{extra:{"/api/v1/accounts":[current]},handle(req){
    if (new URL(req.url()).pathname.endsWith("/offline-tasks")) {
      if(req.method()==="GET") return {json:offlinePage([offlineTask(1,"旧任务")],1,{error:stale?"115 云下载任务暂时无法更新":null})};
      writes++;
      if (known) return {status:429,json:{error:{code:"upstream_quota",message:"网盘限流，已进入同步冷却"}}};
      return {status:502,json:{error:{code:"offline_outcome_unknown",message:"115 返回结果不确定，请刷新任务列表核对后再操作"}}};
    }
  }});
  await go(page,"accounts/acct/offline");
  await page.getByText("旧任务",{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"清理失败",exact:true}).isDisabled(),true);
  assert.equal(await page.getByLabel("选择 旧任务",{exact:true}).isDisabled(),true);
  stale=false;
  await page.getByRole("button",{name:"刷新任务列表"}).click();
  await page.getByRole("button",{name:"清理失败",exact:true}).waitFor();
  const draft=page.getByLabel("下载链接（每行一条）",{exact:true});
  await draft.fill("https://example.com/test");
  await page.getByRole("button",{name:"添加任务（1）",exact:true}).click();
  await page.getByRole("alert").filter({hasText:"网盘限流"}).waitFor();
  assert.equal(await page.getByRole("button",{name:"添加任务（1）",exact:true}).isEnabled(),true);
  known=false;
  await page.getByRole("button",{name:"添加任务（1）",exact:true}).click();
  await page.getByRole("alert").filter({hasText:"结果不确定"}).waitFor();
  assert.equal(writes,2);
  assert.equal(await page.getByRole("button",{name:"添加任务（1）",exact:true}).isDisabled(),true);
  assert.equal(await draft.inputValue(),"https://example.com/test");
  await page.getByRole("button", { name: "刷新任务列表" }).click();
  assert.equal(await page.getByRole("button", { name: "添加任务（1）", exact: true }).isDisabled(), true);
  await page.getByRole("button", { name: "确认未重复，允许重新提交" }).click();
  assert.equal(await page.getByRole("button", { name: "添加任务（1）", exact: true }).isEnabled(), true);
  await page.getByRole("button", { name: "添加任务（1）", exact: true }).click();
  await page.getByRole("alert").filter({ hasText: "结果不确定" }).waitFor();
  assert.equal(writes, 3, "the identical batch can be retried after explicit review");
  await go(page,"accounts"); current.status="DISABLED";
  await go(page,"accounts/acct/offline");
  await page.getByRole("alert").filter({hasText:"账号不可用"}).waitFor();
  assert.equal(await draft.isDisabled(),true);
  assert.equal(await page.getByRole("button",{name:"刷新任务列表"}).isDisabled(),true);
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
  missing_scans: 0,
  delete_protected: false,
  can_retry: true,
  can_rebuild_strm: true,
  ...fields,
});

async function consolePage(
  t,
  { runs = [], pending = [], review, handle, extra = {}, clock = false, beforeLogin, readyHeading = "近期运行", sessionHandle, autoLogin = true } = {},
) {
  const browser = await chromium.launch({
    channel: process.env.PLAYWRIGHT_CHANNEL,
  });
  const context = await browser.newContext({ viewport: { width: 390, height: 844 } });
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
    await page.clock.install({ time: new Date("2026-12-03T04:00:00Z") });
  const tasks = [task("a", "电影"), task("b", "剧集")];
  const data = {
    "/healthz": { status: "ok", database: "ok", version: "0.3.0" },
    "/api/v1/accounts": [],
    "/api/v1/settings/115": { app_id: "100197369", source: "database" },
    "/api/v1/settings/policies": policySettings(),
    "/api/v1/media-servers": [],
    "/api/v1/sync-tasks": tasks,
    "/api/v1/sync-runs": runs,
    "/api/v1/pending-deletes": pending,
    "/api/v1/nodes": [],
    "/api/v1/playback-stats": { items: [] },
    "/api/v1/sync-tasks/a/servers": [],
    "/api/v1/sync-tasks/a/prewarm": prewarm(),
    "/api/v1/sync-tasks/a/events": { items: [] },
    ...extra,
  };
  data["/api/v1/overview"] = {
    health: data["/healthz"],
    counts: {
      accounts_total: "1",
      accounts_reauth_required: "0",
      accounts_expiring_soon: "0",
      servers_total: "0",
      tasks_total: "2",
      active_runs: "0",
      pending_deletes: "0",
      conflict_files: "0",
    },
    alerts: [],
    recent_runs: runs,
  };
  const files = {
    "/": ["index.html", "text/html"],
    "/assets/app.js": ["assets/app.js", "text/javascript"],
    "/assets/app.css": ["assets/app.css", "text/css"],
  };
  const session = { active: false, serial: 0, csrf: "", cookie: "", expires_at: "2099-12-03T16:00:00Z" };
  await page.context().route("**/*", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/v1/session") {
      const req = route.request();
      const override = await sessionHandle?.(req, session);
      if (override) { await route.fulfill(override); return; }
      if (req.method() === "POST" && req.headers().authorization === "Bearer test" && req.headers()["x-vane-client"] === "browser") {
        session.active = true;
        session.serial++;
        session.cookie = session.serial.toString(16).padStart(64, "0");
        session.csrf = (session.serial + 100).toString(16).padStart(64, "0");
        await route.fulfill({ json: { csrf_token: session.csrf, expires_at: session.expires_at }, headers: { "set-cookie": `vane_admin_session=${session.cookie}; Path=/api/v1; HttpOnly; SameSite=Strict` } });
        return;
      }
      const cookies = (await req.allHeaders()).cookie || "";
      const matchesCookie = cookies.split(";").some((pair) => pair.trim() === `vane_admin_session=${session.cookie}`);
      if (session.active && matchesCookie && req.method() === "GET") {
        await route.fulfill({ json: { csrf_token: session.csrf, expires_at: session.expires_at } });
        return;
      }
      if (req.method() === "DELETE" && (!session.active || req.headers()["x-vane-csrf"] === session.csrf)) {
        session.active = false;
        await route.fulfill({ status: 204, headers: { "set-cookie": "vane_admin_session=; Path=/api/v1; HttpOnly; SameSite=Strict; Max-Age=0" } });
        return;
      }
      await route.fulfill({ status: 401, json: { error: { code: "unauthorized", message: "session expired" } }, headers: { "set-cookie": "vane_admin_session=; Path=/api/v1; HttpOnly; SameSite=Strict; Max-Age=0" } });
      return;
    }
    if (handle) {
      const response = await handle(route.request());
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
    } else if (
      ["POST", "PUT", "PATCH", "DELETE"].includes(route.request().method()) &&
      review
    ) {
      await route.fulfill(
        review(path, route.request().postDataJSON(), route.request().method()),
      );
    } else if (path in data) {
      await route.fulfill({ json: data[path] });
    } else if (/^\/api\/v1\/accounts\/[^/]+\/offline-quota$/.test(path)) {
      await route.fulfill({ json: { quota: null, updated_at: null, error: null } });
    } else {
      const match = path.match(
        /^\/api\/v1\/(accounts|media-servers|sync-tasks|sync-runs)\/([^/]+)$/,
      );
      const entity =
        match &&
        data["/api/v1/" + match[1]]?.find((item) => item.id === match[2]);
      if (entity) {
        await route.fulfill({ json: entity });
        return;
      }
      await route.fulfill({
        status: 404,
        json: { error: { message: "not found" } },
      });
    }
  });
  await page.goto("http://vane.test/");
  await beforeLogin?.(page);
  if (!autoLogin) return page;
  await page.getByLabel("管理员令牌").fill("test");
  await page.getByRole("button", { name: "进入控制面" }).click();
  await page.getByRole("heading", { name: readyHeading, exact: true }).waitFor();
  return page;
}

test("playback counters preserve large integers and scope totals to a task or server", async (t) => {
  const server={id:"s",name:"媒体",server_kind:"EMBY",upstream_url:"http://emby:8096",route_host:"media.test",listen_port:null,path_prefix_map:[],enabled:true};
  const items=[
    {node_id:"edge-a",server_id:"s",task_id:"a",redirects:"9007199254740993",origins:"0",transcodes:"0"},
    {node_id:"edge-b",server_id:"s",task_id:"a",redirects:"1",origins:"0",transcodes:"0"},
    {node_id:"edge-a",server_id:"s",task_id:null,redirects:"0",origins:"0",transcodes:"10"},
    {node_id:"edge-c",server_id:"other",task_id:"b",redirects:"99",origins:"0",transcodes:"0"},
  ];
  const page=await consolePage(t,{extra:{"/api/v1/playback-stats":{items},"/api/v1/media-servers":[server]}});
  await page.getByText("9007199254741093 · 100%",{exact:true}).waitFor();
  await page.getByText("edge-a · 媒体 · 任务 电影 · 302 9007199254740993 / 回源 0 / 转码 0",{exact:true}).waitFor();
  await go(page,"tasks/a/media");
  await page.getByText("9007199254740994 · 100%",{exact:true}).waitFor();
  assert.equal(await page.getByText("任务 未知",{exact:false}).count(),0);
  assert.equal(await page.getByText("edge-c ·",{exact:false}).count(),0);
  await go(page,"servers/s");
  await page.getByText("edge-a · 媒体 · 任务 未知 · 302 0 / 回源 0 / 转码 10",{exact:true}).waitFor();
  assert.equal(await page.getByText("edge-c ·",{exact:false}).count(),0);
});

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
  let state = {
    config: {
      enabled: false,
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
  };
  const calls = [];
  const page = await consolePage(t, {
    extra: { [endpoint]: state, "/api/v1/sync-tasks/a/servers": [] },
    review(path, body) {
      calls.push({ path, body });
      Object.assign(state, {
        config: body,
        state: {
          ...state.state,
          status: "WAITING",
          message: "等待播放空闲、后台配额或冷却结束",
          checked: 7,
          warmed: 2,
          skipped: 5,
        },
      });
      return { json: state };
    },
  });
  await go(page, "tasks");
  await go(page, "tasks/a/media");
  const region = page.getByRole("region", { name: "MediaInfo 预热" });
  await region.getByText("媒体文件写入注意事项", { exact: true }).click();
  await region.getByText(/NFO Saver 后/).waitFor();
  assert.equal(await region.getByLabel("启用定时预热").isChecked(), false);
  await region.getByLabel("启用定时预热").check();
  await region.getByLabel("探测间隔（秒）").fill("30");
  await region.getByLabel("每轮最多检查条目").fill("50");
  await region.getByRole("button", { name: "保存预热设置" }).click();
  await region.getByText(/已检查 7/).waitFor();
  assert.deepEqual(calls[0], {
    path: endpoint,
    body: {
      enabled: true,
      cron_expr: "0 0 18 * * *",
      interval_secs: 30,
      max_items: 50,
    },
  });
  await region.getByLabel("启用定时预热").uncheck();
  await region.getByRole("button", { name: "保存预热设置" }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "预热设置已保存" })
    .last()
    .waitFor();
  assert.equal(calls[1].body.enabled, false);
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
  await go(page, "approvals");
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
  await approve.click();
  assert.equal(calls.length, 0);
  assert(
    await page
      .getByRole("dialog")
      .getByRole("button", { name: "确认", exact: true })
      .isDisabled(),
  );
  await confirmDialog(page, { cancel: true });
  await approve.click();
  await confirmDialog(page, { danger: true });
  await page
    .getByRole("status")
    .filter({ hasText: "复核中止" })
    .last()
    .waitFor();
  assert.deepEqual(calls[0], {
    path: "/api/v1/pending-deletes/approve",
    body: {
      task_id: "a",
      ids: ["one", "two", "three", "four"],
      skip_remote_recheck: true,
    },
  });
  const report = await page.getByRole("status").last().innerText();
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
  await page
    .getByRole("status")
    .filter({ hasText: "已驳回 1" })
    .last()
    .waitFor();
  assert.deepEqual(calls[2], {
    path: "/api/v1/pending-deletes/reject",
    body: { task_id: "a", ids: ["new"] },
  });
});

test("media server editor preserves, updates and clears resolver host and IPv4/IPv6 CIDRs", async (t) => {
  const server = {
    id: "s",
    name: "隔离媒体",
    server_kind: "EMBY",
    upstream_url: "http://emby:8096",
    route_host: "media.test",
    listen_port: null,
    path_prefix_map: [],
    enabled: true,
    resolver_host: "emby.internal",
    resolver_allow_cidrs: ["172.20.0.10/32", "2001:db8::/64"],
  };
  const calls = [];
  const page = await consolePage(t, {
    extra: { "/api/v1/media-servers": [server] },
    review(path, body) {
      calls.push({ path, body });
      Object.assign(server, body);
      return { json: server };
    },
  });
  await go(page, "servers");
  await go(page, "servers/s");
  await page.getByText("严格隔离（可选）", { exact: true }).click();
  assert.equal(
    await page.getByLabel("内部解析 Host").inputValue(),
    "emby.internal",
  );
  assert.equal(
    await page.getByLabel("内部解析来源 CIDR").inputValue(),
    "172.20.0.10/32\n2001:db8::/64",
  );
  await page.getByLabel("内部解析 Host").fill("other.internal");
  await page
    .getByLabel("内部解析来源 CIDR")
    .fill("10.2.0.10/32, ::ffff:10.2.0.11/128\n2001:db8:1::/64");
  await Promise.all([
    page.waitForResponse((r) => r.request().method() === "PATCH"),
    page.getByRole("button", { name: "保存服务器" }).click(),
  ]);
  await page
    .getByRole("status")
    .filter({ hasText: "媒体服务器已保存" })
    .last()
    .waitFor();
  assert.equal(calls[0].path, "/api/v1/media-servers/s");
  assert.equal(calls[0].body.resolver_host, "other.internal");
  assert.deepEqual(calls[0].body.resolver_allow_cidrs, [
    "10.2.0.10/32",
    "::ffff:10.2.0.11/128",
    "2001:db8:1::/64",
  ]);
  assert.equal("api_key" in calls[0].body, false);
  await page.getByLabel("内部解析 Host").fill("");
  await page.getByLabel("内部解析来源 CIDR").fill("");
  await Promise.all([
    page.waitForResponse((r) => r.request().method() === "PATCH"),
    page.getByRole("button", { name: "保存服务器" }).click(),
  ]);
  await page
    .getByRole("status")
    .filter({ hasText: "媒体服务器已保存" })
    .last()
    .waitFor();
  assert.equal(calls[1].body.resolver_host, null);
  assert.deepEqual(calls[1].body.resolver_allow_cidrs, []);
});

test("account management saves flat limits, confirms disable/delete and respects owned tasks", async (t) => {
  const accounts = [account("acct", "主账号"), account("free", "空账号")];
  const calls = [];
  const page = await consolePage(t, {
    extra: { "/api/v1/accounts": accounts },
    review(path, body, method) {
      calls.push({ path, body, method });
      const index = accounts.findIndex((a) => path.endsWith("/" + a.id));
      if (method === "DELETE") {
        accounts.splice(index, 1);
        return { status: 204 };
      }
      const { name, status, ip_scope, ...limits } = body;
      Object.assign(
        accounts[index],
        name ? { name } : {},
        status ? { status } : {},
        ip_scope ? { ip_scope } : {},
      );
      Object.assign(accounts[index].limits, limits);
      return { json: accounts[index] };
    },
  });
  await go(page, "accounts");
  await go(page, "accounts/acct/settings");
  await page.getByText("删除账号前，请先删除其", { exact: false }).waitFor();
  assert(
    await page
      .getByRole("button", { name: "删除账号", exact: true })
      .isDisabled(),
  );
  await page.getByLabel("账号名称", { exact: true }).fill("家庭账号");
  await page.getByText("高级配额与冷却参数", { exact: true }).click();
  await page.getByLabel("每分钟取链上限").fill("90");
  await page.getByRole("button", { name: "保存设置" }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "账号设置已保存" })
    .last()
    .waitFor();
  assert.equal(calls[0].body.name, "家庭账号");
  assert.equal(calls[0].body.qpm, 90);
  assert.equal("limits" in calls[0].body, false);
  await page.getByRole("button", { name: "停用账号" }).click();
  await confirmDialog(page, { cancel: true });
  assert.equal(calls.length, 1);
  await page.getByRole("button", { name: "停用账号" }).click();
  await confirmDialog(page);
  await page.getByRole("button", { name: "启用账号" }).waitFor();
  assert.deepEqual(calls[1].body, { status: "DISABLED" });
  await page.getByRole("button", { name: "启用账号" }).click();
  await page.getByRole("button", { name: "停用账号" }).waitFor();
  assert.deepEqual(calls[2].body, { status: "ACTIVE" });
  await go(page, "accounts/free/settings");
  while (await page.getByRole("button", { name: "关闭提示", exact: true }).count()) await page.getByRole("button", { name: "关闭提示", exact: true }).first().click();
  await page.getByRole("button", { name: "删除账号", exact: true }).click();
  await confirmDialog(page);
  await page
    .getByRole("status")
    .filter({ hasText: "账号已删除" })
    .last()
    .waitFor();
  assert.equal(calls[3].path, "/api/v1/accounts/free");
  assert.equal(calls[3].method, "DELETE");
});

test("task settings round trip zero budgets, preserve drafts on refresh and require named deletion", async (t) => {
  const tasks = [task("a", "电影", { enabled: false })];
  const calls = [];
  const page = await consolePage(t, {
    clock: true,
    extra: {
      "/api/v1/accounts": [account("acct", "主账号")],
      "/api/v1/sync-tasks": tasks,
    },
    review(path, body, method) {
      calls.push({ path, body, method });
      if (method === "DELETE") {
        tasks.splice(0);
        return { status: 204 };
      }
      if (path.endsWith("/run")) return { json: { status: "started" } };
      Object.assign(tasks[0], body);
      return { json: tasks[0] };
    },
  });
  await go(page, "tasks");
  await go(page, "tasks/a/settings");
  assert.equal(
    await page.getByLabel("远端根目录 ID", { exact: true }).count(),
    0,
  );
  await page.getByLabel("任务名称").fill("我的电影");
  await page
    .getByText("高级设置 · 同步过滤、元数据与删除保护", { exact: true })
    .click();
  await page.getByLabel("连续缺失扫描次数").fill("3");
  await page.getByLabel("文件名单段上限（字节）").fill("130");
  await page.getByLabel("每个文件写入后同步到磁盘").check();
  await page.getByLabel("视频 · 数量上限").fill("0");
  await page.getByLabel("视频 · 比例规则起算数量").fill("1");
  assert.equal(
    await page
      .getByLabel("视频 · 比例规则起算数量")
      .evaluate((n) => n.validity.valid),
    false,
  );
  await page.getByLabel("视频 · 比例规则起算数量").fill("0");
  await page.getByLabel("视频 · 比例阈值（%）").fill("0");
  assert.equal(
    await page.getByLabel("全量 · 常用计划", { exact: true }).count(),
    0,
  );
  await page
    .getByLabel("增量 · 常用计划", { exact: true })
    .selectOption({ label: "每 15 分钟" });
  const refreshed = page.waitForResponse(
    (r) => new URL(r.url()).pathname === "/api/v1/sync-tasks/a",
  );
  await page.clock.runFor(10001);
  await refreshed;
  assert.equal(await page.getByLabel("任务名称").inputValue(), "我的电影");
  assert.equal(await page.getByLabel("连续缺失扫描次数").inputValue(), "3");
  assert.equal(
    await page.getByLabel("全量 Cron · UTC", { exact: true }).count(),
    0,
  );
  await page.getByRole("button", { name: "保存任务", exact: true }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "任务已保存" })
    .last()
    .waitFor();
  assert.deepEqual(calls[0].body.delete_budget.video, {
    max_count: 0,
    min_count: 0,
    percent: 0,
  });
  assert.deepEqual(calls[0].body.delete_budget.meta, {
    max_count: 200,
    min_count: 20,
    percent: 5,
  });
  assert.equal(calls[0].body.fsync_files, true);
  assert.equal(calls[0].body.soft_delete_scans, 3);
  assert.equal(calls[0].body.max_component_bytes, 130);
  assert.equal(calls[0].body.incremental_cron_expr, "0 */15 * * * *");
  assert.equal("remote_root_id" in calls[0].body, false);
  await page.getByRole("tab", { name: "同步与事件" }).click();
  await page.getByRole("button", { name: "运行增量", exact: true }).click();
  await confirmDialog(page);
  await page
    .getByRole("status")
    .filter({ hasText: "运行请求已受理" })
    .last()
    .waitFor();
  assert.deepEqual(calls[1].body, { mode: "INCREMENTAL", force: true });
  await go(page, "tasks/a/settings");
  while (await page.getByRole("button", { name: "关闭提示", exact: true }).count()) await page.getByRole("button", { name: "关闭提示", exact: true }).first().click();
  await page.getByRole("button", { name: "删除任务", exact: true }).click();
  await page
    .getByRole("dialog")
    .getByLabel("输入任务名称确认")
    .fill("错误名称");
  assert(
    await page
      .getByRole("dialog")
      .getByRole("button", { name: "确认", exact: true })
      .isDisabled(),
  );
  assert.equal(calls.length, 2);
  await confirmDialog(page, { name: "我的电影" });
  await page
    .getByRole("status")
    .filter({ hasText: "任务已删除，本地文件已保留" })
    .last()
    .waitFor();
  assert.equal(calls[2].method, "DELETE");
});

test("unused task roots remain editable and external IDs stay strings", async (t) => {
  const value = task("a", "电影", { has_records: false });
  const calls = [];
  const page = await consolePage(t, {
    extra: {
      "/api/v1/accounts": [account("acct", "主账号")],
      "/api/v1/sync-tasks": [value],
    },
    review(path, body) {
      calls.push({ path, body });
      Object.assign(value, body);
      return { json: value };
    },
  });
  await go(page, "tasks");
  await go(page, "tasks/a/settings");
  await page
    .getByLabel("远端根目录 ID", { exact: true })
    .fill("9876543210987654321");
  await page.getByLabel("远端根路径", { exact: true }).fill("/Series");
  await page.getByLabel("本地媒体目录").fill("/media/Series");
  await page.getByRole("button", { name: "保存任务", exact: true }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "任务已保存" })
    .last()
    .waitFor();
  assert.equal(calls[0].body.remote_root_id, "9876543210987654321");
  assert.equal(calls[0].body.local_root, "/media/Series");
});

test("history uses server filters and stable cursors, ignores stale responses and refreshes", async (t) => {
  const run = (i) => ({
    id: "r" + i,
    task_id: "a",
    run_seq: i,
    mode: "FULL",
    status: "COMPLETED",
    started_at: "2026-12-03T00:00:00Z",
    finished_at: null,
    stats: {},
    failed_dirs: 0,
  });
  const rows = Array.from({ length: 25 }, (_, i) => run(25 - i));
  let reads = 0;
  let fail = false;
  let releaseOld;
  const oldResponse = new Promise((resolve) => {
    releaseOld = resolve;
  });
  const queries = [];
  const page = await consolePage(t, {
    clock: true,
    handle: async (request) => {
      const u = new URL(request.url());
      if (u.pathname !== "/api/v1/sync-runs" || !u.search) return;
      queries.push(u.searchParams);
      reads++;
      if (fail)
        return { status: 503, json: { error: { message: "历史暂时不可用" } } };
      if (u.searchParams.get("task_id") === "b") {
        await oldResponse;
        return { json: [{ ...run(999), task_id: "b" }] };
      }
      let selected = rows.filter(
        (r) =>
          !u.searchParams.has("mode") || r.mode === u.searchParams.get("mode"),
      );
      selected = selected.filter(
        (r) =>
          !u.searchParams.has("status") ||
          r.status === u.searchParams.get("status"),
      );
      const cursor = u.searchParams.get("before");
      if (cursor)
        selected = selected.slice(
          selected.findIndex((r) => r.id === cursor) + 1,
        );
      return { json: selected.slice(0, Number(u.searchParams.get("limit"))) };
    },
  });
  await go(page, "runs");
  await page.getByRole("button", { name: "电影 · #25" }).waitFor();
  await page.getByRole("button", { name: "下一页", exact: true }).click();
  await page.getByRole("button", { name: "电影 · #5" }).waitFor();
  assert.equal(queries.at(-1).get("before"), "r6");
  rows.unshift(run(26));
  await page.clock.runFor(10001);
  await page.getByRole("button", { name: "电影 · #5" }).waitFor();
  assert.equal(
    await page.getByRole("button", { name: "电影 · #6", exact: true }).count(),
    0,
  );
  await page.getByRole("button", { name: "回到最新", exact: true }).click();
  await page.getByRole("button", { name: "电影 · #26" }).waitFor();
  await Promise.all([
    page.waitForRequest((r) => r.url().includes("task_id=b")),
    page.getByLabel("筛选任务").selectOption("b"),
  ]);
  await page.getByLabel("筛选任务").selectOption("a");
  await page.getByRole("button", { name: "电影 · #26" }).waitFor();
  releaseOld();
  await page.getByLabel("筛选状态").selectOption("RUNNING");
  await page.getByText("还没有同步运行记录。").waitFor();
  assert.equal(queries.at(-1).get("status"), "RUNNING");
  assert.equal(await page.getByRole("button", { name: /#999/ }).count(), 0);
  fail = true;
  await page.getByLabel("筛选模式").selectOption("INCREMENTAL");
  await page.getByRole("alert").filter({ hasText: "历史暂时不可用" }).waitFor();
  assert(
    await page
      .getByRole("button", { name: "下一页", exact: true })
      .isDisabled(),
  );
  await page.getByLabel("自动刷新", { exact: true }).selectOption("0");
  const count = reads;
  await page.clock.runFor(30001);
  assert.equal(reads, count);
});

test("prewarm polling preserves unsaved settings and node failures preserve the last snapshot", async (t) => {
  const state = prewarm();
  const nodes = [
    {
      node_id: "nas-proxy",
      last_seen_at: "2026-12-03T03:59:55Z",
      snapshot_etag: '"snapshot-v1"',
    },
  ];
  let unavailable = false;
  const page = await consolePage(t, {
    clock: true,
    extra: { "/api/v1/sync-tasks/a/prewarm": state },
    handle(request) {
      if (new URL(request.url()).pathname === "/api/v1/nodes")
        return unavailable
          ? { status: 503, json: { error: { message: "节点暂时不可用" } } }
          : { json: nodes };
    },
  });
  await go(page, "tasks");
  await go(page, "tasks/a/media");
  const region = page.getByRole("region", { name: "MediaInfo 预热" });
  await region.getByLabel("探测间隔（秒）").fill("90");
  await region.getByLabel("启用定时预热").check();
  state.state.checked = 9;
  await page.clock.runFor(10001);
  await region.getByText(/已检查 9/).waitFor();
  assert.equal(await region.getByLabel("探测间隔（秒）").inputValue(), "90");
  assert(await region.getByLabel("启用定时预热").isChecked());
  await go(page, "operations");
  await confirmDialog(page);
  await page.getByRole("tab", { name: "服务与代理节点" }).click();
  await page.getByText("nas-proxy", { exact: true }).waitFor();
  unavailable = true;
  await page.clock.runFor(10001);
  await page.getByRole("alert").filter({ hasText: "节点暂时不可用" }).waitFor();
  assert.equal(await page.getByText("nas-proxy", { exact: true }).count(), 1);
  unavailable = false;
  nodes.splice(0);
  await page.clock.runFor(10001);
  await page.getByText("当前没有已登记的活跃代理节点。").waitFor();
  const folder = new URL("../../target/web-panel-review/", import.meta.url);
  await mkdir(folder, { recursive: true });
  await page.screenshot({
    animations: "disabled",
    path: new URL("operations-mobile.png", folder).pathname,
    fullPage: true,
  });
  await page.setViewportSize({ width: 1440, height: 1000 });
  await page.screenshot({
    animations: "disabled",
    path: new URL("operations-desktop.png", folder).pathname,
    fullPage: true,
  });
});

test("directory picker follows pagination and canonical breadcrumbs without losing large IDs", async (t) => {
  const largeId = "9223372036854775800";
  const root = { id: "0", name: "网盘根目录", path: "/" };
  const folder = { id: largeId, name: "电影", path: "/电影" };
  const requests = [],
    writes = [];
  const page = await consolePage(t, {
    extra: {
      "/api/v1/accounts": [account("acct", "115")],
      "/api/v1/sync-tasks": [task("a", "待配置", { has_records: false })],
    },
    handle(req) {
      const url = new URL(req.url());
      if (!url.pathname.endsWith("/directories")) return;
      requests.push(url.searchParams);
      if (url.searchParams.get("parent_id") === largeId)
        return {
          json: {
            current: folder,
            breadcrumbs: [root, folder],
            directories: [],
            next_offset: null,
          },
        };
      return {
        json: {
          current: root,
          breadcrumbs: [root],
          directories: url.searchParams.get("offset") === "100" ? [...Array.from({ length: 30 }, (_, i) => ({ id: String(i + 1000), name: "长目录名称".repeat(12) + i, path: "/目录" + i })), folder] : [],
          next_offset: url.searchParams.get("offset") === "100" ? null : "100",
        },
      };
    },
    review(path, body) {
      writes.push({ path, body });
      return { json: {} };
    },
  });
  await go(page, "tasks");
  await go(page, "tasks/a/settings");
  await page.getByRole("button", { name: "浏览网盘目录" }).click();
  const picker = page.getByRole("region", { name: "网盘目录选择" });
  await picker.getByText("此页没有子目录。").waitFor();
  await picker.getByRole("button", { name: "下一页目录" }).click();
  await picker.getByRole("button", { name: "打开 电影" }).waitFor();
  assert(await picker.getByRole("list").evaluate((list) => list.scrollHeight > list.clientHeight));
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
  await picker.getByRole("button", { name: "打开 电影" }).click();
  await picker.getByRole("navigation", { name: "网盘路径" }).getByRole("button", { name: "电影", exact: true }).waitFor();
  assert.equal(await picker.getByRole("button", { name: "下一页目录", exact: true }).count(), 0);
  assert.equal(await picker.getByRole("button", { name: "上一页目录", exact: true }).count(), 0);
  await picker.getByRole("button", { name: "选择当前目录" }).click();
  assert.equal(await page.getByLabel("远端根目录 ID").inputValue(), largeId);
  assert.equal(await page.getByLabel("远端根路径").inputValue(), "/电影");
  assert.deepEqual(
    requests.map((q) => [q.get("parent_id"), q.get("offset")]),
    [
      ["0", "0"],
      ["0", "100"],
      [largeId, "0"],
    ],
  );
  await page.getByRole("button", { name: "保存任务", exact: true }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "任务已保存" })
    .last()
    .waitFor();
  assert.equal(writes[0].body.remote_root_id, largeId);
  assert.equal(writes[0].body.remote_root_path, "/电影");
  await page.getByRole("button", { name: "浏览网盘目录" }).click();
  await picker.getByRole("button", { name: "选择当前目录" }).waitFor();
  await mkdir(new URL("../../target/web-panel-review/", import.meta.url), {
    recursive: true,
  });
  await page.screenshot({
    animations: "disabled",
    path: new URL(
      "../../target/web-panel-review/directory-mobile.png",
      import.meta.url,
    ).pathname,
    fullPage: true,
  });
});

test("closing directory picker fences stale responses and account changes clear selected roots", async (t) => {
  let release;
  const root = { id: "0", name: "网盘根目录", path: "/" };
  const page = await consolePage(t, {
    extra: {
      "/api/v1/accounts": [
        account("acct", "原账号"),
        account("other", "另一个账号"),
      ],
      "/api/v1/sync-tasks": [task("a", "可编辑", { has_records: false })],
    },
    async handle(req) {
      if (!new URL(req.url()).pathname.endsWith("/directories")) return;
      await new Promise((resolve) => {
        release = resolve;
      });
      return {
        json: {
          current: root,
          breadcrumbs: [root],
          directories: [],
          next_offset: null,
        },
      };
    },
  });
  await go(page, "tasks");
  await go(page, "tasks/a/settings");
  const requested = page.waitForRequest((req) =>
    req.url().includes("/directories?"),
  );
  await page.getByRole("button", { name: "浏览网盘目录" }).click();
  await requested;
  await page.getByRole("button", { name: "关闭目录选择" }).click();
  await page.getByLabel("账号", { exact: true }).selectOption("other");
  release();
  assert.equal(
    await page.getByRole("region", { name: "网盘目录选择" }).count(),
    0,
  );
  assert.equal(await page.getByLabel("远端根目录 ID").inputValue(), "0");
  assert.equal(await page.getByLabel("远端根路径").inputValue(), "/");
});

test("stop targets the displayed run, confirms and prevents repeated requests", async (t) => {
  const run = {
    id: "run-stop",
    task_id: "a",
    run_seq: 7,
    mode: "FULL",
    status: "RUNNING",
    started_at: "2026-12-03T00:00:00Z",
    finished_at: null,
    stats: {},
  };
  const requests = [];
  const page = await consolePage(t, {
    runs: [run],
    review(path, body) {
      requests.push(path);
      Object.assign(run, { cancel_requested: true });
      return { status: 202, json: { status: "cancelling" } };
    },
  });
  await page.getByRole("button", { name: "停止同步 #7" }).click();
  await confirmDialog(page, { cancel: true });
  assert.equal(requests.length, 0);
  await page.getByRole("button", { name: "停止同步 #7" }).click();
  await confirmDialog(page);
  await page
    .getByRole("status")
    .filter({ hasText: "停止请求已受理" })
    .last()
    .waitFor();
  assert.deepEqual(requests, ["/api/v1/sync-runs/run-stop/cancel"]);
  assert.equal(
    await page.getByRole("button", { name: "正在停止…" }).isDisabled(),
    true,
  );
  Object.assign(run, {
    status: "CANCELLED",
    finished_at: "2026-12-03T00:01:00Z",
  });
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await page.getByText("已停止", { exact: true }).waitFor();
  assert.equal(
    await page.getByRole("button", { name: "正在停止…" }).count(),
    0,
  );
});

test("manual prewarm queues saved settings without enabling cron or erasing drafts", async (t) => {
  const endpoint = "/api/v1/sync-tasks/a/prewarm";
  const state = prewarm(),
    requests = [];
  const page = await consolePage(t, {
    extra: { [endpoint]: state },
    review(path, body, method) {
      requests.push({ path, body, method });
      Object.assign(state, {
        manual_requested: true,
        next_run_at: "2026-12-03T00:00:00Z",
      });
      return { status: 202, json: state };
    },
  });
  await go(page, "tasks");
  await go(page, "tasks/a/media");
  const region = page.getByRole("region", { name: "MediaInfo 预热" });
  await region.getByLabel("探测间隔（秒）").fill("90");
  await region.getByRole("button", { name: "立即预热一次" }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "单次预热已排队" })
    .last()
    .waitFor();
  assert.equal(requests[0].path, endpoint + "/run");
  assert.equal(requests[0].method, "POST");
  assert.equal(requests[0].body, null);
  assert.equal(await region.getByLabel("启用定时预热").isChecked(), false);
  assert.equal(await region.getByLabel("探测间隔（秒）").inputValue(), "90");
  assert.equal(
    await region.getByRole("button", { name: "立即预热一次" }).isDisabled(),
    true,
  );
});

test("live run details refresh counts, string IDs and issues, then stop polling terminal runs", async (t) => {
  let reads = 0;
  const progress = {
    stage: "LISTING",
    updated_at: "2026-12-03T04:00:00Z",
    processed_files: 0,
    total_files: null,
    activities: [{ kind: "QUOTA", path: null, file_id: "9007199254740993" }],
    issues: [],
    dropped_issues: 0,
  };
  const running = {
    id: "live",
    task_id: "a",
    run_seq: 8,
    mode: "FULL",
    status: "RUNNING",
    failed_dirs: 0,
    started_at: "2026-12-03T04:00:00Z",
    finished_at: null,
    stats: { pages: 1 },
    progress,
  };
  const page = await consolePage(t, {
    clock: true,
    runs: [running],
    handle(request) {
      if (new URL(request.url()).pathname === "/api/v1/sync-runs/live") {
        ++reads;
        return {
          json:
            reads === 1
              ? running
              : {
                  ...running,
                  status: "COMPLETED",
                  finished_at: "2026-12-03T04:00:02Z",
                  stats: { created: 1 },
                  progress: {
                    ...progress,
                    stage: "FINISHED",
                    updated_at: "2026-12-03T04:00:02Z",
                    processed_files: 2,
                    total_files: 2,
                    activities: [],
                    issues: [
                      {
                        code: "CREATE_CONFLICT",
                        path: "电影/A.mkv",
                        file_id: "9007199254740993",
                        at: "2026-12-03T04:00:02Z",
                      },
                    ],
                  },
                },
        };
      }
    },
  });
  await page.getByRole("button", { name: "电影 · #8" }).click();
  await page.getByText("等待配额（可能正在为播放让步）").waitFor();
  await page.clock.runFor(2200);
  await page.getByText("电影/A.mkv", { exact: true }).waitFor();
  assert.equal(
    await page
      .getByText("文件处理", { exact: true })
      .locator("+ dd")
      .innerText(),
    "2 / 2",
  );
  assert.match(
    await page.getByLabel("同步运行详情").innerText(),
    /9007199254740993/,
  );
  assert.equal(
    await page.getByRole("button", { name: "停止同步 #8" }).count(),
    0,
    "detail completion also updates its parent row",
  );
  const after = reads;
  await page.clock.runFor(4500);
  assert.equal(reads, after, "terminal detail stops polling");
  const folder = new URL("../../target/web-panel-review/", import.meta.url);
  await mkdir(folder, { recursive: true });
  await page.screenshot({
    animations: "disabled",
    path: new URL("run-detail-mobile.png", folder).pathname,
    fullPage: true,
  });
});

test("deployment diagnostics preserve incomplete checks and clear transient playback credentials", async (t) => {
  const requests = [];
  const server = {
    id: "server",
    name: "家庭影院",
    server_kind: "EMBY",
    upstream_url: "http://emby:8096",
    enabled: true,
    path_prefix_map: [],
  };
  const report = {
    task_id: "a",
    media_server_id: "server",
    checked_at: "2026-12-03T04:00:00Z",
    checks: [
      {
        id: "filesystem",
        title: "挂载目录与写入权限",
        status: "PASS",
        detail: "临时文件已清理",
        advice: "",
      },
      {
        id: "mapping",
        title: "媒体条目与路径映射",
        status: "WARN",
        detail: "未找到匹配样本",
        advice: "检查路径映射和媒体库扫描",
      },
      {
        id: "playback",
        title: "用户播放 302",
        status: "SKIP",
        detail: "样本尚未匹配到媒体条目",
        advice: "先修复路径映射",
      },
    ],
  };
  const page = await consolePage(t, {
    extra: {
      "/api/v1/media-servers": [server],
      "/api/v1/sync-tasks/a/servers": [
        { media_server_id: "server", library_id: null },
      ],
      "/api/v1/sync-tasks/a/diagnostic-samples": [
        { id: "sample", path: "电影/A.strm" },
      ],
    },
    handle(request) {
      if (
        new URL(request.url()).pathname === "/api/v1/sync-tasks/a/diagnostics"
      ) {
        requests.push(request.postDataJSON());
        return { json: report };
      }
    },
  });
  await go(page, "operations");
  await page.getByText("播放验证与样本定位", { exact: true }).click();
  await page.getByLabel("验证用户播放 302").check();
  await page.getByLabel("实际代理地址").fill("https://media.example.com/");
  await page.getByLabel("媒体用户令牌（临时）").fill("never-store-user-secret");
  await page.getByRole("button", { name: "运行自检", exact: true }).click();
  await page.getByLabel("自检结果").waitFor();
  assert.equal(await page.getByLabel("自检媒体服务器", { exact: true }).getByRole("option", { name: "家庭影院（已绑定）", exact: true }).getAttribute("value"), "server");
  assert.match(await page.getByLabel("自检结果").getByText("待确认", { exact: true }).getAttribute("class"), /text-warn/);
  assert.equal(requests[0].playback.proxy_base, "https://media.example.com");
  assert.equal(requests[0].sample_id, "sample");
  assert.equal(requests[0].playback.user_token, "never-store-user-secret");
  assert.equal(await page.getByLabel("媒体用户令牌（临时）").inputValue(), "");
  assert.match(
    await page.getByLabel("自检结果").innerText(),
    /2 项待确认或未验证/,
  );
  assert.doesNotMatch(
    await page.getByLabel("自检结果").innerText(),
    /never-store-user-secret/,
  );
  assert.equal(
    await page
      .evaluate(() => JSON.stringify({ ...localStorage, ...sessionStorage }))
      .then((s) => s.includes("never-store-user-secret")),
    false,
  );
  const folder = new URL("../../target/web-panel-review/", import.meta.url);
  await mkdir(folder, { recursive: true });
  await page.screenshot({
    animations: "disabled",
    path: new URL("diagnostics-mobile.png", folder).pathname,
    fullPage: true,
  });
  await page.setViewportSize({ width: 1440, height: 1000 });
  await page.screenshot({
    animations: "disabled",
    path: new URL("diagnostics-desktop.png", folder).pathname,
    fullPage: true,
  });
});

test("switching diagnostic tasks discards late reports", async (t) => {
  let release,
    started = false;
  const wait = new Promise((resolve) => {
    release = resolve;
  });
  const server = { id: "s", name: "媒体", enabled: true };
  const page = await consolePage(t, {
    extra: {
      "/api/v1/media-servers": [server],
      "/api/v1/sync-tasks/a/servers": [{ media_server_id: "s" }],
      "/api/v1/sync-tasks/b/servers": [{ media_server_id: "s" }],
      "/api/v1/sync-tasks/a/diagnostic-samples": [],
      "/api/v1/sync-tasks/b/diagnostic-samples": [],
    },
    async handle(request) {
      if (
        new URL(request.url()).pathname === "/api/v1/sync-tasks/a/diagnostics"
      ) {
        started = true;
        await wait;
        return {
          json: {
            checks: [
              {
                id: "late",
                title: "旧任务报告",
                status: "FAIL",
                detail: "old",
                advice: "",
              },
            ],
          },
        };
      }
    },
  });
  await go(page, "operations");
  await page.getByRole("button", { name: "运行自检", exact: true }).click();
  await page.getByRole("status").waitFor();
  assert.equal(started, true);
  await page.getByLabel("自检任务").selectOption("b");
  release();
  await page.getByRole("button", { name: "运行自检", exact: true }).waitFor();
  assert.equal(await page.getByText("旧任务报告", { exact: true }).count(), 0);
});

test("managed file selection spans pages, keeps original versions and clears on filter changes", async (t) => {
  const calls = [];
  let version = "9007199254740993";
  const page = await consolePage(t, {
    handle(request) {
      const url = new URL(request.url());
      if (url.pathname === "/api/v1/media-files") {
        const next = url.searchParams.get("after") === "one";
        return {
          json: {
            items: [
              managedFile(next ? "two" : "one", { row_version: version }),
            ],
            next: next ? null : "one",
          },
        };
      }
      if (url.pathname.endsWith("/repair")) {
        calls.push(request.postDataJSON());
        return calls.length === 1
          ? {
              status: 409,
              json: { error: { message: "选择已变化，请重新选择" } },
            }
          : { json: { status: "started", run_id: "repair" } };
      }
    },
  });
  await go(page, "files");
  assert.equal(
    await page.getByLabel("选择 one.mkv", { exact: true }).isEnabled(),
    false,
  );
  await page.getByLabel("文件所属任务").selectOption("a");
  await page.getByLabel("选择 one.mkv", { exact: true }).check();
  await page.getByRole("button", { name: "下一页", exact: true }).click();
  await page.getByLabel("选择 two.mkv", { exact: true }).check();
  await page.getByText("已选 2 / 100", { exact: true }).waitFor();
  version = "9007199254740994";
  await page.getByRole("button", { name: "刷新文件列表", exact: true }).click();
  await page.getByRole("button", { name: "重试选中", exact: true }).click();
  await page.getByRole("alert").filter({ hasText: "选择已变化" }).waitFor();
  assert.deepEqual(calls[0], {
    action: "RETRY",
    files: [
      { id: "one", row_version: "9007199254740993" },
      { id: "two", row_version: "9007199254740993" },
    ],
  });
  await page.getByText("已选 2 / 100", { exact: true }).waitFor();
  await page.getByLabel("文件状态").selectOption("CONFLICT_CREATE");
  await page.getByText("已选 0 / 100", { exact: true }).waitFor();
  await page.getByLabel("选择 one.mkv", { exact: true }).check();
  await page.getByRole("button", { name: "重试选中", exact: true }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "已提交 1 个文件重试" })
    .last()
    .waitFor();
  assert.equal(calls[1].files[0].row_version, "9007199254740994");
  assert.match(page.url(), /run_id=repair/);
});

test("managed file details show real local state and rebuild only missing STRMs", async (t) => {
  const calls = [];
  let local = "MISSING";
  const file = managedFile("Movie", {
    remote_rel_path: "电影/<img onerror=alert(1)>.mkv",
    pending_target_path: "目标/Movie.strm",
  });
  const page = await consolePage(t, {
    handle(request) {
      const url = new URL(request.url());
      if (url.pathname === "/api/v1/media-files")
        return { json: { items: [file], next: null } };
      if (url.pathname === "/api/v1/media-files/Movie")
        return {
          json: {
            file,
            task: {
              id: "a",
              name: "电影",
              remote_root_path: "/远端",
              local_root: "/media/a",
            },
            local: { state: local, checked_at: "2026-12-03T00:00:00Z" },
          },
        };
      if (url.pathname.endsWith("/repair") && request.method() === "POST") {
        calls.push(request.postDataJSON());
        local = "MATCHES";
        return { json: { status: "started", run_id: "repair" } };
      }
    },
  });
  await go(page, "files");
  await page.getByLabel("文件所属任务").selectOption("a");
  await page.getByRole("button", { name: /电影\/<img/ }).click();
  const detail = page.getByRole("region", { name: "文件详情" });
  await detail.getByRole("heading", { name: "本地缺失" }).waitFor();
  await detail.getByText("9223372036854775800", { exact: true }).waitFor();
  await detail.getByText("/media/a/目标/Movie.strm", { exact: true }).waitFor();
  assert.equal(
    await page.locator("img").count(),
    0,
    "paths are rendered as text",
  );
  await mkdir(new URL("../../target/web-files-review/", import.meta.url), {
    recursive: true,
  });
  await page.screenshot({
    animations: "disabled",
    path: new URL(
      "../../target/web-files-review/files-mobile.png",
      import.meta.url,
    ).pathname,
    fullPage: true,
  });
  await page.setViewportSize({ width: 1440, height: 1100 });
  await page.screenshot({
    animations: "disabled",
    path: new URL(
      "../../target/web-files-review/files-desktop.png",
      import.meta.url,
    ).pathname,
    fullPage: true,
  });
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: 1100 });
    assert(
      await detail.locator("dl").evaluate((dl) =>
        Array.from(dl.children).every((pair) => {
          const term = pair.querySelector("dt"),
            value = pair.querySelector("dd");
          if (!term || !value) return false;
          const a = term.getBoundingClientRect(),
            b = value.getBoundingClientRect();
          return Math.abs(a.x - b.x) < 1 && b.y >= a.bottom;
        }),
      ),
      "each file fact stays in one aligned key/value cell",
    );
    assert(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    );
  }
  await detail.getByRole("button", { name: "补建此 STRM" }).click();
  await page.getByRole("status").filter({ hasText: "已提交" }).last().waitFor();
  await go(page, "files?task_id=a");
  await page.getByRole("button", { name: /电影\/<img/ }).click();
  await detail.getByRole("heading", { name: "内容匹配" }).waitFor();
  assert.deepEqual(calls, [
    {
      action: "REBUILD_STRM",
      files: [{ id: "Movie", row_version: "9007199254740993" }],
    },
  ]);
  assert.equal(
    await detail.getByRole("button", { name: "补建此 STRM" }).isEnabled(),
    false,
  );
  local = "DIFFERENT";
  await detail.getByRole("button", { name: "刷新文件详情" }).click();
  await detail.getByRole("heading", { name: "内容不一致" }).waitFor();
  await detail.getByText(/自行移开占位文件/).waitFor();
});

test("managed files discard old task responses and submit only the displayed task", async (t) => {
  let resolveA;
  const calls = [];
  const page = await consolePage(t, {
    handle(request) {
      const url = new URL(request.url());
      if (url.pathname === "/api/v1/media-files") {
        const task = url.searchParams.get("task_id");
        if (task === "a")
          return new Promise((resolve) => {
            resolveA = resolve;
          });
        return {
          json: {
            items: [
              managedFile(task === "b" ? "Series" : "Initial", {
                task_id: task || "a",
              }),
            ],
            next: null,
          },
        };
      }
      if (url.pathname.endsWith("/repair")) {
        calls.push({ path: url.pathname, body: request.postDataJSON() });
        return { json: { status: "started" } };
      }
    },
  });
  await go(page, "files");
  const pendingA = page.waitForRequest(
    (r) => r.url().includes("media-files?") && r.url().includes("task_id=a"),
  );
  await page.getByLabel("文件所属任务").selectOption("a");
  await pendingA;
  await page.getByLabel("文件所属任务").selectOption("b");
  await page.getByLabel("选择 Series.mkv", { exact: true }).check();
  resolveA({ json: { items: [managedFile("OldMovie")], next: null } });
  await page.getByRole("button", { name: "重试选中", exact: true }).click();
  await page.getByRole("status").filter({ hasText: "已提交" }).last().waitFor();
  assert.equal(calls[0].path, "/api/v1/sync-tasks/b/repair");
  assert.deepEqual(calls[0].body.files, [
    { id: "Series", row_version: "9007199254740993" },
  ]);
  assert.equal(
    await page.getByText("OldMovie.mkv", { exact: true }).count(),
    0,
  );
});

test("full scans require a deliberately selected directory and have no full cron", async (t) => {
  const calls = [];
  const page = await consolePage(t, {
    review(path, body) {
      calls.push({ path, body });
      return { json: { status: "started" } };
    },
    handle(req) {
      const u = new URL(req.url());
      if (u.pathname === "/api/v1/accounts/acct/directories")
        return {
          json: {
            current: {
              id: "1234567890123456789",
              name: "Movies",
              path: "/Movies",
            },
            breadcrumbs: [
              { id: "0", name: "根", path: "/" },
              { id: "1234567890123456789", name: "Movies", path: "/Movies" },
            ],
            directories: [],
            next_offset: null,
          },
        };
    },
  });
  await go(page, "tasks");
  await go(page, "tasks/a/sync");
  assert.equal(
    await page
      .getByRole("button", { name: "扫描所选目录", exact: true })
      .isDisabled(),
    true,
  );
  assert.equal(
    await page.getByLabel("全量 · 常用计划", { exact: true }).count(),
    0,
  );
  await page.getByRole("button", { name: "选择扫描目录", exact: true }).click();
  await page
    .getByRole("button", { name: "使用此扫描目录", exact: true })
    .click();
  assert.equal(
    await page
      .getByLabel("扫描目录（相对任务根）", { exact: true })
      .inputValue(),
    "/",
  );
  await page.getByRole("button", { name: "扫描所选目录", exact: true }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "指定目录扫描已受理" })
    .last()
    .waitFor();
  assert.deepEqual(calls, [
    {
      path: "/api/v1/sync-tasks/a/run",
      body: { mode: "FULL", directory: "/" },
    },
  ]);
});

test("event authorization displays a new QR and never asks for a chat Cookie", async (t) => {
  const acct = account("acct", "115 账号");
  acct.events = {
    configured: false,
    enabled: false,
    pending: 0,
    needs_review: 0,
  };
  let qr = 0;
  const page = await consolePage(t, {
    extra: { "/api/v1/accounts": [acct] },
    handle(req) {
      const u = new URL(req.url());
      if (u.pathname === "/api/v1/accounts/acct/events/qr")
        return {
          json: {
            session_id: "session-" + ++qr,
            qrcode: "https://115.com/qr/" + qr,
            expires_in: 240,
          },
        };
      if (u.pathname.startsWith("/api/v1/accounts/acct/events/qr/"))
        return { json: { status: "waiting" } };
    },
  });
  await go(page, "accounts");
  await go(page, "accounts/acct/auth");
  await page
    .getByRole("button", { name: "扫码授权事件同步", exact: true })
    .click();
  await page.getByLabel("115 事件授权二维码", { exact: true }).waitFor();
  await page
    .getByRole("button", { name: "扫码授权事件同步", exact: true })
    .click();
  await page.getByLabel("115 事件授权二维码", { exact: true }).waitFor();
  assert.equal(qr, 2);
});

test("event metrics preserve large counters and refresh queue age on account and task views", async (t) => {
  const metrics = {
    pending: 3,
    needs_review: 1,
    oldest_pending_at: "2026-12-03T03:57:00Z",
    batches: "4",
    directory_requests: "9007199254740993",
    merged_reconciliations: "125",
    quiet_seconds: 15,
    max_wait_seconds: 120,
    batch_max_hints: 64,
  };
  const acct = account("acct", "主账号");
  acct.events = {
    configured: true,
    enabled: true,
    pending: 3,
    needs_review: 1,
    metrics,
  };
  let taskReads = 0;
  const page = await consolePage(t, {
    clock: true,
    extra: { "/api/v1/accounts": [acct] },
    handle(req) {
      if (new URL(req.url()).pathname === "/api/v1/sync-tasks/a/events") {
        taskReads++;
        return {
          json: {
            items: [],
            metrics:
              taskReads === 1
                ? metrics
                : {
                    ...metrics,
                    pending: 0,
                    oldest_pending_at: null,
                    batches: "5",
                    directory_requests: "9007199254740994",
                    merged_reconciliations: "127",
                  },
          },
        };
      }
    },
  });
  await go(page, "accounts");
  await go(page, "accounts/acct/auth");
  const accountStats = page.getByRole("region", {
    name: "事件请求统计",
    exact: true,
  });
  await accountStats.getByText("9007199254740993", { exact: true }).waitFor();
  await accountStats.getByText("3 分钟", { exact: true }).waitFor();
  assert.match(await accountStats.textContent(), /最长聚合等待 120 秒/);
  await go(page, "tasks");
  await go(page, "tasks/a/sync");
  const taskStats = page
    .getByRole("region", { name: "事件处理队列", exact: true })
    .getByRole("region", { name: "事件请求统计", exact: true });
  await taskStats.getByText("9007199254740993", { exact: true }).waitFor();
  const refreshed = page.waitForResponse(
    (r) => new URL(r.url()).pathname === "/api/v1/sync-tasks/a/events",
  );
  await page.clock.runFor(10001);
  await refreshed;
  await taskStats.getByText("9007199254740994", { exact: true }).waitFor();
  await taskStats.getByText("127", { exact: true }).waitFor();
  await taskStats.getByText("无积压", { exact: true }).waitFor();
  assert.equal(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth,
    ),
    true,
  );
});

async function go(page, path) {
  await page.evaluate((path) => {
    location.hash = "#/" + path;
  }, path);
}
async function confirmDialog(
  page,
  { cancel = false, name, danger = false } = {},
) {
  const dialog = page.getByRole("dialog");
  await dialog.waitFor();
  if (name !== undefined)
    await dialog.getByLabel("输入任务名称确认").fill(name);
  if (danger) await dialog.getByRole("checkbox").check();
  await dialog
    .getByRole("button", { name: cancel ? "取消" : "确认", exact: true })
    .click();
}

test("resident polling fetches only overview and an admin 401 ends the entire session", async (t) => {
  const requests = [];
  let expired = false,
    release;
  const page = await consolePage(t, {
    clock: true,
    async handle(req) {
      const path = new URL(req.url()).pathname;
      if (path.startsWith("/api/")) requests.push(path);
      if (expired && path === "/api/v1/overview")
        return {
          status: 401,
          json: { error: { code: "unauthorized", message: "unauthorized" } },
        };
      if (expired && path === "/api/v1/accounts") {
        await new Promise((resolve) => {
          release = resolve;
        });
        return { json: [] };
      }
    },
  });
  await go(page, "tasks/new");
  await page.getByRole("button", { name: "保存任务", exact: true }).waitFor();
  await page.waitForLoadState("networkidle");
  const start = requests.length;
  const tick = page.waitForResponse(
    (r) => new URL(r.url()).pathname === "/api/v1/overview",
  );
  await page.clock.runFor(10001);
  await tick;
  assert.deepEqual(requests.slice(start), ["/api/v1/overview"]);
  expired = true;
  const pending = page.waitForRequest(
    (req) => new URL(req.url()).pathname === "/api/v1/accounts",
  );
  await go(page, "accounts");
  await pending;
  await page.clock.runFor(10001);
  await page.getByLabel("管理员令牌").waitFor();
  await page
    .getByText("浏览器会话已到期、被撤销或管理员令牌已轮换，请重新登录", { exact: true })
    .waitFor();
  assert.equal(await page.getByLabel("管理员令牌").inputValue(), "");
  release?.();
  const stopped = requests.length;
  await page.clock.runFor(60001);
  assert.equal(requests.length, stopped, "unmount stops every resource timer");
  assert.equal(await page.evaluate(() => localStorage.getItem("token")), null);
});

test("webhook authentication failure leaves admin logged in and clears its secret", async (t) => {
  const page = await consolePage(t, {
    handle(req) {
      if (new URL(req.url()).pathname === "/api/v1/sync/trigger-path")
        return {
          status: 401,
          json: {
            error: { code: "unauthorized", message: "invalid credential" },
          },
        };
    },
  });
  await go(page, "operations");
  await page.getByRole("tab", { name: "定点入库联调" }).click();
  await page.getByLabel("远端目录", { exact: true }).fill("/Movies/New");
  await page.getByLabel("Webhook Secret").fill("never-persist-this");
  await page.getByRole("button", { name: "触发指定目录" }).click();
  await page
    .getByRole("alert")
    .filter({ hasText: "Webhook Secret 无效" })
    .waitFor();
  assert.equal(await page.getByLabel("Webhook Secret").inputValue(), "");
  assert.equal(await page.getByLabel("管理员令牌").count(), 0);
  assert.equal(
    await page.evaluate(() =>
      JSON.stringify({ ...localStorage, ...sessionStorage }).includes(
        "never-persist-this",
      ),
    ),
    false,
  );
});

test("disabled full scan requires confirmation and opens the admitted run by ID", async (t) => {
  const calls = [];
  const run = {
    id: "admitted",
    task_id: "a",
    run_seq: 1,
    mode: "FULL",
    status: "COMPLETED",
    started_at: "2026-12-03T00:00:00Z",
    finished_at: "2026-12-03T00:00:01Z",
    failed_dirs: 0,
    stats: {},
  };
  const page = await consolePage(t, {
    extra: {
      "/api/v1/sync-tasks": [task("a", "已停用任务", { enabled: false })],
    },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/sync-tasks/a/run") {
        calls.push(req.postDataJSON());
        return {
          status: 202,
          json: {
            status: "started",
            task_id: "a",
            run_id: "admitted",
            mode: "FULL",
          },
        };
      }
      if (path === "/api/v1/sync-runs/admitted") return { json: run };
    },
  });
  await go(page, "tasks/a/sync");
  await page.getByLabel("扫描目录（相对任务根）").fill("/");
  await page.getByRole("button", { name: "扫描所选目录" }).click();
  await confirmDialog(page, { cancel: true });
  assert.equal(calls.length, 0);
  await page.getByRole("button", { name: "扫描所选目录" }).click();
  await confirmDialog(page);
  await page.getByLabel("同步运行详情").waitFor();
  assert.deepEqual(calls, [{ mode: "FULL", directory: "/", force: true }]);
  assert.match(page.url(), /run_id=admitted/);
});

test("expired accounts require reauthorization and normalized saves replace the draft", async (t) => {
  const acct = account("acct", "旧名称");
  acct.status = "REAUTH_REQUIRED";
  acct.refresh_token_expires_at = "2026-11-01T00:00:00Z";
  const page = await consolePage(t, {
    clock: true,
    extra: { "/api/v1/accounts": [acct] },
    handle(req) {
      if (req.method() === "PATCH") {
        const body = req.postDataJSON();
        Object.assign(acct, { name: body.name.trim() + "（已归一化）" });
        return { json: acct };
      }
    },
  });
  await go(page, "accounts/acct/settings");
  assert.equal(
    await page.getByRole("button", { name: /^(停用账号|启用账号)$/ }).count(),
    0,
  );
  await page.getByLabel("账号名称", { exact: true }).fill(" 新名称 ");
  await page.clock.runFor(10001);
  assert.equal(
    await page.getByLabel("账号名称", { exact: true }).inputValue(),
    " 新名称 ",
  );
  await page.getByRole("button", { name: "保存设置" }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "账号设置已保存" })
    .waitFor();
  assert.equal(
    await page.getByLabel("账号名称", { exact: true }).inputValue(),
    "新名称（已归一化）",
  );
  await go(page, "accounts");
  await page.getByText("OpenAPI 授权 已过期", { exact: true }).waitFor();
});

test("all pages fit mobile and desktop in both themes under strict CSP", async (t) => {
  const acct = account("acct", "家庭媒体账号");
  const server = {
    id: "s",
    name: "家庭 Jellyfin",
    server_kind: "JELLYFIN",
    upstream_url: "http://media.local:8096",
    route_host: "media.local",
    resolver_host: null,
    resolver_allow_cidrs: [],
    listen_port: null,
    path_prefix_map: [],
    enabled: true,
    bound_tasks: ["a"],
  };
  const page = await consolePage(t, {
    extra: { "/api/v1/accounts": [acct], "/api/v1/media-servers": [server] },
  });
  const paths = [
    "overview",
    "accounts",
    "accounts/acct/overview",
    "accounts/acct/auth",
    "accounts/acct/settings",
    "servers",
    "servers/s",
    "tasks",
    "tasks/a/sync",
    "tasks/a/settings",
    "tasks/a/media",
    "files",
    "approvals",
    "runs",
    "operations",
    "operations/nodes",
    "operations/reference",
  ];
  await mkdir(new URL("../../target/web-console-review/", import.meta.url), {
    recursive: true,
  });
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: 1000 });
    for (const theme of ["light", "dark"]) {
      if (width === 390)
        await page.getByRole("button", { name: "打开导航" }).click();
      await page.getByLabel("外观", { exact: true }).selectOption(theme);
      if (width === 390)
        await page.getByRole("button", { name: "打开导航" }).click();
      for (const path of paths) {
        await go(page, path);
        await page.getByRole("heading", { level: 1 }).waitFor();
        await page.evaluate(
          () =>
            new Promise((resolve) =>
              requestAnimationFrame(() => requestAnimationFrame(resolve)),
            ),
        );
        assert.equal(
          await page.evaluate(() => document.documentElement.dataset.theme),
          theme,
        );
        assert.equal(
          await page.evaluate(
            () => document.documentElement.scrollWidth <= innerWidth,
          ),
          true,
          `${path} ${width}px ${theme}`,
        );
        if (
          ["overview", "accounts/acct/settings", "tasks/a/sync", "tasks/a/media", "servers/s", "operations/reference"].includes(path)
        )
          await page.screenshot({
            animations: "disabled",
            path: new URL(
              `../../target/web-console-review/${path.replaceAll("/", "-")}-${width}-${theme}.png`,
              import.meta.url,
            ).pathname,
            fullPage: true,
          });
      }
    }
  }
  await page.getByLabel("外观", { exact: true }).selectOption("system");
  await page.emulateMedia({ colorScheme: "dark" });
  await page.waitForFunction(
    () => document.documentElement.dataset.theme === "dark",
  );
  await page.emulateMedia({ colorScheme: "light" });
  await page.waitForFunction(
    () => document.documentElement.dataset.theme === "light",
  );
  assert.deepEqual(await page.evaluate(() => Object.keys(localStorage)), [
    "vane_theme",
  ]);
});

const activeRun = () => ({
  id: "active",
  task_id: "a",
  run_seq: 10,
  mode: "INCREMENTAL",
  status: "RUNNING",
  failed_dirs: 0,
  started_at: "2026-12-03T04:00:00Z",
  finished_at: null,
  stats: {},
  progress: {
    stage: "LISTING",
    updated_at: "2026-12-03T04:00:00Z",
    processed_files: 0,
    total_files: null,
    activities: [],
    issues: [],
    dropped_issues: 0,
  },
});

test("refresh preference controls overview quotas and expanded run details on both pages", async (t) => {
  let accountReads = 0,
    detailReads = 0;
  const run = activeRun();
  const page = await consolePage(t, {
    clock: true,
    runs: [run],
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/accounts") {
        const a = account("acct", "配额账号");
        a.quota_state.window_snapshot = {
          windows: { minute: ++accountReads, hour: accountReads },
        };
        return { json: [a] };
      }
      if (path === "/api/v1/sync-runs/active") {
        ++detailReads;
        return {
          json: {
            ...run,
            progress: {
              ...run.progress,
              processed_files: detailReads,
              total_files: 100,
            },
          },
        };
      }
    },
  });
  await page.getByRole("button", { name: "电影 · #10" }).click();
  await page.getByLabel("同步运行详情").waitFor();
  const initialQuota = accountReads;
  const nextQuota = page.waitForResponse(
    (r) => new URL(r.url()).pathname === "/api/v1/accounts",
  );
  await page.clock.runFor(10001);
  await nextQuota;
  assert(accountReads > initialQuota);
  await page.waitForFunction(
    (value) => document.querySelector("progress")?.value === value,
    accountReads,
  );
  assert(detailReads > 1);
  await page.getByLabel("自动刷新", { exact: true }).selectOption("0");
  await page.waitForLoadState("networkidle");
  let counts = [accountReads, detailReads];
  await page.clock.runFor(30001);
  assert.deepEqual(
    [accountReads, detailReads],
    counts,
    "overview polling stops",
  );
  await go(page, "runs?task_id=a&run_id=active");
  await page.getByLabel("同步运行详情").waitFor();
  await page.waitForLoadState("networkidle");
  counts = [accountReads, detailReads];
  await page.clock.runFor(30001);
  assert.deepEqual(
    [accountReads, detailReads],
    counts,
    "history detail also stops",
  );
  const manual = page.waitForResponse(
    (r) => new URL(r.url()).pathname === "/api/v1/sync-runs/active",
  );
  await page.getByRole("button", { name: "刷新详情", exact: true }).click();
  const manualSnapshot = await (await manual).json();
  await page
    .getByLabel("同步运行详情")
    .getByText(`${manualSnapshot.progress.processed_files} / 100`, {
      exact: true,
    })
    .waitFor();
  assert.equal(detailReads, counts[1] + 1, "manual detail refresh still works");
  const restarted = page.waitForResponse(
    (r) => new URL(r.url()).pathname === "/api/v1/sync-runs/active",
  );
  await page.getByLabel("自动刷新", { exact: true }).selectOption("10");
  const restartSnapshot = await (await restarted).json();
  // Wait for the initial read to reach React before advancing the poll timer.
  await page
    .getByLabel("同步运行详情")
    .getByText(`${restartSnapshot.progress.processed_files} / 100`, {
      exact: true,
    })
    .waitFor();
  const resumed = detailReads;
  const nextDetail = page.waitForResponse(
    (r) => new URL(r.url()).pathname === "/api/v1/sync-runs/active",
  );
  await page.clock.runFor(2001);
  await nextDetail;
  assert(detailReads > resumed);
  assert.equal(accountReads, counts[0], "quota polling leaves with overview");
});

for (const mode of ["INCREMENTAL", "FULL"]) {
  test(`${mode} admission is guarded locally against same-tick duplicate submissions`, async (t) => {
    const writes = [];
    let release;
    const page = await consolePage(t, {
      async handle(req) {
        if (
          new URL(req.url()).pathname === "/api/v1/sync-tasks/a/run" &&
          req.method() === "POST"
        ) {
          writes.push(req.postDataJSON());
          await new Promise((resolve) => {
            release = resolve;
          });
          return {
            status: 409,
            json: { error: { code: "task_busy", message: "busy" } },
          };
        }
      },
    });
    await go(page, mode === "FULL" ? "tasks/a/sync" : "tasks");
    if (mode === "FULL")
      await page.getByLabel("扫描目录（相对任务根）").fill("/");
    const button = page
      .getByRole("button", {
        name: mode === "FULL" ? "扫描所选目录" : "运行增量",
        exact: true,
      })
      .first();
    const requested = page.waitForRequest(
      (req) =>
        req.method() === "POST" && req.url().endsWith("/sync-tasks/a/run"),
    );
    await button.evaluate((node) => {
      node.click();
      node.click();
    });
    await requested;
    assert(await button.isDisabled());
    assert.equal(writes.length, 1);
    assert.equal(writes[0].mode, mode);
    const independent = page.getByRole("button", {
      name: "运行增量",
      exact: true,
    });
    assert(
      await independent.nth(mode === "FULL" ? 0 : 1).isEnabled(),
      "other actions remain usable",
    );
    release();
    await page.getByRole("alert").filter({ hasText: "任务正在处理" }).waitFor();
    assert(
      await button.isEnabled(),
      "failed admission releases the local guard",
    );
  });
}

test("approval writes share a per-task guard while other tasks remain usable", async (t) => {
  const writes = [];
  let release;
  const page = await consolePage(t, {
    pending: [
      { id: "one", task_id: "a", file_id: "1", local_rel_path: "one.strm" },
      { id: "two", task_id: "b", file_id: "2", local_rel_path: "two.strm" },
    ],
    async handle(req) {
      if (req.url().endsWith("/pending-deletes/approve")) {
        writes.push(req.postDataJSON());
        await new Promise((resolve) => {
          release = resolve;
        });
        return {
          json: {
            resolved: ["one"],
            cancelled_reappeared: [],
            skipped_stale: [],
            left_pending: 0,
            aborted: null,
          },
        };
      }
    },
  });
  await go(page, "approvals");
  const movies = page.getByRole("region", { name: /电影/ });
  const series = page.getByRole("region", { name: /剧集/ });
  await movies.getByLabel("全选当前显示项").check();
  await series.getByLabel("全选当前显示项").check();
  await movies.getByRole("button", { name: "批准删除所选" }).click();
  const requested = page.waitForRequest((req) =>
    req.url().endsWith("/pending-deletes/approve"),
  );
  await confirmDialog(page);
  await requested;
  assert(
    await movies.getByRole("button", { name: "批准删除所选" }).isDisabled(),
  );
  assert(await movies.getByRole("button", { name: "驳回所选" }).isDisabled());
  assert(await series.getByRole("button", { name: "驳回所选" }).isEnabled());
  assert.equal(writes.length, 1);
  release();
  await page.getByRole("status").filter({ hasText: "已批准删除 1" }).waitFor();
});

test("approval deep links disclose their filter and reset pagination on task changes and clearing", async (t) => {
  const requests = [];
  const page = await consolePage(t, {
    handle(req) {
      const url = new URL(req.url());
      if (url.pathname !== "/api/v1/pending-deletes") return;
      requests.push(url.searchParams);
      const taskId = url.searchParams.get("task_id") || "a";
      return {
        json: Array.from(
          { length: url.searchParams.has("after") ? 1 : 201 },
          (_, i) => ({
            id: `${taskId}-${i}`,
            task_id: taskId,
            file_id: String(i),
            local_rel_path: `${taskId}-${i}.strm`,
          }),
        ),
      };
    },
  });
  await go(page, "approvals?task_id=a");
  await page.getByRole("status").filter({ hasText: "电影" }).waitFor();
  await page.getByRole("button", { name: "下一页审批" }).click();
  await page.waitForLoadState("networkidle");
  assert.equal(requests.at(-1).get("after"), "a-199");
  await page.getByLabel("按任务筛选", { exact: true }).selectOption("b");
  await page.waitForURL("**/#/approvals?task_id=b");
  await page.getByRole("status").filter({ hasText: "剧集" }).waitFor();
  await page.getByRole("region", { name: /剧集/ }).waitFor();
  await page.getByText("本页 200 项待审批", { exact: true }).waitFor();
  await page.getByText("驳回所选会保留本地文件", { exact: false }).waitFor();
  assert.equal(requests.at(-1).get("task_id"), "b");
  assert.equal(requests.at(-1).has("after"), false);
  assert(await page.getByRole("button", { name: "上一页审批" }).isDisabled());
  await page.getByRole("link", { name: "查看全部待审批" }).click();
  await page.getByRole("region", { name: /电影/ }).waitFor();
  assert.equal(requests.at(-1).has("task_id"), false);
  assert.equal(requests.at(-1).has("after"), false);
  assert.equal(
    await page.getByRole("link", { name: "查看全部待审批" }).count(),
    0,
  );
});

test("numeric drafts can remain empty through polling and still submit typed numbers", async (t) => {
  const acct = account("acct", "115"),
    currentTask = task("a", "电影"),
    warm = prewarm();
  const writes = [];
  const page = await consolePage(t, {
    clock: true,
    extra: { "/api/v1/accounts": [acct], "/api/v1/sync-tasks": [currentTask] },
    handle(req) {
      if (!["PUT", "PATCH"].includes(req.method())) return;
      const body = req.postDataJSON();
      writes.push(body);
      if (req.url().endsWith("/accounts/acct")) {
        acct.limits.list_qps = body.list_qps;
        return { json: acct };
      }
      if (req.url().endsWith("/prewarm")) {
        warm.config = body;
        return { json: warm };
      }
      Object.assign(currentTask, body);
      return { json: currentTask };
    },
  });
  await go(page, "accounts/acct/settings");
  await page.getByText("高级配额与冷却参数", { exact: true }).click();
  const rate = page.getByLabel("目录列举速率（次/秒）", { exact: true });
  await rate.fill("");
  await page.clock.runFor(10001);
  assert.equal(await rate.inputValue(), "");
  await rate.fill("2.5");
  await page.getByRole("button", { name: "保存设置", exact: true }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "账号设置已保存" })
    .waitFor();
  assert.equal(writes.at(-1).list_qps, 2.5);
  await go(page, "tasks/a/settings");
  await page
    .getByText("高级设置 · 同步过滤、元数据与删除保护", { exact: true })
    .click();
  const budget = page.getByLabel("视频 · 数量上限", { exact: true });
  await budget.fill("");
  await page.clock.runFor(10001);
  assert.equal(await budget.inputValue(), "");
  await budget.fill("0");
  await page.getByLabel("视频 · 比例规则起算数量", { exact: true }).fill("0");
  await page.getByRole("button", { name: "保存任务", exact: true }).click();
  await page.getByRole("status").filter({ hasText: "任务已保存" }).waitFor();
  assert.equal(writes.at(-1).delete_budget.video.max_count, 0);
  assert.equal(typeof writes.at(-1).soft_delete_scans, "number");
  assert.equal("id" in writes.at(-1), false);
  await go(page, "tasks/a/media");
  const interval = page.getByLabel("探测间隔（秒）", { exact: true });
  await interval.fill("");
  await page.clock.runFor(10001);
  assert.equal(await interval.inputValue(), "");
  await interval.fill("90");
  await page.getByRole("button", { name: "保存预热设置", exact: true }).click();
  await page
    .getByRole("status")
    .filter({ hasText: "预热设置已保存" })
    .waitFor();
  assert.equal(writes.at(-1).interval_secs, 90);
});

test("event QR failures show a safe reason, stop polling and clear on a new session", async (t) => {
  let session = 0,
    polls = 0;
  const page = await consolePage(t, {
    clock: true,
    extra: { "/api/v1/accounts": [account("acct", "115")] },
    handle(req) {
      const path = new URL(req.url()).pathname;
      if (path === "/api/v1/accounts/acct/events/qr")
        return {
          json: {
            session_id: "qr-" + ++session,
            qrcode: "test-qr",
            expires_in: 240,
          },
        };
      if (path.startsWith("/api/v1/accounts/acct/events/qr/")) {
        ++polls;
        return {
          json:
            session === 1
              ? { status: "failed", error: "扫码账号与当前 OpenAPI 账号不一致" }
              : { status: "authorized", error: null },
        };
      }
    },
  });
  await go(page, "accounts/acct/auth");
  await page.getByLabel("自动刷新", { exact: true }).selectOption("0");
  const start = page.getByRole("button", {
    name: "扫码授权事件同步",
    exact: true,
  });
  await start.click();
  await page.getByLabel("115 事件授权二维码", { exact: true }).waitFor();
  await page.clock.runFor(2001);
  await page
    .getByRole("alert")
    .filter({ hasText: "扫码账号与当前 OpenAPI 账号不一致" })
    .waitFor();
  assert.equal(
    await page.getByLabel("115 事件授权二维码", { exact: true }).count(),
    0,
  );
  const stopped = polls;
  await page.clock.runFor(10001);
  assert.equal(polls, stopped);
  await start.click();
  await page.getByLabel("115 事件授权二维码", { exact: true }).waitFor();
  assert.equal(
    await page
      .getByText("扫码账号与当前 OpenAPI 账号不一致", { exact: true })
      .count(),
    0,
  );
  await page.clock.runFor(2001);
  await page
    .getByRole("status")
    .filter({ hasText: "事件授权已完成" })
    .waitFor();
  assert.equal(
    polls,
    stopped + 1,
    "QR workflow remains active when global refresh is disabled",
  );
});

test("admin 401 cancels an open confirmation and restores an unobstructed login", async (t) => {
  let expired = false,
    deletes = 0;
  const page = await consolePage(t, {
    clock: true,
    handle(req) {
      if (req.method() === "DELETE") ++deletes;
      if (expired && new URL(req.url()).pathname === "/api/v1/overview")
        return {
          status: 401,
          json: { error: { code: "unauthorized", message: "expired" } },
        };
    },
  });
  await go(page, "tasks/a/settings");
  while (await page.getByRole("button", { name: "关闭提示", exact: true }).count()) await page.getByRole("button", { name: "关闭提示", exact: true }).first().click();
  await page.getByRole("button", { name: "删除任务", exact: true }).click();
  await page.getByRole("dialog").waitFor();
  expired = true;
  await page.clock.runFor(10001);
  await page.getByLabel("管理员令牌").waitFor();
  assert.equal(await page.getByRole("dialog").count(), 0);
  assert.equal(deletes, 0);
  await page.getByLabel("管理员令牌").fill("next-token");
  assert.equal(await page.getByLabel("管理员令牌").inputValue(), "next-token");
});

const logFixture = (fields = {}) => ({
  id: "019b0000-0000-7000-8000-000000000001", node_id: "core", at: "2026-12-04T09:00:00Z",
  level: "INFO", kind: "playback", target: "vane_proxy::access", message: "playback_access",
  fields: { action: "redirect", reason: "direct_play", status: "302", elapsed_ms: "12.5" }, omitted_fields: 0,
  ...fields,
});
const logResponse = (items = [logFixture()], fields = {}) => ({
  items, next_before: null, scope: "recent_memory", sources: [
    { node_id: "core", local: true, stale: false, capacity: 2000, last_report_at: null },
    { node_id: "edge-a", local: false, stale: true, capacity: 200, last_report_at: "2026-12-04T08:00:00Z" },
  ], ...fields,
});

test("logs are independent from run history with server filters pagination and safe rendering", async (t) => {
  const requests = [];
  const page = await consolePage(t, { handle(req) {
    const url = new URL(req.url());
    if (url.pathname !== "/api/v1/logs") return;
    requests.push(url.searchParams.toString());
    if (url.searchParams.has("before")) return { json: logResponse([logFixture({ id: "older", message: "older event" })]) };
    if (url.searchParams.has("q")) return { json: logResponse([]) };
    return { json: logResponse([logFixture(), logFixture({ id:"service", kind:"service", level:"WARN", message:"<img src=x onerror=alert(1)>", target:"vane_server::scheduler", fields:{task:"a"}, omitted_fields:2 })], { next_before:"cursor-1" }) };
  }});
  await go(page, "logs");
  await page.getByRole("heading", {name:"日志", exact:true}).waitFor();
  await page.getByText("playback_access", {exact:true}).waitFor();
  assert.equal(await page.getByRole("list", {name:"日志列表"}).locator("li").count(), 2);
  assert.equal(await page.locator('img[src="x"]').count(), 0);
  await page.getByText("上报超时，内容可能过期", {exact:true}).waitFor();
  await page.getByRole("button", {name:"更早日志",exact:true}).click();
  await page.getByText("older event", {exact:true}).waitFor();
  assert.equal(new URLSearchParams(requests.at(-1)).get("before"), "cursor-1");
  await page.getByLabel("日志类型", {exact:true}).selectOption("playback");
  await page.getByText("playback_access", {exact:true}).waitFor();
  assert.equal(new URLSearchParams(requests.at(-1)).has("before"), false);
  await page.getByLabel("最低级别", {exact:true}).selectOption("WARN");
  await page.getByLabel("日志节点", {exact:true}).selectOption("edge-a");
  await page.getByLabel("关键词", {exact:true}).fill("status=401");
  await page.getByRole("button", {name:"搜索日志",exact:true}).click();
  await page.getByText("当前缓存没有符合条件的日志。", {exact:false}).waitFor();
  const query = new URLSearchParams(requests.at(-1));
  assert.equal(query.get("kind"), "playback");
  assert.equal(query.get("level"), "WARN");
  assert.equal(query.get("node_id"), "edge-a");
  assert.equal(query.get("q"), "status=401");
  await page.getByRole("button", {name:"重置筛选",exact:true}).click();
  await page.getByText("playback_access", {exact:true}).waitFor();
  assert.equal(await page.getByLabel("关键词", {exact:true}).inputValue(), "");
  await mkdir(new URL("../../target/web-logs-review/", import.meta.url), {recursive:true});
  for (const width of [390,1440]) {
    await page.setViewportSize({width,height:1000});
    for (const theme of ["light","dark"]) {
      if (width === 390) await page.getByRole("button", {name:"打开导航"}).click();
      await page.getByLabel("外观", {exact:true}).selectOption(theme);
      if (width === 390) await page.getByRole("button", {name:"打开导航"}).click();
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      await page.screenshot({path:new URL(`../../target/web-logs-review/logs-${width}-${theme}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
    }
  }
});

test("logs pause polling retain last snapshot on failure and clear on admin expiry", async (t) => {
  let count = 0, failure = false, expired = false;
  const page = await consolePage(t, { clock:true, handle(req) {
    if (new URL(req.url()).pathname !== "/api/v1/logs") return;
    count++;
    if (expired) return {status:401,json:{error:{code:"unauthorized",message:"expired"}}};
    if (failure) return {status:503,json:{error:{code:"unavailable",message:"try again"}}};
    return {json:logResponse()};
  }});
  await go(page,"logs");
  await page.getByText("playback_access", {exact:true}).waitFor();
  await page.getByRole("button",{name:"暂停自动刷新",exact:true}).click();
  const paused = count;
  await page.clock.runFor(10001);
  assert.equal(count,paused);
  failure = true;
  await page.getByRole("button",{name:"刷新",exact:true}).click();
  await page.getByRole("alert").filter({hasText:"日志读取失败"}).waitFor();
  await page.getByText("playback_access", {exact:true}).waitFor();
  failure = false;
  expired = true;
  await page.getByRole("button",{name:"恢复自动刷新",exact:true}).click();
  await page.clock.runFor(10001);
  await page.getByLabel("管理员令牌").waitFor();
  assert.equal(await page.getByText("playback_access", {exact:true}).count(),0);
  const stopped = count;
  await page.clock.runFor(30001);
  assert.equal(count,stopped);
});

const playbackFailure = (id = "failure-1", fields = {}) => ({
  id, node_id: "edge-a", at: "2026-12-05T03:00:00Z", status: 429, stage: "quota",
  reason: "link_rate_limited", action: "resolve", listener: "client", kind: "stream", method: "GET",
  server_id: "s2", task_id: "b", elapsed_ms: 12.5, ...fields,
});
const failurePage = (items = [playbackFailure()], fields = {}) => ({
  items, next_before: null, scope: "recent_memory", as_of: "2026-12-05T03:10:00Z", window_start: "2026-12-05T02:10:00Z",
  sources: logResponse().sources,
  summary: { failures: 7, affected_nodes: 2, affected_servers: 1, affected_tasks: 1, by_stage: { quota: 5, mapping: 2 }, by_status: { "429": 5, "404": 2 }, latest_at: "2026-12-05T03:00:00Z" },
  ...fields,
});
const diagnosticServers = () => [
  { id: "s", name: "媒体服务器 A", server_kind: "EMBY", enabled: true, upstream_url: "http://emby:8096", route_host: "a.test", path_prefix_map: [] },
  { id: "s2", name: "媒体服务器 B", server_kind: "JELLYFIN", enabled: true, upstream_url: "http://jellyfin:8096", route_host: "b.test", path_prefix_map: [] },
];

test("playback failure diagnostics filter complete cached summaries and link to scoped troubleshooting", async (t) => {
  const requests = [], logReads = [], fileReads = [], writes = [];
  const page = await consolePage(t, { extra: {
    "/api/v1/media-servers": diagnosticServers(),
    "/api/v1/sync-tasks/b/servers": [{ media_server_id: "s" }, { media_server_id: "s2" }],
    "/api/v1/sync-tasks/b/diagnostic-samples": [],
  }, handle(req) {
    const url = new URL(req.url());
    if (req.method() !== "GET") writes.push(url.pathname);
    if (url.pathname === "/api/v1/playback-failures") {
      requests.push(url.searchParams.toString());
      if (url.searchParams.has("before")) return { json: failurePage([playbackFailure("older", { status: 502, stage: "upstream", reason: "resolver_upstream" })]) };
      const filtered = ["node_id", "server_id", "task_id", "stage", "status", "listener"].some((key) => url.searchParams.has(key));
      return { json: failurePage(filtered ? [playbackFailure()] : [playbackFailure(), playbackFailure("unlinked", { node_id: "core", server_id: null, task_id: null, status: 404, stage: "mapping", reason: "file_not_found", listener: "internal", elapsed_ms: null })], { next_before: "cursor-1" }) };
    }
    if (url.pathname === "/api/v1/logs") { logReads.push(url.searchParams); return { json: logResponse([logFixture({ fields: { task_id: "b", status: "429" } })]) }; }
    if (url.pathname === "/api/v1/media-files") { fileReads.push(url.searchParams); return { json: { items: [], next: null } }; }
  }});
  await go(page, "playback");
  await page.getByRole("heading", { name: "播放诊断", exact: true }).waitFor();
  await page.getByText("取链受到限流或冷却限制", { exact: true }).waitFor();
  const total = page.getByText("缓存失败请求", { exact: true }).locator("..");
  assert.equal(await total.getByText("7", { exact: true }).count(), 1);
  await page.getByText("未关联媒体服务器", { exact: true }).waitFor();
  assert.equal(await page.getByText("Vane 发出 302 后", { exact: false }).isVisible(), false);
  await page.getByText("统计范围与限制说明", { exact: true }).click();
  await page.getByText("Vane 发出 302 后", { exact: false }).waitFor();
  await page.getByText("统计范围与限制说明", { exact: true }).click();
  await page.getByText("节点 edge-a 上报超时", { exact: false }).waitFor();
  await page.getByRole("button", { name: "更早失败", exact: true }).click();
  await page.getByText("取链上游请求未完成", { exact: true }).waitFor();
  assert.equal(new URLSearchParams(requests.at(-1)).get("before"), "cursor-1");
  assert.equal(await total.getByText("7", { exact: true }).count(), 1, "summary is not recomputed from this page's single row");
  await page.getByLabel("诊断代理节点", { exact: true }).selectOption("edge-a");
  await page.getByLabel("诊断媒体服务器", { exact: true }).selectOption("s2");
  await page.getByLabel("诊断同步任务", { exact: true }).selectOption("b");
  await page.getByLabel("诊断失败阶段", { exact: true }).selectOption("quota");
  assert.equal(await page.getByRole("button", { name: "限流与配额（5）", exact: true }).getAttribute("aria-pressed"), "true");
  await page.getByLabel("诊断 HTTP 状态", { exact: true }).selectOption("429");
  await page.getByLabel("诊断请求入口", { exact: true }).selectOption("client");
  const refreshed = page.waitForResponse((r) => new URL(r.url()).pathname === "/api/v1/playback-failures" && new URL(r.url()).searchParams.get("minutes") === "15");
  await page.getByLabel("诊断时间窗口", { exact: true }).selectOption("15"); await refreshed;
  const query = new URLSearchParams(requests.at(-1));
  for (const [key, value] of Object.entries({ minutes: "15", node_id: "edge-a", server_id: "s2", task_id: "b", stage: "quota", status: "429", listener: "client", limit: "50" })) assert.equal(query.get(key), value);
  assert.equal(query.has("before"), false);
  await page.getByRole("link", { name: "查看相关日志", exact: true }).click();
  await page.getByText("playback_access", { exact: true }).waitFor();
  assert.equal(await page.getByLabel("日志类型", { exact: true }).inputValue(), "playback");
  assert.equal(await page.getByLabel("日志节点", { exact: true }).inputValue(), "edge-a");
  assert.equal(await page.getByLabel("关键词", { exact: true }).inputValue(), "task_id=b");
  assert.equal(logReads.at(-1).get("q"), "task_id=b");
  await go(page, "playback");
  await page.getByRole("link", { name: "进入部署自检", exact: true }).click();
  await page.getByRole("button", { name: "运行自检", exact: true }).waitFor();
  assert.equal(await page.getByLabel("自检任务", { exact: true }).inputValue(), "b");
  assert.equal(await page.getByLabel("自检媒体服务器", { exact: true }).inputValue(), "s2");
  assert.deepEqual(writes, [], "navigation never runs diagnostics or repair automatically");
  await go(page, "playback");
  const filesLoaded = page.waitForResponse((r) => new URL(r.url()).pathname === "/api/v1/media-files" && new URL(r.url()).searchParams.get("task_id") === "b");
  await page.getByRole("link", { name: "文件检查与修复", exact: true }).click();
  await filesLoaded;
  await page.getByLabel("文件所属任务").waitFor();
  assert.equal(await page.getByLabel("文件所属任务").inputValue(), "b");
  assert.equal(fileReads.at(-1).get("task_id"), "b");
  assert.deepEqual(writes, []);
  await go(page, "playback");
  await page.getByText("取链受到限流或冷却限制", { exact: true }).waitFor();
  await mkdir(new URL("../../target/web-playback-review/", import.meta.url), { recursive: true });
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: 1000 });
    for (const theme of ["light", "dark"]) {
      if (width === 390) await page.getByRole("button", { name: "打开导航" }).click();
      await page.getByLabel("外观", { exact: true }).selectOption(theme);
      if (width === 390) await page.getByRole("button", { name: "打开导航" }).click();
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth), false);
      await page.screenshot({ path: new URL(`../../target/web-playback-review/failures-${width}-${theme}.png`, import.meta.url).pathname, fullPage: true, animations: "disabled" });
    }
  }
});

test("playback failure diagnostics pause retain stale results and clear on admin expiry", async (t) => {
  let count = 0, failure = false, expired = false;
  const page = await consolePage(t, { clock: true, handle(req) {
    if (new URL(req.url()).pathname !== "/api/v1/playback-failures") return;
    count++;
    if (expired) return { status: 401, json: { error: { code: "unauthorized", message: "expired" } } };
    if (failure) return { status: 503, json: { error: { code: "unavailable", message: "try again" } } };
    return { json: failurePage() };
  }});
  await go(page, "playback");
  await page.getByText("取链受到限流或冷却限制", { exact: true }).waitFor();
  await page.getByRole("button", { name: "暂停自动刷新", exact: true }).click();
  const paused = count; await page.clock.runFor(10001); assert.equal(count, paused);
  failure = true;
  await page.getByRole("button", { name: "刷新诊断", exact: true }).click();
  await page.getByRole("alert").filter({ hasText: "诊断读取失败" }).waitFor();
  await page.getByText("取链受到限流或冷却限制", { exact: true }).waitFor();
  failure = false; expired = true;
  await page.getByRole("button", { name: "恢复自动刷新", exact: true }).click();
  await page.clock.runFor(10001);
  await page.getByLabel("管理员令牌").waitFor();
  assert.equal(await page.getByText("取链受到限流或冷却限制", { exact: true }).count(), 0);
  const stopped = count; await page.clock.runFor(30001); assert.equal(count, stopped);
});

test("playback failure diagnostics handle empty caches and missing entities without unsafe actions", async (t) => {
  let empty = false;
  const servers = diagnosticServers(); servers[1].name = "媒体 <img src=x onerror=alert(1)>";
  const page = await consolePage(t, { extra: { "/api/v1/media-servers": servers }, handle(req) {
    if (new URL(req.url()).pathname === "/api/v1/playback-failures") return { json: empty
      ? failurePage([], { summary: { failures: 0, affected_nodes: 0, affected_servers: 0, affected_tasks: 0, by_stage: {}, by_status: {}, latest_at: null } })
      : failurePage([playbackFailure("unknown", { server_id: "deleted", task_id: "removed", stage: "unknown", reason: null, elapsed_ms: null }), playbackFailure()]) };
  }});
  await go(page, "playback");
  await page.getByText("名称未知（deleted）", { exact: true }).waitFor();
  await page.getByText("失败原因未记录", { exact: true }).waitFor();
  assert.equal(await page.locator('img[src="x"]').count(), 0);
  const unknown = page.getByRole("list", { name: "近期失败请求" }).locator("li").first();
  assert.equal(await unknown.getByRole("link").count(), 1, "unresolved identities only offer logs");
  empty = true;
  await page.getByRole("button", { name: "刷新诊断", exact: true }).click();
  await page.getByText("缓存中暂无符合条件的失败请求。", { exact: false }).waitFor();
  assert.equal(await page.getByRole("list", { name: "近期失败请求" }).locator("li").count(), 0);
});

test("playback diagnostic deep links never substitute a different task or bound instance", async (t) => {
  let writes = 0;
  const page = await consolePage(t, { extra: {
    "/api/v1/media-servers": diagnosticServers(),
    "/api/v1/sync-tasks/b/servers": [{ media_server_id: "s2" }],
    "/api/v1/sync-tasks/b/diagnostic-samples": [],
  }, handle(req) { if (req.method() !== "GET") writes++; } });
  await go(page, "operations?task_id=b&media_server_id=s2");
  await page.waitForFunction(() => document.querySelector('[aria-label="自检媒体服务器"]')?.value === "s2");
  assert.equal(await page.getByLabel("自检任务", { exact: true }).inputValue(), "b");
  await go(page, "operations?task_id=b&media_server_id=s");
  await page.getByText("播放请求关联的媒体服务器未绑定该任务", { exact: false }).waitFor();
  assert.equal(await page.getByLabel("自检任务", { exact: true }).inputValue(), "b");
  assert.equal(await page.getByLabel("自检媒体服务器", { exact: true }).inputValue(), "");
  assert.equal(await page.getByRole("button", { name: "运行自检", exact: true }).isDisabled(), true);
  await go(page, "operations?task_id=removed&media_server_id=s2");
  await page.getByText("先创建或选择一个同步任务。", { exact: true }).waitFor();
  assert.equal(await page.getByLabel("自检任务", { exact: true }).inputValue(), "removed");
  assert.equal(await page.getByRole("button", { name: "运行自检", exact: true }).count(), 0);
  assert.equal(writes, 0);
});

test("global 115 settings preserve drafts and save App IDs as exact strings", async (t) => {
  let settings = { app_id: "100197369", source: "database" }, saved;
  const page = await consolePage(t, { clock: true, handle(req) {
    if (new URL(req.url()).pathname !== "/api/v1/settings/115") return;
    if (req.method() === "PUT") { saved = req.postDataJSON(); settings = { ...settings, ...saved, source: "database" }; }
    if (req.method() === "DELETE") settings = { app_id: null, source: "unconfigured" };
    return { json: settings };
  }});
  await go(page, "settings");
  const input = page.getByLabel("115 App ID", { exact: true });
  await input.fill("18446744073709551615");
  await page.clock.runFor(11000);
  assert.equal(await input.inputValue(), "18446744073709551615");
  await page.getByRole("button", { name: "保存 App ID", exact: true }).click();
  await page.getByRole("status").filter({ hasText: "115 App ID 已保存" }).waitFor();
  assert.deepEqual(saved, { app_id: "18446744073709551615" });
  await page.getByText("当前状态：已配置", { exact: false }).waitFor();
  await page.getByRole("button", { name: "清除 App ID", exact: true }).click();
  await page.getByRole("button", { name: "取消", exact: true }).click();
  assert.equal(settings.source, "database");
  await page.getByRole("button", { name: "清除 App ID", exact: true }).click();
  await page.getByRole("button", { name: "确认", exact: true }).click();
  await page.waitForFunction(() => document.querySelector('input[inputmode="numeric"]')?.value === "");
  assert.equal(settings.source, "unconfigured");
  assert.equal(await page.getByRole("button", { name: "清除 App ID", exact: true }).count(), 0);
});

test("missing global App ID guides account creation to settings without starting authorization", async (t) => {
  let starts = 0;
  const page = await consolePage(t, { extra: { "/api/v1/settings/115": { app_id: null, source: "unconfigured" } }, handle(req) {
    if (req.url().endsWith("/device-code") || req.url().endsWith("/combined-auth")) { starts++; return { status: 500 }; }
  }});
  await go(page, "accounts");
  await page.getByRole("button", { name: "添加 115 账号", exact: true }).click();
  await page.getByText("请先在全局设置中配置 115 App ID。", { exact: false }).waitFor();
  assert.equal(await page.getByRole("button", { name: "生成授权二维码", exact: true }).isDisabled(), true);
  await page.getByRole("link", { name: "前往全局设置", exact: true }).click();
  await page.getByLabel("115 App ID", { exact: true }).waitFor();
  assert.equal(starts, 0);
});

test("115 account summaries defer identity and quota reads to details", async (t) => {
  let reads = 0, writes = 0;
  const profile = { user: { user_id: "18446744073709551615", nickname: "昵称与别名不同", is_vip: true, vip_label: "年费VIP", vip_expires_at: "2027-12-03T00:00:00Z", total_bytes: "1099511627776", used_bytes: "0", remaining_bytes: "1099511627776" }, updated_at: "2026-12-04T10:00:00Z", error: null };
  const page = await consolePage(t, { clock: true, extra: { "/api/v1/accounts": [account("acct", "家庭 115"), account("unknown", "备用账号")] }, handle(req) {
    if (req.url().endsWith("/accounts/acct/profile")) {
      if (req.method() === "POST") { writes++; profile.error = "115 资料暂时无法更新，请稍后重试或检查账号授权"; } else reads++;
      return { json: profile };
    }
    if (req.url().endsWith("/accounts/unknown/profile")) return { json: { user: { user_id: "123", nickname: null, is_vip: null, vip_label: null }, updated_at: "2026-12-04T10:00:00Z", error: null } };
  }});
  await go(page, "accounts");
  const summary = page.getByRole("article", { name: "账号 家庭 115" });
  await summary.waitFor();
  await page.clock.runFor(21000);
  assert.equal(reads, 0, "account summaries never request cloud profiles");
  assert.equal(await page.getByRole("region", { name: "115 云下载配额" }).count(), 0);
  for (const name of ["概览", "云下载", "授权", "设置"]) await summary.getByRole("link", { name, exact: true }).waitFor();
  await summary.getByRole("link", { name: "概览", exact: true }).click();
  const card = page.locator("section").filter({ has: page.getByRole("heading", { name: "115 账号资料", exact: true }) });
  await card.getByText("昵称与别名不同", { exact: true }).waitFor();
  for (const pattern of [/18446744073709551615/, /年费VIP/, /0 B/, /1 TiB/]) assert.match(await card.textContent(), pattern);
  await page.clock.runFor(21000);
  assert.equal(reads, 1, "detail polling does not probe cloud profiles");
  await card.getByRole("button", { name: "刷新资料" }).click();
  await card.getByRole("alert").waitFor();
  assert.equal(writes, 1);
  assert.match(await card.getByRole("alert").textContent(), /上次成功读取/);
  await card.getByText("昵称与别名不同", { exact: true }).waitFor();
  await go(page, "accounts/unknown/overview");
  await page.getByText("会员信息未知", { exact: true }).waitFor();
  assert.doesNotMatch(await card.textContent(), /普通会员|年费VIP/);
  await page.getByText("此账号尚未关联同步任务。", { exact: true }).waitFor();
  assert.equal(await page.getByRole("link", { name: "新建同步任务" }).getAttribute("href"), "#/tasks/new?account_id=unknown");
  await go(page, "accounts");
  await mkdir(new URL("../../target/web-account-review/", import.meta.url), { recursive: true });
  for (const width of [390, 1440]) {
    await page.setViewportSize({width, height:1000});
    for (const theme of ["light", "dark"]) {
      if (width === 390) await page.getByRole("button", { name: "打开导航" }).click();
      await page.getByLabel("外观", { exact: true }).selectOption(theme);
      if (width === 390) await page.getByRole("button", { name: "打开导航" }).click();
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      await page.screenshot({path:new URL(`../../target/web-account-review/accounts-${width}-${theme}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
    }
  }
});

test("115 cloud download quota is independent precise and preserves stale snapshots", async (t) => {
  let reads = 0, writes = 0, profiles = 0;
  const quota = { quota: {
    count: "18446744073709551615", used: "0", surplus: "9007199254740993",
    package: [{ name: "会员云下载额度", count: "100", used: "30", surplus: "70", expire_info: [
      { surplus: "20", expires_at: "2027-01-01T00:00:00Z" }, { surplus: "50", expires_at: null },
    ] }],
  }, updated_at: "2026-12-04T10:00:00Z", error: null };
  const a = { ...account("acct", "家庭 115"), events: { enabled: false, issue_code: "AUTH_REQUIRED" } };
  const page = await consolePage(t, { clock: true, extra: { "/api/v1/accounts": [a] }, handle(req) {
    if (req.url().endsWith("/accounts/acct/profile")) {
      profiles++;
      return { json: { user: null, updated_at: null, error: "资料接口暂时不可用" } };
    }
    if (req.url().endsWith("/accounts/acct/offline-quota")) {
      if (req.method() === "POST") { writes++; quota.error = "115 云下载配额暂时无法更新，请稍后重试或检查 OpenAPI 授权"; }
      else reads++;
      return { json: quota };
    }
  }});
  await go(page, "accounts");
  await page.getByRole("article", { name: "账号 家庭 115" }).waitFor();
  assert.equal(reads, 0);
  assert.equal(profiles, 0);
  await go(page, "accounts/acct/overview");
  const panel = page.getByRole("region", { name: "115 云下载配额" });
  await panel.getByText("18446744073709551615 次", { exact: true }).waitFor();
  await panel.getByText("9007199254740993 次", { exact: true }).waitFor();
  await panel.getByText("0 次", { exact: true }).waitFor();
  await panel.locator("summary").click();
  await panel.getByText("会员云下载额度", { exact: true }).waitFor();
  assert.match(await panel.textContent(), /剩余 20 次.*2027/);
  assert.match(await panel.textContent(), /剩余 50 次 · 到期时间未知/);
  assert.match(await panel.textContent(), /事件 Cookie 失效不影响查询/);
  await page.clock.runFor(21000);
  assert.equal(reads, 1, "normal account polling does not refresh quota");
  assert.equal(profiles, 1);
  await panel.getByRole("button", { name: "刷新云下载配额" }).click();
  await panel.getByRole("alert").waitFor();
  assert.equal(writes, 1);
  assert.equal(profiles, 1, "quota refresh cannot re-probe identity");
  assert.match(await panel.getByRole("alert").textContent(), /显示上次成功读取的配额/);
  await panel.getByText("9007199254740993 次", { exact: true }).waitFor();
  await mkdir(new URL("../../target/web-quota-review/", import.meta.url), { recursive: true });
  for (const width of [390, 1440]) {
    await page.setViewportSize({ width, height: 1000 });
    for (const theme of ["light", "dark"]) {
      if (width === 390) await page.getByRole("button", { name: "打开导航" }).click();
      await page.getByLabel("外观", { exact: true }).selectOption(theme);
      if (width === 390) await page.getByRole("button", { name: "打开导航" }).click();
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      await page.screenshot({ path: new URL(`../../target/web-quota-review/quota-${width}-${theme}.png`, import.meta.url).pathname, fullPage: true, animations: "disabled" });
    }
  }
});

test("115 cloud quota distinguishes zero unknown and first-read failure on account details", async (t) => {
  let writes = 0;
  const quota = { quota: null, updated_at: null, error: "OpenAPI 暂时不可用" };
  const a = account("acct", "家庭 115");
  const page = await consolePage(t, { extra: { "/api/v1/accounts": [a] }, handle(req) {
    if (req.url().endsWith("/accounts/acct/profile")) return { json: { user: null, updated_at: null, error: null } };
    if (req.url().endsWith("/accounts/acct/offline-quota")) {
      if (req.method() === "POST") {
        writes++;
        quota.quota = { count: "0", used: null, surplus: "0", package: [] };
        quota.updated_at = "2026-12-04T11:00:00Z"; quota.error = null;
      }
      return { json: quota };
    }
  }});
  await go(page, "accounts/acct");
  const panel = page.getByRole("region", { name: "115 云下载配额" });
  await panel.getByRole("alert").waitFor();
  assert.equal(await panel.getByText("未知", { exact: true }).count(), 3);
  assert.doesNotMatch(await panel.textContent(), /0 次|上次成功/);
  await panel.getByRole("button", { name: "刷新云下载配额" }).click();
  await panel.getByText("115 未返回套餐明细", { exact: true }).waitFor();
  assert.equal(writes, 1);
  assert.equal(await panel.getByText("0 次", { exact: true }).count(), 2);
  assert.equal(await panel.getByText("未知", { exact: true }).count(), 1);
  assert.equal(await panel.getByRole("alert").count(), 0);
});

const combinedPath = "/api/v1/accounts/115/combined-auth";
const combined = (fields = {}) => ({session_id:"dual-1",app_id:"100197369",state:"pending",qrcode_content:"https://115.com/cookie-scan",expires_at:new Date(Date.now()+600000).toISOString(),cookie_ready:false,openapi_ready:false,can_retry:false,error:null,error_code:null,account_id:null,...fields});
async function startCombined(page) {
  await go(page,"accounts");
  await page.getByRole("button",{name:"添加 115 账号",exact:true}).click();
  assert.equal(await page.getByLabel("授权方式",{exact:true}).inputValue(),"combined");
  await page.getByLabel("授权账号名称",{exact:true}).fill("家庭账号");
  await page.getByRole("button",{name:"生成授权二维码",exact:true}).click();
}

test("single scan displays one QR and retries partial authorization before reporting success",async(t)=>{
  let view=combined(),starts=0,retries=0;
  const page=await consolePage(t,{handle(req){
    const path=new URL(req.url()).pathname;
    if(path===combinedPath){starts++;return {json:view};}
    if(path.startsWith(combinedPath+"/")){
      if(path.endsWith("/retry")){retries++;view=combined({state:"saving",qrcode_content:null,cookie_ready:true,openapi_ready:true});}
      return {json:view};
    }
  }});
  await startCombined(page);
  await page.getByLabel("115 一次扫码授权二维码",{exact:true}).waitFor();
  await mkdir(new URL("../../target/web-single-scan-review/",import.meta.url),{recursive:true});
  for(const width of [390,1440])for(const theme of ["light","dark"]){
    await page.setViewportSize({width,height:900});
    await page.evaluate(theme=>document.documentElement.dataset.theme=theme,theme);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
    await page.screenshot({path:new URL(`../../target/web-single-scan-review/scan-${width}-${theme}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
  }
  view=combined({state:"partial",qrcode_content:null,cookie_ready:true,can_retry:true,error:"OpenAPI 授权未完成"});
  await page.getByRole("button",{name:"重试 OpenAPI 授权",exact:true}).waitFor();
  assert.equal(await page.getByLabel("115 一次扫码授权二维码",{exact:true}).count(),0);
  assert.equal(await page.getByRole("dialog").count(),1);
  await page.getByRole("button",{name:"重试 OpenAPI 授权",exact:true}).click();
  await page.getByText("正在保存授权，请稍候",{exact:true}).waitFor();
  assert.equal(await page.getByLabel("授权方式",{exact:true}).isDisabled(),true);
  assert.equal(await page.getByRole("button",{name:"取消本次授权",exact:true}).isDisabled(),true);
  await page.getByRole("button",{name:"关闭",exact:true}).click();
  assert.equal(await page.getByRole("dialog").count(),1);
  view=combined({state:"authorized",qrcode_content:null,cookie_ready:true,openapi_ready:true,account_id:"acct"});
  await page.getByRole("dialog").waitFor({state:"hidden"});
  await page.getByRole("status").filter({hasText:"OpenAPI 与事件授权已完成"}).waitFor();
  assert.equal(starts,1);assert.equal(retries,1);
  assert.equal(await page.evaluate(()=>Object.keys(localStorage).filter(k=>k!=="vane_theme").length),0);
});

test("single scan cancels on mode switch and discards delayed polling results",async(t)=>{
  let cancelled=0,release;let polling=false;
  const page=await consolePage(t,{handle:async(req)=>{
    const path=new URL(req.url()).pathname;
    if(path===combinedPath)return {json:combined()};
    if(path.startsWith(combinedPath+"/")){
      if(req.method()==="DELETE"){cancelled++;return {json:combined({state:"cancelled",qrcode_content:null})};}
      polling=true;await new Promise(resolve=>release=resolve);
      return {json:combined({state:"authorized",qrcode_content:null,account_id:"acct"})};
    }
  }});
  await startCombined(page);
  await page.getByLabel("115 一次扫码授权二维码",{exact:true}).waitFor();
  for(let i=0;i<50&&!polling;i++)await new Promise(r=>setTimeout(r,20));
  assert.equal(polling,true);
  await page.getByLabel("授权方式",{exact:true}).selectOption("openapi");
  release();
  await page.getByRole("button",{name:"生成授权二维码",exact:true}).waitFor();
  assert.equal(cancelled,1);
  assert.equal(await page.getByRole("dialog").count(),1);
  assert.equal(await page.getByLabel("115 一次扫码授权二维码",{exact:true}).count(),0);
  assert.equal(await page.getByRole("status").filter({hasText:"OpenAPI 与事件授权已完成"}).count(),0);
});

test("single scan shows invalid App ID guidance and offers settings instead of retrying the old application",async(t)=>{
  let view=combined(),retries=0;
  const page=await consolePage(t,{handle(req){
    const path=new URL(req.url()).pathname;
    if(path===combinedPath)return {json:view};
    if(path.startsWith(combinedPath+"/")){
      if(path.endsWith("/retry"))retries++;
      return {json:view};
    }
  }});
  await startCombined(page);
  await page.getByLabel("115 一次扫码授权二维码",{exact:true}).waitFor();
  view=combined({state:"partial",qrcode_content:null,cookie_ready:true,can_retry:false,error_code:"app_id_invalid",error:"115 App ID 已过期，请在全局设置中更新 App ID，然后重新生成授权二维码"});
  await page.getByRole("alert").filter({hasText:"App ID 已过期"}).waitFor();
  assert.equal(await page.getByRole("button",{name:"重试 OpenAPI 授权",exact:true}).count(),0);
  assert.equal(await page.getByText("重试不需要再次手机扫码",{exact:false}).count(),0);
  await page.getByRole("link",{name:"修改 App ID",exact:true}).click();
  await page.getByLabel("115 App ID",{exact:true}).waitFor();
  assert.equal(retries,0);
});

test("single scan expiration clears QR and save retry never requests another QR",async(t)=>{
  let missing=false,view=combined(),starts=0,retries=0;
  const page=await consolePage(t,{handle(req){
    const path=new URL(req.url()).pathname;
    if(path===combinedPath){starts++;return {json:view};}
    if(path.startsWith(combinedPath+"/")){
      if(missing)return {status:404,json:{error:{message:"授权会话已过期"}}};
      if(path.endsWith("/retry")){retries++;view=combined({state:"saving",qrcode_content:null,cookie_ready:true,openapi_ready:true});}
      return {json:view};
    }
  }});
  await startCombined(page);
  await page.getByLabel("115 一次扫码授权二维码",{exact:true}).waitFor();
  view=combined({state:"partial",qrcode_content:null,cookie_ready:true,openapi_ready:true,can_retry:true,error:"保存授权失败"});
  await page.getByRole("button",{name:"重试保存",exact:true}).click();
  await page.getByText("正在保存授权，请稍候",{exact:true}).waitFor();
  missing=true;
  await page.getByText("会话已过期，请重新生成二维码",{exact:true}).waitFor();
  assert.equal(await page.getByLabel("115 一次扫码授权二维码",{exact:true}).count(),0);
  assert.equal(await page.getByLabel("授权方式",{exact:true}).isDisabled(),false);
  assert.equal(starts,1);assert.equal(retries,1);
});

const editableServer = () => ({
  id: "s", name: "媒体", server_kind: "EMBY", upstream_url: "http://emby:8096",
  route_host: null, listen_port: 8096, path_prefix_map: [], enabled: true,
});

test("server port validation and dirty credentials require a successful save before probes", async (t) => {
  const server = editableServer(), writes = [];
  const page = await consolePage(t, { extra: { "/api/v1/media-servers": [server] }, handle(req) {
    if (req.method() === "PATCH") {
      writes.push(req.postDataJSON());
      const { api_key: _key, ...fields } = req.postDataJSON();
      Object.assign(server, fields);
      return { json: server };
    }
    if (req.url().endsWith("/test")) return { json: {} };
    if (req.url().endsWith("/libraries")) return { json: [] };
  }});
  await go(page, "servers/s");
  const port = page.getByLabel("监听端口", { exact: true });
  assert.equal(await port.getAttribute("type"), "text");
  assert.equal(await port.getAttribute("inputmode"), "numeric");
  await port.fill("8096");
  await port.pressSequentially("e-");
  assert.equal(await port.inputValue(), "8096e-", "invalid typing stays visible for correction");
  for (const invalid of ["8096e-", "e", "-", "8096a", " ", "0", "65536", "1.5"]) {
    await port.fill(invalid);
    await page.getByRole("button", { name: "保存服务器", exact: true }).click();
    await page.getByRole("alert").last().waitFor();
    assert.equal(writes.length, 0);
    assert.equal(await page.getByRole("button", { name: "测试连接", exact: true }).isDisabled(), true);
  }
  await port.fill("65535");
  await page.getByRole("button", { name: "保存服务器", exact: true }).click();
  await page.getByRole("status").filter({ hasText: "媒体服务器已保存" }).waitFor();
  assert.equal(writes.at(-1).listen_port, 65535);
  await port.fill("");
  await page.getByRole("button", { name: "保存服务器", exact: true }).click();
  await page.waitForFunction(() => document.querySelector('input[type="password"]').value === "" && ![...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "测试连接").disabled);
  assert.equal(writes.at(-1).listen_port, null);
  await page.getByLabel("API Key", { exact: true }).fill("replacement-test-key");
  await page.getByText("有未保存的修改", { exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "读取媒体库", exact: true }).isDisabled(), true);
  await page.getByRole("link", { name: "返回服务器列表" }).click();
  await confirmDialog(page, { cancel: true });
  assert.equal(await page.getByLabel("API Key", { exact: true }).inputValue(), "replacement-test-key");
  await page.getByRole("button", { name: "保存服务器", exact: true }).click();
  await page.getByText("有未保存的修改", { exact: true }).waitFor({ state: "hidden" });
  assert.equal(writes.at(-1).api_key, "replacement-test-key");
  assert.equal(await page.getByLabel("API Key", { exact: true }).inputValue(), "");
  assert.equal(await page.getByRole("button", { name: "测试连接", exact: true }).isEnabled(), true);
});

test("deep linked history retains every page row and removes its pin on paging or filtering", async (t) => {
  const row = (n, fields = {}) => ({ ...activeRun(), id: `r${n}`, run_seq: n, status: "COMPLETED", ...fields });
  const rows = Array.from({ length: 25 }, (_, n) => row(25 - n));
  const linked = row(100);
  let reads = 0;
  const page = await consolePage(t, { clock: true, extra: { "/api/v1/sync-runs/r100": linked }, handle(req) {
    const url = new URL(req.url());
    if (url.pathname !== "/api/v1/sync-runs") return;
    reads++;
    if (url.searchParams.has("status") || url.searchParams.get("task_id") === "b" || url.searchParams.has("mode")) return { json: [] };
    const start = url.searchParams.has("before") ? rows.findIndex((r) => r.id === url.searchParams.get("before")) + 1 : 0;
    return { json: rows.slice(start, start + Number(url.searchParams.get("limit"))) };
  }});
  await go(page, "runs?task_id=a&run_id=r100");
  await page.getByRole("button", { name: "电影 · #100", exact: true }).waitFor();
  for (let n = 6; n <= 25; n++) assert.equal(await page.getByRole("button", { name: `电影 · #${n}`, exact: true }).count(), 1);
  await page.getByRole("button", { name: "下一页", exact: true }).click();
  await page.getByRole("button", { name: "电影 · #5", exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "电影 · #100", exact: true }).count(), 0);
  const before = reads;
  await page.clock.runFor(30001);
  assert.equal(reads, before, "history pages do not poll");
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await page.waitForLoadState("networkidle");
  assert.equal(reads, before + 1, "manual refresh remains available");
  await page.getByRole("button", { name: "回到最新", exact: true }).click();
  await page.getByRole("button", { name: "电影 · #25", exact: true }).waitFor();
  assert.equal(await page.getByRole("button", { name: "电影 · #100", exact: true }).count(), 0);
  for (const [label, value] of [["筛选任务", "b"], ["筛选状态", "ABORTED_ERROR"], ["筛选模式", "FULL"]]) {
    await go(page, "overview");
    await page.getByRole("heading", { name: "近期运行" }).waitFor();
    await go(page, "runs?task_id=a&run_id=r100");
    await page.getByRole("button", { name: "电影 · #100", exact: true }).waitFor();
    await page.getByLabel(label).selectOption(value);
    await page.getByText("还没有同步运行记录。", { exact: true }).waitFor();
    assert.equal(await page.getByRole("button", { name: "电影 · #100", exact: true }).count(), 0);
  }
});

test("event partial batches refresh once and all row writes share the same submission lock", async (t) => {
  const writes = [];
  let queueReads = 0, taskReads = 0, overviewReads = 0, release;
  const page = await consolePage(t, { handle: async (req) => {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/overview") overviewReads++;
    if (path === "/api/v1/sync-tasks/a") taskReads++;
    if (path === "/api/v1/sync-tasks/a/events" && req.method() === "GET") {
      queueReads++;
      return { json: { items: [{ id: "j", file_id: "1", name: "待核对", parent_id: "0", pending: false, needs_review: true }] } };
    }
    if (path.includes("/events/") && req.method() !== "GET") {
      writes.push([path, req.method()]);
      await new Promise((resolve) => { release = resolve; });
      return { json: { changed: 0, skipped: 1 } };
    }
  }});
  await go(page, "tasks/a/sync");
  await page.getByRole("button", { name: "选择全部待核对" }).click();
  await page.waitForLoadState("networkidle");
  const counts = [queueReads, taskReads, overviewReads];
  const batchRequest = page.waitForRequest((r) => r.url().endsWith("/events/batch"));
  await page.getByRole("button", { name: "批量重试（1）" }).evaluate((el) => { el.click(); el.click(); });
  await batchRequest;
  assert.equal(writes.length, 1);
  assert.equal(await page.getByRole("button", { name: "重新核对", exact: true }).isDisabled(), true);
  release();
  await page.getByRole("status").filter({ hasText: "已处理 0 项，1 项状态已变化" }).waitFor();
  await page.waitForLoadState("networkidle");
  assert.equal(await page.getByRole("status").filter({ hasText: "已批量重新核对" }).count(), 0);
  assert.deepEqual([queueReads, taskReads, overviewReads], counts.map((n) => n + 1));
  for (const label of ["重新核对", "已核对，移除提示"]) {
    const previous = writes.length;
    const request = page.waitForRequest((r) => r.url().endsWith("/events/j") && r.method() !== "GET");
    await page.getByRole("button", { name: label, exact: true }).evaluate((el) => { el.click(); el.click(); });
    await request;
    await page.waitForFunction(() => [...document.querySelectorAll("button")].find((b) => b.textContent.trim() === "重新核对").disabled);
    assert.equal(writes.length, previous + 1);
    release();
    await page.waitForLoadState("networkidle");
  }
});

test("managed files isolate query failures, pause older pages and allow repairs across all tasks", async (t) => {
  const file = managedFile("large", { size_bytes: "9007199254740993" });
  const disabledFile = managedFile("disabled", { task_id: "b" });
  let reads = 0, release;
  const writes = [];
  const page = await consolePage(t, { clock: true, extra: { "/api/v1/sync-tasks": [task("a", "电影"), task("b", "剧集", { enabled: false })] }, async handle(req) {
    const url = new URL(req.url());
    if (url.pathname === "/api/v1/media-files") {
      reads++;
      if (url.searchParams.get("task_id") === "a") return { status: 503, json: { error: { message: "旧筛选失败" } } };
      if (url.searchParams.get("task_id") === "b") await new Promise((resolve) => { release = resolve; });
      return { json: { items: [file, disabledFile], next: url.searchParams.has("after") ? null : "large" } };
    }
    if (url.pathname.startsWith("/api/v1/media-files/")) return { json: { file: url.pathname.endsWith("/disabled") ? disabledFile : file, task: { remote_root_path: "/Movies", local_root: "/media/a" }, local: { state: "MISSING", checked_at: null } } };
    if (url.pathname.endsWith("/repair") && req.method() === "POST") { writes.push([url.pathname, req.postDataJSON()]); return { json: { run_id: "repair" } }; }
  }});
  await go(page, "files?task_id=a");
  await page.getByRole("alert").filter({ hasText: "旧筛选失败" }).waitFor();
  await page.getByLabel("文件所属任务").selectOption("b");
  assert.equal(await page.getByRole("alert").filter({ hasText: "旧筛选失败" }).count(), 0, "old errors disappear before the new request finishes");
  release();
  await page.getByRole("button", { name: /large.mkv/ }).waitFor();
  await page.getByLabel("文件所属任务").selectOption("");
  await page.getByRole("button", { name: "下一页", exact: true }).click();
  await page.getByText("第 2 页 · 每页 20 条", { exact: true }).waitFor();
  await page.waitForLoadState("networkidle");
  const before = reads;
  await page.clock.runFor(30001);
  assert.equal(reads, before);
  await page.getByRole("button", { name: /disabled.mkv/ }).click();
  const detail = page.getByRole("region", { name: "文件详情" });
  await detail.getByRole("heading", { name: "本地缺失" }).waitFor();
  assert.equal(await detail.getByRole("button", { name: "重试此文件" }).isDisabled(), true);
  await page.getByRole("button", { name: /large.mkv/ }).click();
  await detail.getByText("8 PiB（9007199254740993 字节）", { exact: true }).waitFor();
  assert.equal(await detail.getByRole("button", { name: "重试此文件" }).isEnabled(), true);
  assert.equal(await page.getByLabel("选择 large.mkv", { exact: true }).isDisabled(), true, "batch selection still requires a task");
  await detail.getByRole("button", { name: "补建此 STRM" }).click();
  await page.getByRole("status").filter({ hasText: "已提交 1 个文件补建" }).waitFor();
  assert.deepEqual(writes, [["/api/v1/sync-tasks/a/repair", { action: "REBUILD_STRM", files: [{ id: "large", row_version: file.row_version }] }]]);
});

test("overview distinguishes loading and failed accounts from an empty account list", async (t) => {
  let release, fail = true;
  const page = await consolePage(t, { async handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/accounts") {
      if (fail) { await new Promise((resolve) => { release = resolve; }); return { status: 503, json: { error: { message: "账号服务故障" } } }; }
      return { json: [] };
    }
    if (path === "/api/v1/sync-tasks") return { status: 503, json: { error: { message: "任务服务故障" } } };
  }});
  await page.getByText("正在读取账号配额…", { exact: true }).waitFor();
  assert.equal(await page.getByText("添加账号后可查看配额与冷却状态。", { exact: false }).count(), 0);
  release();
  await page.getByRole("alert").filter({ hasText: "账号服务故障" }).waitFor();
  await page.getByRole("alert").filter({ hasText: "任务服务故障" }).waitFor();
  assert.equal(await page.getByText("添加账号后可查看配额与冷却状态。", { exact: false }).count(), 0);
  fail = false;
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await page.getByText("添加账号后可查看配额与冷却状态。", { exact: false }).waitFor();
});

test("bindings respond to manual refresh, retain drafts and guard library requests per server", async (t) => {
  let bindings = [], reads = 0, taskReads = 0, overviewReads = 0, release;
  const server = editableServer();
  const page = await consolePage(t, { extra: { "/api/v1/media-servers": [server] }, async handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/overview") overviewReads++;
    if (path === "/api/v1/sync-tasks/a") taskReads++;
    if (path === "/api/v1/sync-tasks/a/servers") return { json: bindings };
    if (path.endsWith("/libraries")) {
      reads++;
      await new Promise((resolve) => { release = resolve; });
      return { json: [{ id: "lib", name: "电影库" }] };
    }
  }});
  await go(page, "tasks/a/media");
  await page.getByLabel("媒体", { exact: true }).waitFor();
  bindings = [{ media_server_id: "s", library_id: null }];
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await page.getByRole("button", { name: "读取库", exact: true }).waitFor();
  await page.waitForLoadState("networkidle");
  const counts = [taskReads, overviewReads];
  const request = page.waitForRequest((r) => r.url().endsWith("/libraries"));
  await page.getByRole("button", { name: "读取库", exact: true }).evaluate((el) => { el.click(); el.click(); });
  await request;
  assert.equal(reads, 1);
  release();
  await page.getByRole("status").filter({ hasText: "媒体库已读取" }).waitFor();
  await page.waitForLoadState("networkidle");
  assert.deepEqual([taskReads, overviewReads], counts);
  await page.getByLabel("绑定媒体库 媒体", { exact: true }).selectOption("lib");
  await page.getByText("有未保存的修改", { exact: true }).waitFor();
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await page.waitForLoadState("networkidle");
  assert.equal(await page.getByLabel("绑定媒体库 媒体", { exact: true }).inputValue(), "lib");
  await page.getByRole("tab", { name: "任务设置" }).click();
  await confirmDialog(page, { cancel: true });
  assert.equal(await page.getByLabel("绑定媒体库 媒体", { exact: true }).inputValue(), "lib");
});

test("approval lookahead hides empty pagination, never selects the sentinel and pauses old pages", async (t) => {
  const rows = Array.from({ length: 201 }, (_, i) => ({ id: `p${i}`, task_id: "a", file_id: String(i), local_rel_path: `file-${i}.strm` }));
  let count = 200, reads = 0;
  const page = await consolePage(t, { clock: true, handle(req) {
    const url = new URL(req.url());
    if (url.pathname !== "/api/v1/pending-deletes") return;
    reads++;
    assert.equal(url.searchParams.get("limit"), "201");
    const start = url.searchParams.has("after") ? rows.findIndex((r) => r.id === url.searchParams.get("after")) + 1 : 0;
    return { json: rows.slice(start, count) };
  }});
  await go(page, "approvals");
  await page.getByLabel(/^file-199\.strm/).waitFor();
  assert.equal(await page.getByRole("button", { name: "下一页审批" }).count(), 0);
  count = 201;
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await page.getByRole("button", { name: "下一页审批" }).waitFor();
  assert.equal(await page.getByLabel(/^file-200\.strm/).count(), 0);
  await page.getByRole("button", { name: "下一页审批" }).click();
  await page.getByLabel(/^file-200\.strm/).waitFor();
  const before = reads;
  await page.clock.runFor(30001);
  assert.equal(reads, before);
  assert.equal(await page.getByRole("button", { name: "下一页审批" }).isDisabled(), true);
  await page.getByRole("button", { name: "上一页审批" }).click();
  await page.getByLabel(/^file-199\.strm/).waitFor();
  count = 0;
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await page.getByLabel(/^file-199\.strm/).waitFor({ state: "hidden" });
  assert.equal(await page.getByRole("button", { name: "下一页审批" }).count(), 0);
});

test("unsaved forms guard tabs links sidebar and history while normalized schedules reset presets", async (t) => {
  const current = task("a", "电影"), acct = account("acct", "主账号");
  const page = await consolePage(t, { extra: { "/api/v1/accounts": [acct], "/api/v1/sync-tasks": [current] }, handle(req) {
    if (req.method() === "PATCH") { Object.assign(current, req.postDataJSON(), { incremental_cron_expr: "0 */15 * * * *" }); return { json: current }; }
  }});
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.getByRole("button", { name: "同步任务", exact: true }).click();
  await page.locator('a[href="#/tasks/a/sync"]').first().click();
  await page.getByRole("tab", { name: "任务设置" }).click();
  await page.getByText("所属账号：主账号", { exact: false }).waitFor();
  await page.getByLabel("任务名称").fill("未保存任务");
  for (const trigger of [
    () => page.getByRole("tab", { name: "同步与事件" }).click(),
    () => page.getByRole("link", { name: "返回任务列表" }).click(),
    () => page.getByRole("button", { name: "网盘账号", exact: true }).click(),
    () => page.evaluate(() => history.back()),
  ]) {
    await trigger();
    await confirmDialog(page, { cancel: true });
    await page.waitForFunction(() => location.hash === "#/tasks/a/settings");
    assert.equal(await page.getByLabel("任务名称").inputValue(), "未保存任务");
  }
  await page.getByLabel("增量 · 常用计划", { exact: true }).selectOption("custom");
  assert.equal(await page.getByLabel("增量 · 常用计划", { exact: true }).inputValue(), "custom");
  await page.getByLabel("增量 Cron · UTC", { exact: true }).fill("*/15 * * * *");
  await page.getByRole("button", { name: "保存任务", exact: true }).click();
  await page.getByText("有未保存的修改", { exact: true }).waitFor({ state: "hidden" });
  assert.equal(await page.getByLabel("增量 · 常用计划", { exact: true }).inputValue(), "0 */15 * * * *");
  await page.getByLabel("任务名称").fill("丢弃草稿");
  await page.evaluate(() => history.back());
  await confirmDialog(page);
  await page.getByRole("button", { name: "运行增量", exact: true }).waitFor();
  await page.evaluate(() => history.forward());
  await page.getByLabel("任务名称").waitFor();
  assert.equal(await page.getByLabel("任务名称").inputValue(), "未保存任务");
  assert.equal(await page.getByRole("dialog").count(), 0);
});

async function browserStep(page, direction, hash) {
  await page.evaluate((direction) => history.go(direction), direction);
  await page.waitForFunction((hash) => location.hash === hash, hash);
}

for (const origin of ["sidebar", "history"]) {
  for (const cancel of [true, false]) {
    test(`navigation ${origin} confirmation reconciles repeated back/forward on ${cancel ? "cancel" : "accept"}`, async (t) => {
      const page = await consolePage(t);
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.getByRole("button", { name: "同步任务", exact: true }).click();
      await page.locator('a[href="#/tasks/a/sync"]').first().click();
      await page.getByRole("tab", { name: "任务设置" }).click();
      await page.getByLabel("任务名称").waitFor();
      await page.getByRole("button", { name: "网盘账号", exact: true }).click();
      await page.getByRole("heading", { name: "网盘账号", exact: true }).first().waitFor();
      await browserStep(page, -1, "#/tasks/a/settings");
      await page.getByLabel("任务名称").fill("保留的草稿");
      if (origin === "sidebar") {
        await page.getByRole("button", { name: "媒体服务器", exact: true }).click();
        await page.getByRole("dialog").waitFor();
        await browserStep(page, 1, "#/accounts");
        await browserStep(page, -1, "#/tasks/a/settings");
        await browserStep(page, -1, "#/tasks/a/sync");
      } else {
        await browserStep(page, -1, "#/tasks/a/sync");
        await page.getByRole("dialog").waitFor();
        await browserStep(page, -1, "#/tasks");
        await browserStep(page, 1, "#/tasks/a/sync");
        await browserStep(page, -1, "#/tasks");
      }
      assert.equal(await page.getByRole("dialog").count(), 1);
      assert.equal(await page.getByLabel("任务名称").inputValue(), "保留的草稿");
      await confirmDialog(page, { cancel });
      const destination = cancel ? "#/tasks/a/settings" : origin === "sidebar" ? "#/servers" : "#/tasks/a/sync";
      await page.waitForFunction((hash) => location.hash === hash, destination);
      if (cancel) {
        assert.equal(await page.getByLabel("任务名称").inputValue(), "保留的草稿");
        await browserStep(page, -1, "#/tasks/a/sync");
        await confirmDialog(page);
      } else if (origin === "sidebar") {
        await page.getByRole("heading", { name: "媒体服务器", exact: true }).first().waitFor();
        await browserStep(page, -1, "#/tasks/a/settings");
        await page.getByLabel("任务名称").waitFor();
        assert.equal(await page.getByLabel("任务名称").inputValue(), "电影");
      }
      await page.getByRole("dialog").waitFor({ state: "hidden" });
      await page.getByRole("button", { name: "总览", exact: true }).click();
      await page.getByRole("heading", { name: "近期运行", exact: true }).waitFor();
      assert.equal(new URL(page.url()).hash, "#/overview");
    });
  }
}

for (const cancel of [true, false]) {
  test(`unmarked login history uses a safe fallback on ${cancel ? "cancel" : "accept"}`, async (t) => {
    const page = await consolePage(t, {
      readyHeading: "任务设置",
      beforeLogin: async (page) => {
        await page.evaluate(() => {
          history.replaceState(null, "", "#/tasks");
          history.pushState(null, "", "#/tasks/a/settings");
        });
      },
    });
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.getByLabel("任务名称").fill("登录后草稿");
    await browserStep(page, -1, "#/tasks");
    assert.equal(await page.evaluate(() => history.state), null);
    await confirmDialog(page, { cancel });
    await page.waitForFunction((hash) => location.hash === hash, cancel ? "#/tasks/a/settings" : "#/tasks");
    if (cancel) {
      assert.equal(await page.getByLabel("任务名称").inputValue(), "登录后草稿");
      await page.getByRole("button", { name: "总览", exact: true }).click();
      await confirmDialog(page, { cancel: true });
      assert.equal(new URL(page.url()).hash, "#/tasks/a/settings");
      // Moving to the old forward entry (same hash, different index scope)
      // must also be observed, without discarding the mounted draft.
      const moved = page.evaluate(() => new Promise((resolve) => {
        addEventListener("popstate", () => resolve(), { once: true });
        history.forward();
      }));
      await moved;
      await page.getByRole("button", { name: "总览", exact: true }).click();
      await confirmDialog(page);
    } else {
      await page.getByRole("button", { name: "新建任务", exact: true }).waitFor();
      await browserStep(page, 1, "#/tasks/a/settings");
      await page.getByLabel("任务名称").waitFor();
      assert.equal(await page.getByLabel("任务名称").inputValue(), "电影");
      await page.getByRole("button", { name: "总览", exact: true }).click();
    }
    await page.getByRole("heading", { name: "近期运行", exact: true }).waitFor();
    assert.equal(new URL(page.url()).hash, "#/overview");
  });
}

test("anchors without href do not throw or change the accepted route", async (t) => {
  const page = await consolePage(t);
  const hash = new URL(page.url()).hash;
  await page.evaluate(() => {
    const anchor = document.createElement("a");
    anchor.textContent = "占位链接";
    document.querySelector("main").append(anchor);
    anchor.click();
  });
  assert.equal(new URL(page.url()).hash, hash);
  await page.getByRole("heading", { name: "近期运行", exact: true }).waitFor();
});

test("cloud uncertainty retry belongs only to the original links and destination", async (t) => {
  let writes = 0;
  const page = await consolePage(t, { extra: { "/api/v1/accounts": [account("acct", "115 账号")] }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path.endsWith("/offline-tasks")) {
      if (req.method() === "GET") return { json: offlinePage([]) };
      writes++;
      return { status: 502, json: { error: { code: "offline_outcome_unknown", message: "结果不确定" } } };
    }
    if (path.endsWith("/directories")) {
      const root = { id: "0", name: "根目录", path: "/" };
      const folder = { id: "100", name: "电影", path: "/电影" };
      const nested = new URL(req.url()).searchParams.get("parent_id") === "100";
      return { json: { current: nested ? folder : root, breadcrumbs: nested ? [root, folder] : [root], directories: nested ? [] : [folder], next_offset: null } };
    }
  }});
  await go(page, "accounts/acct/offline");
  const links = page.getByLabel("下载链接（每行一条）", { exact: true });
  const retry = page.getByRole("button", { name: "确认未重复，允许重新提交", exact: true });
  const submit = page.getByRole("button", { name: "添加任务（1）", exact: true });
  await links.fill("https://example.com/original");
  await submit.click();
  await retry.waitFor();
  await links.fill("https://example.com/other");
  assert.equal(await retry.count(), 0);
  assert.equal(await submit.isEnabled(), true);
  await links.fill("https://example.com/original\n ");
  await retry.waitFor();
  assert.equal(await submit.isDisabled(), true);
  await page.getByRole("button", { name: "选择保存目录", exact: true }).click();
  await page.getByRole("button", { name: "打开 电影", exact: true }).click();
  await page.getByRole("button", { name: "选择当前目录", exact: true }).click();
  assert.equal(await retry.count(), 0);
  assert.equal(await submit.isEnabled(), true);
  assert.equal(writes, 1, "editing does not submit or clear protection of the old batch");
});

test("missing browser traversal events release the guard and preserve the draft", async (t) => {
  const page = await consolePage(t, { clock: true });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.getByRole("button", { name: "同步任务", exact: true }).click();
  await page.locator('a[href="#/tasks/a/sync"]').first().click();
  await page.getByRole("tab", { name: "任务设置" }).click();
  await page.getByLabel("任务名称").fill("保留草稿");
  await browserStep(page, -1, "#/tasks/a/sync");
  await page.getByRole("dialog").waitFor();
  // Fault injection: simulate a history traversal that emits no completion.
  await page.evaluate(() => { history.go = () => {}; });
  await confirmDialog(page, { cancel: true });
  await page.clock.runFor(1001);
  await page.waitForFunction(() => location.hash === "#/tasks/a/settings");
  assert.equal(await page.getByLabel("任务名称").inputValue(), "保留草稿");
  await page.evaluate(() => { delete history.go; });
  await page.getByRole("button", { name: "总览", exact: true }).click();
  await confirmDialog(page);
  await page.getByRole("heading", { name: "近期运行", exact: true }).waitFor();
  assert.equal(new URL(page.url()).hash, "#/overview");
});

test("initialization checklist follows configuration and task bindings then hides", async (t) => {
  const current = task("a", "新任务", { has_records: false, summary: { server_count: "0", active_run: null, conflict_count: "0", pending_delete_count: "3", events_pending: "7", events_needs_review: "2" } });
  const settings = { app_id: null, source: "unconfigured" };
  let fail = false;
  const page = await consolePage(t, { extra: { "/api/v1/sync-tasks": [current] }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/settings/115") return fail ? { status: 503, json: { error: { message: "设置暂时不可用" } } } : { json: settings };
    if (path === "/api/v1/overview") return { json: { health: { status: "ok", database: "ok", version: "test", uptime_secs: 0 }, counts: { accounts_total: "1", servers_total: "1", tasks_total: "1" }, alerts: [], recent_runs: [] } };
  }});
  const checklist = page.locator("section").filter({ has: page.getByRole("heading", { name: "初始化检查清单", exact: true }) });
  await checklist.getByRole("link", { name: "配置 115 App ID", exact: true }).waitFor();
  assert.equal(await checklist.getByRole("link", { name: "绑定媒体服务器并执行首次手动扫描" }).getAttribute("href"), "#/tasks/a/media");
  settings.app_id = "100197369";
  current.summary.server_count = "1";
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await page.waitForFunction(() => document.querySelector('a[aria-label="绑定媒体服务器并执行首次手动扫描"]')?.getAttribute("href") === "#/tasks/a/sync");
  current.has_records = true;
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await checklist.waitFor({ state: "hidden" });
  fail = true;
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await checklist.getByRole("alert").waitFor();
  current.has_records = false;
  current.summary.server_count = "0";
  await go(page, "tasks");
  await page.getByText("事件积压 7 · 待核对 2", { exact: false }).waitFor();
  assert.equal(await page.getByRole("link", { name: "处理待审（3）" }).getAttribute("href"), "#/approvals?task_id=a");
  assert.equal(await page.getByRole("link", { name: "管理任务", exact: true }).count(), 0);
  await page.getByText("未绑定媒体库", { exact: true }).waitFor();
  await page.getByRole("link", { name: "开始首次扫描", exact: true }).click();
  await page.waitForURL("**/#/tasks/a/sync");
  assert.equal(await page.getByRole("link", { name: "开始首次扫描", exact: true }).count(), 0);
});

test("new servers and tasks open saved details without a discard prompt", async (t) => {
  let savedServer, savedTask;
  const page = await consolePage(t, { extra: { "/api/v1/accounts": [account("acct", "115 账号")] }, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/media-servers" && req.method() === "POST") { savedServer = { ...req.postDataJSON(), id: "created-server", bound_tasks: [] }; return { json: savedServer }; }
    if (path === "/api/v1/media-servers/created-server") return { json: savedServer };
    if (path === "/api/v1/sync-tasks" && req.method() === "POST") { savedTask = task("created-task", "首次入库", { ...req.postDataJSON(), has_records: false, summary: { server_count: "0", active_run: null, conflict_count: "0", pending_delete_count: "0", events_pending: "0", events_needs_review: "0" } }); return { json: savedTask }; }
    if (path === "/api/v1/sync-tasks/created-task") return { json: savedTask };
  }});
  await go(page, "servers/new");
  await page.getByLabel("名称", { exact: true }).fill("测试 Jellyfin");
  await page.getByLabel("上游地址", { exact: true }).fill("http://media.local:8096");
  await page.getByLabel("API Key", { exact: true }).fill("test-key");
  await page.getByLabel("监听端口", { exact: true }).fill("18096");
  await page.getByRole("button", { name: "保存服务器", exact: true }).click();
  await page.waitForURL("**/#/servers/created-server");
  await page.getByRole("button", { name: "测试连接", exact: true }).waitFor();
  assert.equal(await page.getByRole("dialog").count(), 0);
  await go(page, "tasks/new");
  await page.getByLabel("任务名称", { exact: true }).fill("首次入库");
  await page.getByLabel("本地媒体目录", { exact: true }).fill("/media/new");
  await page.getByRole("button", { name: "保存任务", exact: true }).click();
  await page.waitForURL("**/#/tasks/created-task/sync");
  await page.getByRole("link", { name: "绑定媒体服务器", exact: true }).waitFor();
  await page.getByText("增量同步仅补近期新增", { exact: false }).waitFor();
  assert.equal(await page.getByRole("dialog").count(), 0);
});

test("compact shell overlays mobile navigation and labels attention counts", async (t) => {
  const page = await consolePage(t, { handle(req) {
    if (new URL(req.url()).pathname === "/api/v1/overview") return { json: { health: { status: "ok", database: "ok", uptime_secs: 0 }, counts: { accounts_total: "1", servers_total: "1", tasks_total: "2", accounts_reauth_required: "0", accounts_expiring_soon: "0", events_coverage_gap: "2", events_needs_review: "4", conflict_files: "3", pending_deletes: "5", active_runs: "1" }, alerts: [], recent_runs: [] } };
  }});
  assert.equal(await page.getByText("VANE / CONTROL CENTER", { exact: true }).count(), 0);
  const before = await page.locator("main").boundingBox();
  await page.getByRole("button", { name: "打开导航" }).click();
  const after = await page.locator("main").boundingBox();
  assert.equal(after.y, before.y, "opening navigation does not push page content");
  for (const label of ["事件覆盖缺口 2", "待核对事件 4", "冲突文件 3", "待审批删除 5", "活动运行 1"]) await page.getByLabel(label, { exact: true }).waitFor();
  await page.getByText("Vane · —", { exact: true }).waitFor();
  await page.keyboard.press("Escape");
  assert.equal(await page.getByRole("navigation", { name: "主导航" }).isVisible(), false);
  await page.getByRole("button", { name: "打开导航" }).click();
  await page.getByRole("button", { name: "关闭导航", exact: true }).click({ position: { x: 375, y: 20 } });
  assert.equal(await page.getByRole("navigation", { name: "主导航" }).isVisible(), false);
});

test("operations tabs keep shareable routes and show reference and uptime directly", async (t) => {
  const page = await consolePage(t, { handle(req) {
    if (new URL(req.url()).pathname === "/api/v1/overview") return { json: { health: { status: "ok", database: "ok", uptime_secs: 90061 }, counts: {}, alerts: [], recent_runs: [] } };
  }});
  await go(page, "operations/nodes");
  await page.getByText("1 天 1 小时 1 分 1 秒", { exact: true }).waitFor();
  assert.equal(await page.getByRole("tab", { name: "服务与代理节点" }).getAttribute("aria-selected"), "true");
  await page.getByRole("tab", { name: "环境变量与备份参考" }).click();
  await page.waitForURL("**/#/operations/reference");
  await page.getByRole("table").waitFor();
  await page.goBack();
  await page.getByRole("heading", { name: "服务信息", exact: true }).waitFor();
  await page.goForward();
  await page.getByRole("table").waitFor();
  await page.getByRole("link", { name: "前往全局设置", exact: true }).click();
  await page.waitForURL("**/#/settings");
  await page.getByRole("heading", { name: "日常策略", exact: true }).waitFor();
  await page.goBack();
  await page.waitForURL("**/#/operations/reference");
  await page.getByRole("table").waitFor();
  await go(page, "operations/webhook");
  await page.getByLabel("Webhook Secret", { exact: true }).waitFor();
});

test("server associations and event runs provide scoped links and deletion context", async (t) => {
  const server = { id: "s", name: "家庭影院", server_kind: "EMBY", upstream_url: "http://emby:8096", route_host: "media.test", listen_port: null, path_prefix_map: [{ container: "/media", host: "/data/media" }], resolver_allow_cidrs: [], enabled: true, bound_tasks: ["a", "b"] };
  const run = { ...activeRun(), status: "COMPLETED", finished_at: "2026-12-05T04:01:00Z" };
  const page = await consolePage(t, { runs: [run], extra: {
    "/api/v1/media-servers": [server],
    "/api/v1/sync-tasks/a/events": { items: [{ id: "j", name: "事件电影", file_id: "9007199254740993", parent_id: "0", pending: false, needs_review: true, last_run_id: "active" }] },
  }});
  await go(page, "servers/s");
  const associations = page.locator("section").filter({ has: page.getByRole("heading", { name: "已绑定的同步任务", exact: true }) });
  assert.equal(await associations.getByRole("link", { name: "电影", exact: true }).getAttribute("href"), "#/tasks/a/media");
  await associations.getByRole("link", { name: "剧集", exact: true }).waitFor();
  const playback = page.locator("section").filter({ has: page.getByRole("heading", { name: "播放分流观测", exact: true }) });
  await playback.waitFor();
  const deleteButton = page.getByRole("button", { name: "删除服务器", exact: true });
  const playbackBox = await playback.boundingBox();
  const deleteBox = await deleteButton.boundingBox();
  assert.ok(deleteBox.y > playbackBox.y + playbackBox.height, "delete action follows playback observations at the bottom of the detail page");
  for (const [name, placeholder] of [["上游地址", "http://127.0.0.1:8096"], ["路由 Host", "media.example.com"], ["监听端口", "18096"], ["容器路径", "/media"], ["Vane 路径", "/data/media"]]) {
    assert.equal(await page.getByLabel(name, { exact: true }).getAttribute("placeholder"), placeholder);
  }
  await page.getByRole("button", { name: "删除服务器", exact: true }).click();
  await page.getByRole("dialog").getByText("当前绑定 2 个同步任务", { exact: false }).waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "取消", exact: true }).click();
  await associations.getByRole("link", { name: "电影", exact: true }).click();
  await page.waitForURL("**/#/tasks/a/media");
  await go(page, "tasks/a/sync");
  await page.getByRole("link", { name: "运行记录：active", exact: true }).click();
  await page.waitForURL("**/#/runs?task_id=a&run_id=active");
  await page.getByLabel("同步运行详情").waitFor();
  assert.equal(await page.getByLabel("筛选模式", { exact: true }).getByRole("option", { name: "手动扫描", exact: true }).getAttribute("value"), "FULL");
});

test("account presets stay readable and advanced limits remain collapsed until requested", async (t) => {
  const page = await consolePage(t, { extra: { "/api/v1/accounts": [account("acct", "主要账号"), account("other", "第二账号")] } });
  await go(page, "accounts/other/overview");
  await page.getByRole("link", { name: "新建同步任务", exact: true }).click();
  await page.waitForFunction(() => document.querySelector('select[name="account"]')?.value === "other");
  assert.equal(await page.getByLabel("账号", { exact: true }).inputValue(), "other");
  await go(page, "accounts/other/settings");
  const scope = page.getByLabel("缓存 IP 作用域", { exact: true });
  await scope.waitFor();
  assert.deepEqual(await scope.getByRole("option").allTextContents(), ["全局共享（GLOBAL）", "按 IPv4/IPv6 族隔离（IP_FAMILY）", "按客户端 IP 隔离（CLIENT_IP）"]);
  assert.equal(await page.getByLabel("目录列举速率（次/秒）", { exact: true }).isVisible(), false);
  await page.getByText("高级配额与冷却参数", { exact: true }).click();
  await page.getByLabel("目录列举速率（次/秒）", { exact: true }).waitFor();
});

for (const source of ["edited", "stored"]) {
  test(`account validation reveals collapsed ${source} invalid limits before saving`, async (t) => {
    const current = account("acct", "主要账号"), writes = [];
    if (source === "stored") current.limits.list_qps = 101;
    const page = await consolePage(t, {
      extra: { "/api/v1/accounts": [current] },
      handle(req) {
        if (req.method() === "PATCH" && new URL(req.url()).pathname === "/api/v1/accounts/acct") {
          const { name, ip_scope, ...limits } = req.postDataJSON();
          writes.push({ name, ip_scope, ...limits });
          Object.assign(current, { name, ip_scope, limits });
          return { json: current };
        }
      },
    });
    await go(page, "accounts/acct/settings");
    await page.getByLabel("账号名称", { exact: true }).fill("新的账号名称");
    const limit = page.getByLabel("目录列举速率（次/秒）", { exact: true });
    const summary = page.getByText("高级配额与冷却参数", { exact: true });
    for (const value of source === "stored" ? ["101"] : ["", "0", "101"]) {
      if (source === "edited") {
        await summary.click();
        await limit.fill(value);
        await summary.click();
      }
      assert.equal(await limit.isVisible(), false);
      await page.getByRole("button", { name: "保存设置", exact: true }).click();
      await limit.waitFor();
      assert.equal(await limit.evaluate((el) => el.closest("details").open), true);
      assert.equal(await limit.evaluate((el) => el === document.activeElement), true);
      assert.equal(await limit.evaluate((el) => el.validity.valid), false);
      assert.equal(writes.length, 0, "invalid hidden limits never reach the API");
      await limit.fill("1");
      await summary.click();
    }
    await page.getByRole("button", { name: "保存设置", exact: true }).click();
    await page.getByRole("status").filter({ hasText: "账号设置已保存" }).waitFor();
    assert.equal(writes.length, 1);
    assert.equal(writes[0].name, "新的账号名称");
    assert.equal(writes[0].list_qps, 1);
  });
}

test("operations keyboard tabs retain focus and task data while clearing webhook credentials", async (t) => {
  let taskReads = 0;
  const page = await consolePage(t, {
    extra: { "/api/v1/sync-tasks/a/diagnostic-samples": [] },
    handle(req) {
      if (req.method() === "GET" && new URL(req.url()).pathname === "/api/v1/sync-tasks") taskReads++;
    },
  });
  await page.getByLabel("自动刷新", { exact: true }).selectOption("0");
  await go(page, "operations/diagnostics");
  await page.getByLabel("自检任务", { exact: true }).waitFor();
  const initialReads = taskReads;
  const diagnostics = page.getByRole("tab", { name: "部署自检", exact: true });
  await diagnostics.focus();
  for (const [key, id, label] of [
    ["ArrowRight", "webhook", "定点入库联调"],
    ["ArrowRight", "nodes", "服务与代理节点"],
    ["ArrowLeft", "webhook", "定点入库联调"],
    ["ArrowLeft", "diagnostics", "部署自检"],
    ["ArrowLeft", "reference", "环境变量与备份参考"],
    ["ArrowRight", "diagnostics", "部署自检"],
  ]) {
    await page.keyboard.press(key);
    await page.waitForURL(`**/#/operations/${id}`);
    const tab = page.getByRole("tab", { name: label, exact: true });
    assert.equal(await tab.getAttribute("aria-selected"), "true");
    assert.equal(await tab.evaluate((el) => el === document.activeElement), true);
    if (id === "webhook") {
      const secret = page.getByLabel("Webhook Secret", { exact: true });
      assert.equal(await secret.inputValue(), "", "returning to the form never restores its secret");
      await secret.fill("transient-webhook-secret");
      await tab.focus();
    }
  }
  await page.getByLabel("自检任务", { exact: true }).waitFor();
  assert.equal(taskReads, initialReads, "tab changes reuse the existing task list");
  const refreshed = page.waitForResponse((response) => new URL(response.url()).pathname === "/api/v1/sync-tasks");
  await page.getByRole("button", { name: "刷新", exact: true }).click();
  await refreshed;
  assert.equal(taskReads, initialReads + 1, "manual refresh still reloads the retained task list");
});

test("daily settings edit ordered rules, rewrite domains and confirmed history limits independently", async (t) => {
  const current = policySettings(), writes = [];
  const page = await consolePage(t, {extra:{"/api/v1/settings/policies":current}, handle(req) {
    const path = new URL(req.url()).pathname;
    if (path.startsWith("/api/v1/settings/policies/") && req.method() === "PUT") {
      const kind = path.split("/").at(-1), body = req.postDataJSON();
      writes.push([kind,body]);
      current[kind] = {source:"database",version:`policy-${writes.length}`,value:body.value};
      return {json:current};
    }
  }});
  await go(page,"settings");
  await page.getByRole("heading",{name:"日常策略",exact:true}).waitFor();
  await page.getByText("配置修订 9007199254740993 · 本机修订 9007199254740993",{exact:true}).waitFor();
  await page.getByRole("button",{name:"添加播放规则",exact:true}).click();
  await page.getByLabel("规则 1 播放方式",{exact:true}).selectOption("origin");
  await page.getByLabel("规则 1 UA 子串（每行一项）",{exact:true}).fill("legacy\nold-player");
  await page.getByLabel("规则 1 来源 CIDR（每行一项）",{exact:true}).fill("192.168.0.0/24");
  await page.getByRole("button",{name:"添加播放规则",exact:true}).click();
  await page.getByLabel("规则 2 客户端名称（每行一项）",{exact:true}).fill("Infuse");
  await page.getByRole("button",{name:"上移规则 2",exact:true}).click();
  await page.getByRole("button",{name:"保存播放规则",exact:true}).click();
  await page.getByRole("status").filter({hasText:"播放规则已保存"}).waitFor();
  await page.getByRole("status").filter({hasText:"播放规则已保存"}).getByRole("button",{name:"关闭提示",exact:true}).click();
  assert.equal(writes[0][0],"playback_rules");
  assert.equal(writes[0][1].expected_version,null);
  assert.deepEqual(writes[0][1].value[0].clients,["Infuse"]);
  assert.deepEqual(writes[0][1].value[1].user_agents,["legacy","old-player"]);
  assert.deepEqual(writes[0][1].value[1].source_cidrs,["192.168.0.0/24"]);
  await page.getByRole("button",{name:"添加直链改写",exact:true}).click();
  await page.getByLabel("改写 1 源域名",{exact:true}).fill("cdn.example");
  await page.getByLabel("改写 1 目标地址",{exact:true}).fill("https://relay.example/115");
  await page.getByRole("button",{name:"保存直链改写",exact:true}).click();
  await page.getByRole("status").filter({hasText:"直链改写已保存"}).waitFor();
  await page.getByRole("status").filter({hasText:"直链改写已保存"}).getByRole("button",{name:"关闭提示",exact:true}).click();
  assert.deepEqual(writes[1],["direct_link_rewrites",{expected_version:null,value:[{from_host:"cdn.example",to_base:"https://relay.example/115"}]}]);
  await page.getByLabel("运行记录保留天数",{exact:true}).fill("7");
  await page.getByLabel("每任务保留运行条数",{exact:true}).fill("20");
  await page.getByRole("button",{name:"保存历史保留",exact:true}).click();
  assert.equal(writes.length,2,"cleanup changes wait for explicit confirmation");
  await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
  await page.getByRole("status").filter({hasText:"历史保留已保存"}).waitFor();
  assert.deepEqual(writes[2],["retention",{expected_version:null,value:{days:7,count:20}}]);
  assert.equal(current.playback_rules.version,"policy-1");
});

test("notifications retain hidden credentials, lock saving controls and show safe test receipts", async (t) => {
  const current = policySettings({notifications:{source:"database",version:"v1",value:{enabled:true,format:"telegram",url_configured:true,recipient_configured:true}}});
  const writes = [];
  let unlockSave, testing = 0;
  const page = await consolePage(t, {extra:{"/api/v1/settings/policies":current}, async handle(req) {
    const path = new URL(req.url()).pathname;
    if (path === "/api/v1/settings/policies/notifications" && req.method() === "PUT") {
      const body = req.postDataJSON(); writes.push(body);
      if (writes.length === 1) await new Promise((resolve) => { unlockSave=resolve; });
      current.notifications={source:"database",version:`v${writes.length+1}`,value:{enabled:body.value.enabled,format:body.value.format,url_configured:body.value.url!==null,recipient_configured:body.value.recipient!==null}};
      return {json:current};
    }
    if (path === "/api/v1/settings/notifications/test") {
      testing++;
      return {json:{success:testing===1,message:testing===1?"通知测试发送成功，接收方已确认":"接收方未返回有效的成功回执，请检查机器人配置",http_status:200,settings_version:req.postDataJSON().expected_version,tested_at:"2026-12-06T00:00:00Z"}};
    }
  }});
  await go(page,"settings");
  const receiver=page.getByLabel("通知接收地址",{exact:true}), recipient=page.getByLabel("通知收件人",{exact:true});
  assert.equal(await receiver.inputValue(),"");
  assert.equal(await receiver.getAttribute("type"),"password");
  assert.match(await receiver.getAttribute("placeholder"),/已配置/);
  await recipient.fill("PRIVATE-new-chat");
  assert.equal(await page.getByRole("button",{name:"测试已保存的通知",exact:true}).isDisabled(),true);
  await page.getByRole("button",{name:"保存通知设置",exact:true}).click();
  await page.waitForFunction(() => document.querySelector('input[type="password"][maxlength="1024"]')?.disabled);
  assert.equal(await receiver.isDisabled(),true);
  assert.equal(await page.getByLabel("通知格式",{exact:true}).isDisabled(),true);
  unlockSave();
  await page.getByRole("status").filter({hasText:"通知设置已保存"}).waitFor();
  assert.deepEqual(writes[0],{expected_version:"v1",value:{enabled:true,format:"telegram",recipient:"PRIVATE-new-chat"}});
  assert.equal(await recipient.inputValue(),"");
  assert.equal((await page.locator("body").innerText()).includes("PRIVATE-new-chat"),false);
  assert.equal((await page.evaluate(() => JSON.stringify({...localStorage,...sessionStorage}))).includes("PRIVATE"),false);
  await page.getByRole("button",{name:"测试已保存的通知",exact:true}).click();
  await page.getByRole("status").filter({hasText:"通知测试发送成功"}).first().waitFor();
  await page.getByText("测试时间：",{exact:false}).waitFor();
  await page.getByRole("button",{name:"测试已保存的通知",exact:true}).click();
  await page.getByRole("status").filter({hasText:"接收方未返回有效的成功回执"}).first().waitFor();
  await page.getByLabel("启用运维通知",{exact:false}).uncheck();
  await page.getByLabel("清除已保存接收地址",{exact:false}).check();
  await page.getByLabel("清除已保存收件人",{exact:false}).check();
  await page.getByRole("button",{name:"保存通知设置",exact:true}).click();
  await page.waitForFunction(() => document.querySelector('input[type="password"][maxlength="8192"]')?.placeholder.includes("填写完整"));
  assert.deepEqual(writes[1].value,{enabled:false,format:"telegram",url:null,recipient:null});
});

test("policy conflicts preserve drafts and restore uses the latest confirmed group version", async (t) => {
  const current=policySettings({retention:{source:"database",version:"v1",value:{days:1,count:2}}}), writes=[];
  const page=await consolePage(t,{extra:{"/api/v1/settings/policies":current},handle(req){
    const path=new URL(req.url()).pathname;
    if (path.endsWith("/policies/retention") && req.method()==="PUT") {
      writes.push(req.postDataJSON());
      return {status:409,json:{error:{code:"settings_changed",message:"该策略已被修改，请重新读取并核对后再保存"}}};
    }
    if (path.endsWith("/policies/retention") && req.method()==="DELETE") {
      writes.push(req.postDataJSON());
      current.retention={source:"startup",version:null,value:{days:0,count:0}};
      return {json:current};
    }
  }});
  await go(page,"settings");
  await page.getByLabel("运行记录保留天数",{exact:true}).fill("7");
  current.retention={source:"database",version:"v2",value:{days:10,count:2}};
  await page.getByRole("button",{name:"重新读取策略",exact:true}).click();
  await page.getByRole("button",{name:"保存历史保留",exact:true}).click();
  await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
  await page.getByRole("alert").filter({hasText:"该策略已被修改"}).waitFor();
  assert.equal(await page.getByLabel("运行记录保留天数",{exact:true}).inputValue(),"7");
  assert.equal(writes[0].expected_version,"v1");
  await page.getByRole("button",{name:"恢复静态配置",exact:true}).click();
  assert.equal(writes.length,1);
  await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
  await page.getByRole("status").filter({hasText:"已恢复静态配置"}).waitFor();
  assert.deepEqual(writes[1],{expected_version:"v2"});
  assert.equal(await page.getByLabel("运行记录保留天数",{exact:true}).inputValue(),"0");
});

test("policy application status and stale reads stay visible in mobile and desktop themes", async (t) => {
  const current=policySettings({effect:{core_applied:false,core_revision:"9007199254740992",proxies:[{node_id:"edge-"+"a".repeat(59),applied:false,last_seen_at:"2026-12-06T00:00:00Z"}]}});
  let fail=false;
  const page=await consolePage(t,{extra:{"/api/v1/settings/policies":current},handle(req){
    if (new URL(req.url()).pathname==="/api/v1/settings/policies" && fail) return {status:503,json:{error:{message:"策略暂时不可用"}}};
  }});
  await go(page,"settings");
  await page.getByText("本机等待生效",{exact:true}).waitFor();
  await page.getByText("等待代理确认",{exact:true}).waitFor();
  fail=true;
  await page.getByRole("button",{name:"重新读取策略",exact:true}).click();
  await page.getByRole("alert").filter({hasText:"策略读取失败，当前显示可能已过期"}).waitFor();
  await page.getByLabel("运行记录保留天数",{exact:true}).waitFor();
  await mkdir(new URL("../../target/web-policy-review/",import.meta.url),{recursive:true});
  for (const width of [390,1440]) {
    await page.setViewportSize({width,height:900});
    for (const theme of ["light","dark"]) {
      if (width===390) await page.getByRole("button",{name:"打开导航",exact:true}).click();
      await page.getByLabel("外观",{exact:true}).selectOption(theme);
      if (width===390) await page.getByRole("button",{name:"打开导航",exact:true}).click();
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
      await page.screenshot({path:new URL(`../../target/web-policy-review/settings-${width}-${theme}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
    }
  }
});

test("browser session restores after refresh with HttpOnly cookie and no stored credentials", async (t) => {
  const sessionCalls = [], adminHeaders = [];
  const page = await consolePage(t, {
    sessionHandle(req) { sessionCalls.push(req.method()); },
    async handle(req) {
      if (new URL(req.url()).pathname.startsWith("/api/")) adminHeaders.push(await req.allHeaders());
    },
  });
  await page.reload();
  await page.getByRole("heading", { name: "近期运行", exact: true }).waitFor();
  assert.deepEqual(sessionCalls, ["GET", "POST", "GET"]);
  assert.equal(await page.getByLabel("管理员令牌").count(), 0);
  assert(adminHeaders.length > 0);
  for (const headers of adminHeaders) {
    assert.equal(headers.authorization, undefined);
    assert.match(headers["x-vane-csrf"], /^[a-f0-9]{64}$/);
    assert.match(headers.cookie, /vane_admin_session=/);
  }
  const cookie = (await page.context().cookies()).find((value) => value.name === "vane_admin_session");
  assert.equal(cookie.httpOnly, true);
  assert.equal(cookie.path, "/api/v1");
  assert.equal(cookie.sameSite, "Strict");
  assert.equal(cookie.expires, -1);
  assert.equal(await page.evaluate(() => document.cookie.includes("vane_admin_session")), false);
  assert.deepEqual(await page.evaluate(() => Object.keys(localStorage)), ["vane_theme"]);
  assert.deepEqual(await page.evaluate(() => Object.keys(sessionStorage)), []);
});

test("browser logout revokes its cookie across tabs and cannot restore after refresh", async (t) => {
  let deletions = 0;
  const page = await consolePage(t, { sessionHandle(req) { if (req.method() === "DELETE") deletions++; } });
  const other = await page.context().newPage();
  other.setDefaultTimeout(5000);
  await other.goto("http://vane.test/");
  await other.getByRole("heading", { name: "近期运行", exact: true }).waitFor();
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.getByRole("button", { name: "退出控制面", exact: true }).click();
  await page.getByLabel("管理员令牌").waitFor();
  await page.getByText("已退出，浏览器会话已撤销", { exact: true }).waitFor();
  await other.getByLabel("管理员令牌").waitFor();
  await other.getByText("此浏览器会话已在其他页面退出，请重新登录", { exact: true }).waitFor();
  assert.equal(deletions, 1);
  assert.equal((await page.context().cookies()).some((cookie) => cookie.name === "vane_admin_session"), false);
  await page.reload();
  await page.getByLabel("管理员令牌").waitFor();
  assert.equal(await page.getByLabel("管理员令牌").inputValue(), "");
  assert.equal(await page.getByRole("heading", { name: "近期运行", exact: true }).count(), 0);
});

test("failed browser logout preserves the session and allows one explicit retry", async (t) => {
  let fail = true, deletions = 0;
  const page = await consolePage(t, { sessionHandle(req) {
    if (req.method() === "DELETE") {
      deletions++;
      if (fail) return { status: 503, json: { error: { code: "unavailable", message: "暂时无法撤销" } } };
    }
  }});
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.getByRole("button", { name: "退出控制面", exact: true }).click();
  await page.getByRole("alert").filter({ hasText: "退出未完成，当前会话仍保留" }).waitFor();
  assert.equal(await page.getByLabel("管理员令牌").count(), 0);
  assert.equal((await page.context().cookies()).some((cookie) => cookie.name === "vane_admin_session"), true);
  fail = false;
  await page.getByRole("button", { name: "退出控制面", exact: true }).click();
  await page.getByLabel("管理员令牌").waitFor();
  assert.equal(deletions, 2);
});

test("session restoration failure can retry the live cookie without another login", async (t) => {
  let fail = false, logins = 0;
  const page = await consolePage(t, { sessionHandle(req) {
    if (req.method() === "POST") logins++;
    if (req.method() === "GET" && fail) return { status: 503, json: { error: { message: "控制面暂时不可用" } } };
  }});
  fail = true;
  await page.reload();
  await page.getByRole("heading", { name: "暂时无法恢复会话", exact: true }).waitFor();
  assert.equal(await page.getByLabel("管理员令牌").count(), 0);
  fail = false;
  await page.getByRole("button", { name: "重试恢复", exact: true }).click();
  await page.getByRole("heading", { name: "近期运行", exact: true }).waitFor();
  assert.equal(logins, 1);
});

test("an expired browser session is cleared when restoring and requires a new login", async (t) => {
  let state, logins = 0;
  const page = await consolePage(t, { sessionHandle(req, session) {
    state = session;
    if (req.method() === "POST") logins++;
  }});
  state.active = false;
  await page.reload();
  await page.getByLabel("管理员令牌").waitFor();
  assert.equal(await page.getByLabel("管理员令牌").inputValue(), "");
  assert.equal((await page.context().cookies()).some((cookie) => cookie.name === "vane_admin_session"), false);
  await page.getByLabel("管理员令牌").fill("test");
  await page.getByRole("button", { name: "进入控制面", exact: true }).click();
  await page.getByRole("heading", { name: "近期运行", exact: true }).waitFor();
  assert.equal(logins, 2);
});

test("browser logout waits for draft confirmation before revoking the session", async (t) => {
  let deletions = 0;
  const page = await consolePage(t, { sessionHandle(req) { if (req.method() === "DELETE") deletions++; } });
  await page.setViewportSize({ width: 1440, height: 900 });
  await go(page, "tasks/new");
  await page.getByLabel("任务名称").fill("退出前草稿");
  await page.getByRole("button", { name: "退出控制面", exact: true }).click();
  await confirmDialog(page, { cancel: true });
  assert.equal(deletions, 0);
  assert.equal(await page.getByLabel("任务名称").inputValue(), "退出前草稿");
  await page.getByRole("button", { name: "退出控制面", exact: true }).click();
  await confirmDialog(page);
  await page.getByLabel("管理员令牌").waitFor();
  assert.equal(deletions, 1);
});

test("a pending browser login cannot create duplicate sessions", async (t) => {
  let release, logins = 0;
  t.after(() => release?.());
  const page = await consolePage(t, { autoLogin: false, async sessionHandle(req) {
    if (req.method() === "POST") { logins++; await new Promise((resolve) => { release = resolve; }); }
  }});
  await page.getByLabel("管理员令牌").fill("test");
  const started = page.waitForRequest((req) => new URL(req.url()).pathname === "/api/v1/session" && req.method() === "POST");
  await page.getByRole("button", { name: "进入控制面", exact: true }).click();
  await started;
  await page.evaluate(() => {
    for (let i = 0; i < 3; i++) document.querySelector("form").dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  });
  assert.equal(logins, 1);
  release();
  await page.getByRole("heading", { name: "近期运行", exact: true }).waitFor();
  assert.equal(logins, 1);
});
