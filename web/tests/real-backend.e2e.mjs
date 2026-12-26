import assert from "node:assert/strict";
import { readFile, writeFile } from "node:fs/promises";
import { createServer, request } from "node:http";
import { test } from "node:test";
import { chromium } from "playwright-core";

// The Rust harness owns real listeners, database and filesystem cleanup.
// This file deliberately does not match the default offline *.test.mjs glob.
assert.ok(
  process.env.VANE_E2E_FIXTURE,
  "Run npm run test:e2e; the Rust harness supplies the isolated fixture.",
);
const fixture = JSON.parse(await readFile(process.env.VANE_E2E_FIXTURE, "utf8"));
const uuidPattern = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;

async function go(page, route) {
  await page.evaluate((hash) => {
    window.location.hash = hash;
  }, "#/" + route);
}

async function submitted(page, method, pathname, button, expectedStatus) {
  const pending = page.waitForResponse(
    (response) =>
      new URL(response.url()).pathname === pathname &&
      response.request().method() === method,
  );
  const [response] = await Promise.all([pending, button.click()]).catch(async (error) => {
    const alerts = await page.getByRole("alert").allTextContents();
    throw new Error(`${error.message}\nPage alerts: ${alerts.join("; ")}`, { cause: error });
  });
  assert.equal(response.status(), expectedStatus, `${method} ${pathname}`);
  return { data: await response.json(), request: response.request() };
}

// All polling is browser fetch against the real same-origin API and session.
async function browserApi(page, pathname) {
  return page.evaluate(async (path) => {
    const response = await fetch(path, {
      credentials: "same-origin",
      headers: { "X-Vane-Client": "browser" },
    });
    return { status: response.status, data: await response.json() };
  }, pathname);
}

async function completedRequest(page, taskId, id, expected = "succeeded") {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    const response = await browserApi(page, `/api/v1/sync-tasks/${taskId}/library-requests/${id}`);
    assert.equal(response.status, 200, "read the persisted request before a run exists");
    if (response.data.request.state === expected) return response.data;
    assert.ok(["waiting","running"].includes(response.data.request.state), JSON.stringify(response.data));
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  assert.fail("request did not settle within 30 seconds");
}

async function browserMutation(page, path, method, body, csrf = true) {
  return page.evaluate(async ({ path, method, body, csrf }) => {
    const session = await (await fetch("/api/v1/session", {headers:{"X-Vane-Client":"browser"}})).json();
    const response = await fetch(path, {method,credentials:"same-origin",headers:{"Content-Type":"application/json","X-Vane-Client":"browser",...(csrf?{"X-Vane-CSRF":session.csrf_token}:{})},body:JSON.stringify(body)});
    return {status:response.status,data:await response.json().catch(() => null)};
  }, {path,method,body,csrf});
}

function playbackUrl(token) {
  const url = new URL("/emby/Videos/browser-item/stream", fixture.proxy_url);
  url.searchParams.set("Static", "true");
  url.searchParams.set("MediaSourceId", "source-browser");
  if (token) url.searchParams.set("api_key", token);
  return url.href;
}

// A bounded HTTP proxy transports only the external CDN fixture. Chromium
// bypasses it for Vane's loopback listeners, and follows the 302 natively.
async function cdnTransport() {
  let forwards = 0;
  const server = createServer((incoming, outgoing) => {
    if (incoming.method !== "GET" || incoming.url !== fixture.cdn_url) {
      outgoing.writeHead(404);
      outgoing.end();
      return;
    }
    forwards++;
    const headers = {
      ...incoming.headers,
      host: new URL(fixture.cdn_transport_url).host,
    };
    delete headers["proxy-connection"];
    delete headers["proxy-authorization"];
    const upstream = request(
      fixture.cdn_transport_url,
      { headers, agent: false },
      (response) => {
        outgoing.writeHead(response.statusCode, response.headers);
        response.on("error", () => outgoing.destroy());
        response.pipe(outgoing);
      },
    );
    upstream.on("error", () => {
      outgoing.writeHead(502);
      outgoing.end();
    });
    incoming.pipe(upstream);
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    forwards: () => forwards,
    close: async () => {
      server.closeAllConnections();
      await new Promise((resolve) => server.close(resolve));
    },
  };
}

test("browser with real Vane HTTP and isolated PostgreSQL 18", { timeout: 90_000 }, async (t) => {
  let browser;
  const transport = await cdnTransport();
  t.after(async () => {
    try {
      await browser?.close();
    } finally {
      await transport.close();
    }
  });
  try {
    browser = await chromium.launch({
      channel: process.env.PLAYWRIGHT_CHANNEL,
      proxy: { server: transport.url, bypass: "127.0.0.1,localhost" },
    });
  } catch (error) {
    throw new Error(
      "Could not launch Playwright Chromium; install with npx playwright-core install --only-shell chromium",
      { cause: error },
    );
  }
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const pageErrors = [];
  let cdnResponses = 0;
  context.on("page", (page) => {
    page.setDefaultTimeout(10_000);
    page.on("pageerror", (error) => pageErrors.push(error.message));
    page.on("response", (response) => {
      if (response.url() === fixture.cdn_url) cdnResponses++;
    });
  });
  await context.addInitScript(() => {
    window.cspViolations = [];
    document.addEventListener("securitypolicyviolation", (event) => {
      window.cspViolations.push(event.violatedDirective);
    });
  });
  const page = await context.newPage();
  let taskId, runId, ingested = false, played = false, refused = false;

  await t.test("ingests from the task UI and restores the real browser session on refresh", async () => {
    const initial = await page.goto(fixture.admin_url);
    assert.equal(initial.status(), 200);
    assert.ok((await initial.headerValue("content-security-policy")).includes("connect-src 'self'"));
    await page.getByLabel("管理员令牌", { exact: true }).fill("test-token");
    const login = await submitted(
      page,
      "POST",
      "/api/v1/session",
      page.getByRole("button", { name: "进入控制台" }),
      200,
    );
    assert.ok(login.data.csrf_token, "real session provides CSRF metadata");
    await page.getByText("常用操作").waitFor();
    const catalog = (await browserApi(page, "/api/v1/drivers")).data;
    const connected = (await browserApi(page, "/api/v1/accounts")).data.find(a => a.id === fixture.account_id);
    const driver = catalog.find(d => d.driver_kind === connected.driver_kind);
    assert.equal(driver.capabilities.sync, true);
    assert.deepEqual(connected.capabilities, driver.capabilities);

    await page.getByRole("link", { name: "新建同步目录" }).click();
    await page.getByLabel("同步目录名称", { exact: true }).fill("浏览器贯通电影");
    await page.getByRole("switch",{name:/确认沿用当前取源地址/}).click();
    if (await page.getByLabel("账号",{exact:true}).count()) await page.getByLabel("账号", { exact: true }).selectOption(fixture.account_id);
    await page.getByRole("button", { name: "浏览目录", exact: true }).click();
    await page.getByRole("button", { name: "Movies", exact: true }).click();
    await page.getByRole("button", { name: "选择当前目录", exact: true }).click();
    assert.equal(await page.getByLabel("远端根路径", { exact: true }).inputValue(), "/Movies");
    await page.getByLabel("本地输出目录（容器内路径）", { exact: true }).fill(fixture.media_root);
    assert.equal(await page.getByLabel("同步目录名称", { exact: true }).inputValue(), "浏览器贯通电影");
  await page.getByRole("tab",{name:"媒体库",exact:true}).click();
    assert.equal(await page.getByRole("switch", {name:new RegExp(fixture.server_name)}).isChecked(), false);
  await page.getByRole("tab",{name:"同步内容",exact:true}).click();
    assert.equal(await page.getByLabel("同步内容", {exact:true}).inputValue(), "subtitles");
    await page.locator("summary").filter({ hasText: "自定义过滤" }).click();
    await page.getByRole("button", { name: "创建同步目录", exact: true }).waitFor();
    assert.deepEqual((await browserApi(page, "/api/v1/sync-tasks")).data, [], "opening filter options must not submit the task");
    await page.getByLabel("排除目录名（每行一条）", { exact: true }).fill("Extras");
    await page.getByLabel("样例目录（相对任务根）", { exact: true }).fill("Movie/Extras");
    const filtered = await submitted(
      page,
      "POST",
      "/api/v1/previews/sync-filter",
      page.getByRole("button", { name: "试跑同步过滤", exact: true }),
      200,
    );
    assert.equal(filtered.data.included, false);
    assert.equal(filtered.data.decision.reason, "excluded_directory");
    assert.equal(filtered.data.decision.pattern, "Extras");
    await page.getByRole("status").filter({ hasText: "目录「Extras」命中排除规则「Extras」" }).waitFor();
    assert.deepEqual((await browserApi(page, "/api/v1/sync-tasks")).data, [], "preview does not create the unsaved task");
    await page.getByLabel("排除目录名（每行一条）", { exact: true }).fill("");
    const created = await submitted(
      page,
      "POST",
      "/api/v1/sync-tasks",
      page.getByRole("button", { name: "创建同步目录" }),
      201,
    );
    taskId = created.data.id;
    assert.match(taskId, uuidPattern);
    assert.equal(created.data.remote_root_id, "9");
    assert.equal(created.request.headers().authorization, undefined, "management uses the Cookie session");
    assert.ok(created.request.headers()["x-vane-csrf"], "the real UI attaches its CSRF nonce");
    await page.getByRole("status").filter({ hasText: "同步目录已创建" }).waitFor();

    assert.equal(created.data.sync_options.download_images,false);
    assert.equal(created.data.sync_options.download_nfo,false);
    assert.equal(created.data.sync_options.download_subtitles,true);
    assert.deepEqual((await browserApi(page,"/api/v1/sync-tasks/"+taskId+"/servers")).data,[]);
    await go(page, `tasks/${taskId}/sync`);
    await page.getByRole("button", { name: "选用任务根目录" }).click();
    const started = await submitted(
      page,
      "POST",
      `/api/v1/sync-tasks/${taskId}/run`,
      page.getByRole("button", { name: "扫描整个同步目录" }),
      202,
    );
    assert.equal(started.request.postDataJSON().mode, "FULL");
    runId = started.data.run_id;
    assert.match(runId, uuidPattern);
    assert.equal(started.data.request_id, runId);
    assert.match(started.request.postDataJSON().idempotency_key, uuidPattern);
    const completed = await completedRequest(page, taskId, runId);
    assert.equal(completed.run.task_id, taskId);
    assert.equal(completed.run.status, "COMPLETED");
    const scanned = (await browserApi(page, "/api/v1/sync-tasks")).data.find(t => t.id === taskId);
    assert.equal(scanned.summary.initial_scan, "complete");
    await page.reload();
    await page.getByRole("dialog").getByLabel("同步运行详情").waitFor();
    await page.getByRole("dialog").getByLabel("同步结果汇总").getByText("已生成",{exact:true}).waitFor();
    const receipt = page.getByRole("dialog",{name:"入库请求详情"});
    await receipt.getByText(/仅生成 STRM，无需配置媒体服务器/).waitFor();
    assert.equal(await receipt.getByRole("link",{name:/播放自检/}).count(),0);
    const requestUrl = `/api/v1/sync-tasks/${taskId}/run`;
    assert.equal((await browserMutation(page,requestUrl,"POST",{directory:"/"},false)).status,403);
    assert.equal((await browserMutation(page,`/api/v1/sync-tasks/${taskId}`,"PATCH",{enabled:false})).status,200);
    const queued = await browserMutation(page,requestUrl,"POST",{directory:"/",idempotency_key:"browser-cancel-waiting"});
    assert.equal(queued.status,202);
    await go(page,`tasks/${taskId}/sync?request_id=${queued.data.request_id}`);
    const dialog = page.getByRole("dialog");
    await dialog.getByText("任务已停用，启用后继续",{exact:true}).waitFor();
    await dialog.getByRole("button",{name:"取消请求",exact:true}).click();
    const cancelled = await completedRequest(page,taskId,queued.data.request_id,"cancelled");
    assert.equal(cancelled.run,null);
    await dialog.getByText("已取消",{exact:true}).waitFor();
    const retryUrl = `/api/v1/sync-tasks/${taskId}/library-requests/${queued.data.request_id}/retry`;
    assert.equal((await browserMutation(page,retryUrl,"POST",{key:"no-csrf"},false)).status,403);
    const retried = await submitted(page,"POST",retryUrl,dialog.getByRole("button",{name:"按原目标重试",exact:true}),202);
    assert.notEqual(retried.data.request_id,queued.data.request_id);
    assert.equal(retried.data.directory_id,queued.data.directory_id);
    assert.equal(retried.data.path,queued.data.path);
    assert.deepEqual(Object.keys(retried.request.postDataJSON()),["key"]);
    const replay = await browserMutation(page,retryUrl,"POST",retried.request.postDataJSON());
    assert.equal(replay.data.request_id,retried.data.request_id);
    await dialog.getByText("任务已停用，启用后继续",{exact:true}).waitFor();
    await page.reload();
    await dialog.getByRole("link",{name:queued.data.request_id,exact:true}).waitFor();
    await dialog.getByRole("button",{name:"取消请求",exact:true}).click();
    assert.equal((await completedRequest(page,taskId,retried.data.request_id,"cancelled")).run,null);
    assert.equal((await browserMutation(page,`/api/v1/sync-tasks/${taskId}`,"PATCH",{enabled:true})).status,200);

    await go(page, `tasks/${taskId}/media`);
    const libraries = page.waitForResponse((response) => new URL(response.url()).pathname.endsWith("/libraries"));
    await page.getByRole("switch", { name: new RegExp(fixture.server_name) }).click();
    assert.equal((await libraries).status(), 200);
    await page.getByLabel("绑定媒体库 " + fixture.server_name, { exact: true }).selectOption("library-browser");
    const bound = await submitted(
      page,
      "PUT",
      `/api/v1/sync-tasks/${taskId}/servers`,
      page.getByRole("button", { name: "保存绑定", exact: true }),
      200,
    );
    assert.equal(bound.data[0].library_id, "library-browser");
    await page.getByRole("status").filter({ hasText: "媒体库绑定已保存" }).waitFor();

    await go(page, `tasks/${taskId}/sync?request_id=${runId}`);
    const diagnostic = receipt.getByRole("link",{name:fixture.server_name + " · 播放自检"});
    assert.equal(await diagnostic.getAttribute("href"), `#/settings/diagnostics?task_id=${taskId}&media_server_id=${bound.data[0].media_server_id}`);
    await receipt.getByRole("link",{name:"查看本输出的媒体文件"}).click();
    await page.getByText("BrowserMovie.mkv", { exact: true }).waitFor();
    await page.getByText("BrowserMovie.mkv", { exact: true }).click();
    const fileDialog = page.getByRole("dialog");
    await fileDialog.getByText("网盘文件技术详情", { exact: true }).click();
    await fileDialog.getByText("9007199254740993", { exact: true }).waitFor();
    const restored = page.waitForResponse(
      (response) =>
        new URL(response.url()).pathname === "/api/v1/session" &&
        response.request().method() === "GET",
    );
    await page.reload();
    assert.equal((await restored).status(), 200, "refresh restores the backend session");
    await page.getByText("BrowserMovie.mkv", { exact: true }).waitFor();
    assert.equal(await page.getByLabel("管理员令牌", { exact: true }).count(), 0);
    const cookies = await context.cookies(fixture.admin_url + "/api/v1/session");
    const session = cookies.find((cookie) => cookie.name === "vane_admin_session");
    assert.ok(session?.httpOnly && session.sameSite === "Strict" && session.path === "/api/v1");
    const storageKeys = await page.evaluate(() => ({
      local: Object.keys(localStorage),
      session: Object.keys(sessionStorage),
      cookie: document.cookie,
    }));
    assert.ok(storageKeys.local.every((key) => key === "vane_theme"));
    assert.deepEqual(storageKeys.session, []);
    assert.ok(!storageKeys.cookie.includes("vane_admin_session"));
    ingested = true;
  });
  if (!ingested) return;

  const playback = await context.newPage();
  await t.test("authorized playback follows exactly one real 302 to the local CDN", async () => {
    const url = playbackUrl("allowed-client");
    const redirected = playback.waitForResponse((response) => response.url() === url);
    const final = await playback.goto(url);
    const redirect = await redirected;
    assert.equal(redirect.status(), 302);
    assert.equal(await redirect.headerValue("location"), fixture.cdn_url);
    assert.equal(final.url(), fixture.cdn_url);
    assert.equal(final.status(), 200, `local CDN response (server: ${await final.headerValue("server")})`);
    assert.equal(await final.text(), fixture.cdn_body);
    assert.equal(final.request().redirectedFrom().url(), url);
    assert.equal(cdnResponses, 1);
    assert.equal(transport.forwards(), 1);
    played = true;
  });
  if (!played) return;

  await t.test("dashboard and activity open the registered output without claiming client playback", async () => {
    await go(page, "overview");
    await page.getByText(/^\d+ 部$/).waitFor();
    await page.getByRole("link",{name:"查看全部活动"}).click();
    await page.getByRole("tab",{name:"同步入库",exact:true}).click();
    await page.getByRole("button",{name:/已登记 · .*BrowserMovie/}).first().click();
    await page.getByRole("button",{name:"查看文件进度"}).click();
    const drawer = page.getByRole("dialog",{name:"文件详情与进度"});
    await drawer.getByText(/需在客户端确认实际播放/).waitFor();
    await page.keyboard.press("Escape");
    await page.getByRole("dialog",{name:"活动详情"}).waitFor();
    await page.keyboard.press("Escape");
    await page.getByRole("tab",{name:"底层日志"}).click();
    await page.getByRole("tab",{name:"播放诊断",exact:true}).waitFor();
  });

  await t.test("warm caches still reject missing, unprivileged and invalid identities while unbinding preserves authorized playback", async () => {
    for (const [token, status] of [[undefined, 401], ["denied-client", 404], ["invalid-client", 401]]) {
      const url = playbackUrl(token);
      const response = await playback.goto(url);
      assert.equal(response.status(), status, "client authorization remains mandatory");
      assert.equal(await response.headerValue("location"), null);
      assert.equal(response.url(), url);
      assert.equal(cdnResponses, 1, "rejected navigation never reaches CDN");
    }
    await go(page, `tasks/${taskId}/media`);
    await page.getByRole("switch", { name: new RegExp(fixture.server_name) }).click();
    const unbound = await submitted(
      page,
      "PUT",
      `/api/v1/sync-tasks/${taskId}/servers`,
      page.getByRole("button", { name: "保存绑定", exact: true }),
      200,
    );
    assert.deepEqual(unbound.request.postDataJSON(), []);
    assert.deepEqual(unbound.data, []);
    const response = await playback.goto(playbackUrl("allowed-client"));
    assert.equal(response.status(), 200);
    assert.equal(response.url(), fixture.cdn_url);
    assert.equal((await response.request().redirectedFrom().response()).status(), 302);
    assert.equal(cdnResponses, 2);
    assert.equal(transport.forwards(), 2);
    refused = true;
  });
  if (!refused) return;

  await t.test("saved webhook reports acceptance, refusal and timeout without retries", async (t) => {
    const received = [];
    let reply = 204;
    const receiver = createServer((req, res) => {
      const chunks = [];
      req.on("data", chunk => chunks.push(chunk));
      req.on("end", () => {
        received.push({
          method: req.method,
          event: JSON.parse(Buffer.concat(chunks).toString()).event,
          credentials: !!(req.headers.authorization || req.headers.cookie || req.headers["x-vane-csrf"]),
        });
        if (reply !== null) res.writeHead(reply).end("private-response");
      });
    });
    await new Promise((resolve, reject) => {
      receiver.once("error", reject);
      receiver.listen(0, "127.0.0.1", resolve);
    });
    t.after(() => {
      receiver.close();
      receiver.closeAllConnections();
    });
    await go(page, "settings/notifications");
    await page.getByRole("switch", { name: /启用通知/ }).check({ force: true });
    await page.getByLabel("通知格式").selectOption("webhook");
    const address = page.getByLabel("接收地址（加密存储）");
    await address.fill(`http://127.0.0.1:${receiver.address().port}/private-hook`);
    const saved = await submitted(page, "PUT", "/api/v1/settings/policies/notifications",
      page.getByRole("button", { name: "保存通知设置" }), 200);
    assert.ok(!JSON.stringify(saved.data).includes("private-hook"));
    const version = saved.data.notifications.version;
    assert.match(version, uuidPattern);
    const send = page.getByRole("button", { name: "发送测试通知" });
    const cases = [[204, "sent"], [403, "http_rejected"], [null, "transport_failed"]];
    for (const [index, [status, code]] of cases.entries()) {
      // Respect the real process-wide cooldown between manual sends.
      if (index) await new Promise(resolve => setTimeout(resolve, 5100));
      reply = status;
      const start = performance.now();
      const { data, request } = await submitted(page, "POST", "/api/v1/settings/notifications/test", send, 200);
      if (status === null) assert.ok(performance.now() - start >= 4900);
      assert.deepEqual(request.postDataJSON(), { expected_version: version });
      assert.equal(data.settings_version, version);
      assert.equal(data.code, code);
      assert.equal(data.http_status, status);
      assert.equal(data.success, code === "sent");
      assert.equal(received.length, index + 1);
      assert.deepEqual(received[index], {method:"POST", event:"notification_test", credentials:false});
      assert.ok(!/private-hook|private-response/.test(JSON.stringify(data)));
      await page.getByRole("status").filter({hasText:"测试时间"}).filter({hasText:data.message}).waitFor();
      assert.equal(await address.inputValue(), "");
    }
  });

  await t.test("playback preview evaluates an unsaved draft without changing live policies", async () => {
    const before = (await browserApi(page, "/api/v1/settings/policies")).data;
    await go(page, "media/rules");
    await page.getByRole("button", { name: "添加规则" }).click();
    await page.getByLabel("规则 1 播放方式", { exact: true }).selectOption("origin");
    await page.locator("summary").filter({ hasText: "匹配条件" }).click();
    await page.getByLabel("规则 1 媒体用户 ID（每行一项）", { exact: true }).fill("9007199254740993");
    await page.getByLabel("规则 1 来源 CIDR（每行一项）", { exact: true }).fill("2001:db8::/32");
    await page.getByText("模拟播放请求", { exact: true }).click();
    await page.getByLabel("模拟媒体用户 ID", { exact: true }).fill("9007199254740993");
    await page.getByLabel("模拟来源 IP", { exact: true }).fill("2001:db8::1");
    const preview = await submitted(
      page,
      "POST",
      "/api/v1/previews/playback-rules",
      page.getByRole("button", { name: "试跑播放规则", exact: true }),
      200,
    );
    assert.deepEqual(preview.data, { action: "origin", matched_rule_index: 0 });
    await page.getByRole("status").filter({ hasText: "首条命中规则 #1" }).waitFor();
    const after = (await browserApi(page, "/api/v1/settings/policies")).data;
    assert.deepEqual(after.playback_rules, before.playback_rules);
    assert.equal(after.revision, before.revision);
    await page.getByLabel("模拟媒体用户 ID", { exact: true }).fill("");
    const fallback = await submitted(
      page,
      "POST",
      "/api/v1/previews/playback-rules",
      page.getByRole("button", { name: "试跑播放规则", exact: true }),
      200,
    );
    assert.deepEqual(fallback.data, { action: "redirect", matched_rule_index: null });
    assert.equal(cdnResponses, 2, "simulated policy never fetches media");
  });

  await t.test("live organizer recalculates 100 loaded files without another cloud read or saved plan", async () => {
    const page = await context.newPage();
    await page.goto(fixture.admin_url + "/#/storage/organizer");
    await page.getByRole("button",{name:"新增收件箱",exact:true}).click();
    const editor = page.getByRole("dialog",{name:"新增收件箱规则"});
    await editor.getByLabel("选择收件箱目录").click();
    await editor.getByRole("button",{name:"Inbox",exact:true}).click();
    await editor.getByRole("button",{name:"选择当前目录"}).click();
    await editor.getByRole("button",{name:"加载收件箱预览"}).click();
    const live = editor.getByRole("region",{name:"实时整理预览"});
    await live.getByText(/预演就绪 100 项/).waitFor();
    await editor.getByText(/视频筛选 ·/).click();
    const requests = [];
    const track = req => {
      if(req.method()!=="GET" || req.url().includes("/directories?")) requests.push(new URL(req.url()).pathname);
    };
    page.on("request",track);
    const changes = Array(3).fill([["500 MiB", 0], ["100 MiB", 100]]).flat();
    for (const [size, ready] of changes) {
      const input = editor.getByLabel("最小主视频大小");
      await input.evaluate((el,count) => el.addEventListener("change",() => {
        window.previewElapsed = undefined;
        const start=performance.now();
        const panel=document.querySelector('[aria-label="实时整理预览"]');
        const observer=new MutationObserver(() => {
          if (!panel.textContent.includes("预演就绪 "+count+" 项")) return;
          observer.disconnect();
          window.previewElapsed=performance.now()-start;
        });
        observer.observe(panel,{childList:true,subtree:true,characterData:true});
      },{once:true}),ready);
      await input.selectOption({label:size});
      await live.getByText(new RegExp("预演就绪 " + ready + " 项")).waitFor();
      const duration = await page.evaluate(() => window.previewElapsed);
      assert.ok(Number.isFinite(duration));
      console.log("DAY-12", size, Math.round(duration), "ms");
    }
    page.off("request",track);
    assert.deepEqual(requests, Array(changes.length).fill("/api/v1/previews/organizer-rule"));
    await page.close();
  });

  assert.deepEqual(pageErrors, [], "no uncaught errors from the real frontend");
  assert.deepEqual(
    await page.evaluate(() => window.cspViolations),
    [],
    "the embedded CSP remains enforced",
  );
  await writeFile(fixture.result_path, JSON.stringify({ task_id: taskId, run_id: runId }));
});
