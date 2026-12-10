import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { test } from "node:test";
import { chromium } from "playwright-core";

// The ignored Rust regression owns the listeners, database and external mocks.
assert.ok(process.env.VANE_ORGANIZER_REVIEW_FIXTURE, "run the current_directory_browser Rust regression");
const fixture = JSON.parse(process.env.VANE_ORGANIZER_REVIEW_FIXTURE);

test("current directory confirmation with real Vane HTTP and PostgreSQL", {timeout: 30000}, async t => {
  const browser = await chromium.launch({channel: process.env.PLAYWRIGHT_CHANNEL});
  t.after(() => browser.close());
  const context = await browser.newContext({viewport:{width:390,height:844}});
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  page.setDefaultTimeout(6000);
  await page.addInitScript(() => {
    window.cspViolations = [];
    document.addEventListener("securitypolicyviolation", e => window.cspViolations.push(e.violatedDirective));
  });
  const response = await page.goto(fixture.base);
  assert.equal(response.status(), 200);
  assert.ok((await response.headerValue("content-security-policy")).includes("connect-src 'self'"));
  await page.getByLabel("管理员令牌",{exact:true}).fill("test-token");
  await page.getByRole("button",{name:"进入控制台",exact:true}).click();
  await page.getByRole("heading",{name:"近期同步运行",exact:true}).waitFor();
  await page.evaluate(id => { window.location.hash = `#/storage/organizer?execution_id=${id}`; }, fixture.execution_id);
  const select = page.getByLabel("未知写入核验范围",{exact:true});
  await select.selectOption(fixture.mode);
  const path = `/api/v1/organizer/executions/${fixture.execution_id}`;
  const body = {mode:fixture.mode,expected_revision:fixture.revision,expected_journal_hash:fixture.journal_hash,...(!fixture.receipt?{directory_id:"999"}:{})};
  const identity = page.getByLabel("核对的目录 ID",{exact:true});
  if (!fixture.receipt) {
    assert.equal(await page.getByRole("button",{name:"只读核验未知写入",exact:true}).isEnabled(),false);
    await identity.fill("0999");
    assert.equal(await page.getByRole("button",{name:"只读核验未知写入",exact:true}).isEnabled(),false);
    await identity.fill("999");
  } else assert.equal(await identity.count(),0);
  async function mutate(endpoint, data, csrf = true) {
    return page.evaluate(async ({endpoint,data,csrf}) => {
      const session = await (await fetch("/api/v1/session",{headers:{"X-Vane-Client":"browser"}})).json();
      const r = await fetch(endpoint,{method:"POST",headers:{"Content-Type":"application/json","X-Vane-Client":"browser",...(csrf?{"X-Vane-CSRF":session.csrf_token}:{})},body:JSON.stringify(data)});
      return {status:r.status,data:await r.json()};
    }, {endpoint,data,csrf});
  }
  assert.equal((await mutate(`${path}/review`, body, false)).status, 403);
  const previewResponse = page.waitForResponse(r => new URL(r.url()).pathname === `${path}/review` && r.request().method() === "POST");
  await page.getByRole("button",{name:"只读核验未知写入",exact:true}).click();
  const preview = await previewResponse;
  assert.equal(preview.status(), 200, await preview.text());
  assert.deepEqual(preview.request().postDataJSON(), body);
  const evidence = await preview.json();
  const contents = fixture.mode === "current_directory_contents";
  assert.equal(evidence.review.version, contents ? 5 : fixture.mode === "current_directory" ? 3 : 4);
  assert.equal(evidence.review.position, fixture.mode);
  assert.deepEqual(evidence.review.directory,{id:"999",source:fixture.receipt?"receipt":"operator"});
  if (!fixture.receipt) {
    await identity.fill("998");
    assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
    await identity.fill("999");
  }
  const locationText = `当前父目录 ID：${contents || fixture.mode === "current_directory" ? "20" : "10"} · 目录名：${contents ? fixture.directory_name : "浏览器接受目录名称"}`;
  await page.getByText(locationText,{exact:true}).waitFor();
  if (contents) {
    assert.equal(evidence.review.files.length, 1);
    assert.equal(evidence.review.files[0].name, fixture.file_name);
    await page.getByLabel("核验的目录文件",{exact:true}).getByText(fixture.file_name,{exact:false}).waitFor();
  }
  await select.selectOption("planned_layout");
  assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
  await select.selectOption(fixture.mode);
  assert.equal(await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).count(),0);
  await page.getByRole("button",{name:"只读核验未知写入",exact:true}).click();
  await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).click();
  await page.getByRole("dialog").getByRole("button",{name:"取消",exact:true}).click();
  const open = await page.evaluate(async path => (await (await fetch(path,{headers:{"X-Vane-Client":"browser"}})).json()), path);
  assert.equal(open.disposition, null);
  const confirmation = {...body,kind:"abandon_reviewed",expected_review_hash:evidence.review_hash};
  assert.equal((await mutate(`${path}/disposition`, confirmation, false)).status,403);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth > innerWidth),false);
  await mkdir(new URL("../../target/web-console-review/",import.meta.url),{recursive:true});
  await page.screenshot({path:new URL(`../../target/web-console-review/organizer-directory-real-${fixture.mode}-${fixture.receipt}.png`,import.meta.url).pathname,fullPage:true,animations:"disabled"});
  const closeResponse = page.waitForResponse(r => new URL(r.url()).pathname === `${path}/disposition` && r.request().method() === "POST");
  await page.getByRole("button",{name:"确认核验并终止剩余计划",exact:true}).click();
  await page.getByRole("dialog").getByRole("button",{name:"确认",exact:true}).click();
  const closed = await closeResponse;
  assert.equal(closed.status(),200);
  assert.deepEqual(closed.request().postDataJSON(),confirmation);
  await page.getByText("剩余计划已显式终止，占用已解除。已核验的云端效果保留，此执行不能恢复。",{exact:true}).waitFor();
  assert.equal((await mutate(`${path}/disposition`,confirmation)).status,200);
  const wrong = {...confirmation}; delete wrong.mode;
  assert.equal((await mutate(`${path}/disposition`,wrong)).status,409);
  await page.reload();
  await page.getByText(locationText,{exact:true}).waitFor();
  assert.equal(await page.getByRole("button",{name:"只读核验未知写入",exact:true}).count(),0);
  assert.deepEqual(errors,[]);
  assert.deepEqual(await page.evaluate(()=>window.cspViolations),[]);
});
