import { supportsOrganizer, supportsSync } from "../../lib/drivers";
import { OrganizerLivePreview, type Review } from "./OrganizerLivePreview";
import { DriveBrowser } from "./DriveBrowser";
import { OrganizerInbox, initialFilters } from "./OrganizerInbox";
import { confirmDiscard } from "../../hooks/useUnsavedChanges";
import { useEffect, useRef, useState } from "react";
import { ApiError, type Account, type Task } from "../../api";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { Badge } from "../../components/ui/Badge";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { usePollingQuery } from "../../hooks/usePollingQuery";
import { useConsole } from "../../lib/console";
import { navigate, useRoute } from "../../lib/router";
import { Tabs } from "../../components/ui/Tabs";
import { OrganizerEditor } from "./OrganizerEditor";
import { carrySelection, restoreDraft, selectedSources, OrganizerPlanView } from "./OrganizerPlanView";
import { OrganizerExecutionView } from "./OrganizerExecutionView";
import { archiveSummary, renameSummary, recycleSummary, cleanupLabels, executionStatuses, type NamingEdit, type OrganizerExecution, type OrganizerPlan, type OrganizerRule, type OrganizerRules } from "./organizer";

export function OrganizerPage({browser = false}: {browser?: boolean}) {
  const { call, overview } = useConsole();
  const [showRetired, setShowRetired] = useState(false);
  const [after, setAfter] = useState<string | null>(null);
  const rules = usePollingQuery<OrganizerRules>(call, `/api/v1/organizer/rules${showRetired ? `?retired=true${after ? `&after=${after}` : ""}` : ""}`);
  const accounts = usePollingQuery<Account[]>(call, "/api/v1/accounts");
  const [policies, setPolicies] = useState(()=>location.hash.includes("tab=policies"));
  const [expired, setExpired] = useState<OrganizerPlan>();
  const selectionRequest = useRef<object | undefined>(undefined);
  const retryDraft = useRef<{ids:string[];edits:NamingEdit[]}>({ids:[],edits:[]});
  const [editor, setEditor] = useState<OrganizerRule | "new" | "manual" | null>(null);
  const [inboxFolder,setInboxFolder] = useState<import("../../api").Directory>();
  const [preferred, setPreferred] = useState("");
  const existing = typeof editor === "object" ? editor : null;
  const manual = editor === "manual" || !!existing?.manual;
  const available = (accounts.data ?? []).filter(supportsOrganizer);
  const [carry, setCarry] = useState<{plan:OrganizerPlan; result:ReturnType<typeof carrySelection>}>();
  const [plan, setPlan] = useState<OrganizerPlan | null>(null);
  const showDestinations = browser || editor || plan || rules.data?.rules.some(r =>
    !r.retired_at && !r.manual);
  const tasks = usePollingQuery<Task[]>(call, showDestinations ? "/api/v1/sync-tasks" : null);
  const destinations = tasks.error ? undefined : tasks.data;
  const [inbox, setInbox] = useState(false);
  const [filters, setFilters] = useState(initialFilters);
  const editing = useRef<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const savingName = busy === "naming";
  const planPanel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!plan?.run_id || savingName) return;
    const input = editing.current && document.getElementById("naming-" + editing.current)?.querySelector("input");
    if (input && !input.disabled) {
      input.focus();
      return;
    }
    planPanel.current?.focus({ preventScroll: true });
    planPanel.current?.scrollIntoView({ block: "start" });
  }, [plan?.run_id, inbox, savingName]);

  const [error, setError] = useState("");
  const route = useRoute();
  const executionId = route.query.get("execution_id");
  const executionPanel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (executionId) executionPanel.current?.focus();
  }, [executionId]);
  const setExecutionId = (id: string | null) => navigate("storage/organizer", { execution_id: id || "" });
  const [historyRule, setHistoryRule] = useState<string | null>(null);
  const history = usePollingQuery<{ executions: OrganizerExecution[] }>(call, historyRule ? `/api/v1/organizer/executions?rule_id=${historyRule}` : null);
  const pending = useRef<AbortController | null>(null);
  useEffect(() => () => { pending.current?.abort(); }, []);
  const work = async (key: string, fn: (signal: AbortSignal) => Promise<void>) => {
    if (pending.current) return;
    const controller = new AbortController(); pending.current = controller; setBusy(key); setError("");
    try { await fn(controller.signal); }
    catch (e) { if (!controller.signal.aborted) setError(e instanceof Error ? e.message : "操作失败"); }
    finally { if (!controller.signal.aborted) setBusy(null); pending.current = null; }
  };

  const active = rules.data?.rules.find(r => r.id === plan?.rule_id);
  const handoff = active && plan ? (plan.rename_only
    ? renameSummary(destinations, active, plan.source_path ?? "")
    : archiveSummary(destinations, active, plan.target_path ?? active.target_dir_path)) : "";
  const stale = plan && (!active || active.enabled === false || active.retired_at ||
    (plan.rule_hash && plan.rule_hash !== active.rule_hash));
  const loadPlan = async (rule: OrganizerRule, scan: boolean, asInbox: boolean, review?: Review) => {
    if (!await confirmDiscard()) return;
    await work(rule.id, async signal => {
      if (scan) setPlan(null);
      const result = scan
        ? await call<OrganizerPlan>(`/api/v1/organizer/rules/${rule.id}/plan`, "POST", review && {...review, rule_hash:rule.rule_hash}, signal)
        : await call<OrganizerPlan>(`/api/v1/organizer/runs/${rule.latest_run!.run_id}`, "GET", undefined, signal);
      if (!signal.aborted) {
        editing.current = null;
        if (rule.id !== plan?.rule_id || stale) setFilters(initialFilters);
        setPlan(result);
        setInbox(asInbox);
      }

    });
  };
  const isolate = async (ids: string[], hold: boolean) => {
    if (!active || !plan || !await confirmAction(`${hold ? "隔离" : "解除隔离"} ${ids.length} 项？文件保留在网盘原处。当前规则的旧预演将失效。`)) return;
    await work(active.id, async signal => {
      await call(`/api/v1/organizer/rules/${active.id}`, "PATCH", { isolation: { rule_hash: active.rule_hash, source_ids: ids, isolate: hold, run_id: plan.run_id, plan_hash: plan.draft ? plan.plan_hash : undefined } }, signal);
      if (!signal.aborted) setPlan(null);
      await rules.reload();
    });
  };
  return <div className="space-y-4">
    {browser && <ol aria-label="整理步骤" className="flex flex-wrap gap-3 text-xs text-secondary">
      <li className={!plan ? "font-bold text-accent" : ""}>1 选择范围与策略</li>
      <li>2 预览与修改名称</li>
      <li className={plan ? "font-bold text-accent" : ""}>3 复核并执行</li>
    </ol>}
    {browser ? <>
      <div hidden={!!plan}>
        <DriveBrowser tasks={destinations} accounts={(accounts.data ?? []).filter(supportsSync)} rules={rules.data?.rules ?? []} busy={!!busy}
          create={(id,folder) => { setPreferred(id); setInboxFolder(folder); setEditor(folder ? "new" : "manual"); }}
          preview={(rule, page, ids, addon_order, target, review, rename_only) => void work(rule.id, async signal => {
            const request = {
              account_id: rule.account_id, rule_hash: rule.rule_hash, parent_id: page.current.id,
              parent_path: page.current.path, ids, addon_order, rename_only,
              target_dir_id: target?.id, target_dir_path: target?.path,
            };
            const result = await call<OrganizerPlan>(`/api/v1/organizer/rules/${rule.id}/selection`, "POST", {
              ...request,review: review && {...review, rule_hash:rule.rule_hash},
            }, signal);
            if (!signal.aborted) {
              selectionRequest.current = request;
              setCarry({plan:result,result:selectedSources(result,ids)});
              setPlan(result);
            }
          })} />
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-secondary">
        {plan && <Button size="sm" variant="secondary" disabled={!!busy} onClick={async () => {
          if (await confirmDiscard()) { setPlan(null); setError(""); }
        }}>返回网盘选择</Button>}
        <a className="text-accent" href="#/storage/organizer?tab=policies">管理策略</a>
      </div>
      {(error || rules.error || accounts.error) && <p role="alert" className="text-sm text-danger">{error || rules.error || accounts.error}</p>}
    </> : <Card title="收件箱与整理策略" actions={<>
      <Button variant="ghost" disabled={!!busy} onClick={async () => {
        if (await confirmDiscard()) { setPlan(null); setShowRetired(!showRetired); setAfter(null); }
      }}>{showRetired ? "返回当前" : "退役历史"}</Button>
      {available.length > 0 && !showRetired && <Button disabled={!!busy} onClick={() => setEditor(policies ? "manual" : "new")}>
        {policies ? "新增策略" : "新增收件箱"}
      </Button>}
    </>}>
      <Tabs label="整理分类" items={[["inbox","收件箱"],["policy","整理策略"]]} value={policies?"policy":"inbox"}
        onChange={async value=>{
          if (busy || !await confirmDiscard()) return;
          setPolicies(value==="policy"); setPlan(null); setHistoryRule(null); setError("");
        }}/>
      {overview?.recovery?.held && <p role="alert">维护或恢复保护中，暂不可执行整理。</p>}
      {(rules.error || error) && <p role="alert" className="mb-3 text-xs text-danger wrap-anywhere">{error || rules.error}</p>}
      {rules.loading && <p role="status" className="text-xs text-muted">正在读取整理配置…</p>}
      {accounts.error && <p role="alert" className="text-sm text-danger">无法读取网盘账号，请刷新重试。{accounts.error}</p>}
      {!!accounts.data?.length && !available.length && <p>当前账号不支持整理。</p>}
      {!accounts.error && accounts.data?.length === 0 && !showRetired && (
        <p className="text-sm text-secondary">请先<a href="#/storage/sources?add=organizer" className="font-medium text-accent">添加网盘账号</a>。</p>
      )}
      {rules.data && !rules.data.rules.some(r => !!r.manual===policies) && (showRetired || available.length > 0) && (
        <p className="text-sm text-muted">{showRetired ? "没有已退役的规则。" : policies ? "暂无整理策略" : "暂无收件箱"}</p>
      )}
      <div className="space-y-3">{rules.data?.rules.filter(r=>!!r.manual===policies).map((rule) => <section key={rule.id} className="min-w-0 rounded-lg border border-line p-3">
        <div className="flex flex-wrap items-start justify-between gap-2"><h3 className="text-sm font-semibold text-ink wrap-anywhere">{rule.name}</h3><Badge>{rule.retired_at ? "已退役" : rule.enabled === false ? "已停用" : !rule.manual && rule.config.cleanup_mode === "DELETE" ? "云端删除（仅预演）" : cleanupLabels[rule.config.cleanup_mode]}</Badge></div>
        <p className="mt-1 text-xs text-secondary wrap-anywhere"><code>{rule.manual ? "手动选择" : rule.source_dir_path}</code> → <code>{rule.target_dir_path || "原地改名或临时选目标"}</code></p>
        {rule.manual && <p className="mt-1 text-xs text-secondary">
          {rule.config.layout==="SEASONS" ? "剧集分季" : rule.config.layout==="PRESERVE" ? "保留原目录" : "按作品归档"} · {rule.config.ai_fallback_enabled ? "AI 兜底已启用" : "本地命名"} · 关联收件箱 {rules.data?.rules.filter(r=>r.policy_id===rule.id).map(r=>r.name).join("、") || "无"}
        </p>}
        {!rule.manual && !rule.retired_at && rule.config.auto_execute && (() => {
          const account = available.find(a=>a.id===rule.account_id);
          const ready = account?.status==="ACTIVE" && account.events?.configured && account.events.enabled && !account.events.issue_code;
          return <p className="text-xs">{ready ? "事件同步已就绪" : <a href="#/storage/sources">事件未就绪，检查网盘授权</a>}</p>;
        })()}
        {!rule.manual && !rule.retired_at && <p className="mt-1 text-xs text-secondary wrap-anywhere">{archiveSummary(destinations,rule)}</p>}
        {rule.policy_id && <p className="text-xs text-secondary">整理策略 · {rules.data?.rules.find(r => r.id === rule.policy_id)?.name ?? "已关联"}</p>}
        {rule.config.auto_execute && <p className="mt-2 text-xs text-secondary">自动归档 · {rule.enabled !== false && rule.baseline_revision ? `已保护 ${rule.protected_count} 项存量，仅处理新增资源` :
            <>已暂停，请先核对存量。<Button size="sm" disabled={!!busy || overview?.recovery?.held || !!rule.retired_at} onClick={async () => {
              if (await confirmAction(`只读核对当前顶层文件和目录，全部保留。以后新增的资源将自动归档到 ${rule.target_dir_path}，旧目录内新增的文件需手动处理。${archiveSummary(destinations,rule)}`)) {
                await work(rule.id,async signal => { await call(`/api/v1/organizer/rules/${rule.id}`, "PATCH", {enabled:true, expected_updated_at:rule.updated_at},signal); await rules.reload(); });
              }
            }}>核对存量并启用</Button></>}</p>}
        {rule.latest_run && <p className="mt-2 text-xs text-muted">最近预演就绪 {rule.latest_run.stats.ready} / {rule.latest_run.stats.items} 项</p>}
        <div className="mt-3 flex flex-wrap gap-2">
          {available.some(a => a.id === rule.account_id) && <>
          <Button size="sm" variant="secondary" disabled={!!busy || !!rule.retired_at} onClick={() => setEditor(rule)}>编辑</Button>
          {rule.manual ? <Button size="sm" disabled={!!busy || !!rule.retired_at || rule.enabled === false}
            onClick={() => navigate("storage/files", {account_id:rule.account_id, policy:rule.id})}>去网盘选择</Button> : <OrganizerLivePreview
              key={JSON.stringify([rule.account_id, rule.source_dir_id, rule.source_dir_path])}
              revision={rule.rule_hash ?? undefined} account={rule.account_id} source={{id:rule.source_dir_id,path:rule.source_dir_path}} config={rule.config}
              target={rule.target_dir_path} busy={!!busy || !!rule.retired_at || rule.enabled === false}
              check={review => void loadPlan(rule, true, false, review)} />}
          </>}
          {rule.latest_run && <Button size="sm" variant="ghost" disabled={!!busy} onClick={() => void loadPlan(rule, false, false)}>查看最近计划</Button>}
          {rule.latest_run && !rule.manual && !showRetired && <Button size="sm" variant="secondary" disabled={!!busy} onClick={() => void loadPlan(rule, false, true)}>待处理中心{rule.config.isolated_sources?.length ? ` · 已隔离 ${rule.config.isolated_sources.length}` : ""}</Button>}
          <Button size="sm" variant="ghost" disabled={!!busy} onClick={() => setHistoryRule(rule.id)}>执行记录</Button>
          {!rule.retired_at && <details className="w-full text-xs text-secondary">
            <summary className="cursor-pointer py-2">管理{rule.manual ? "策略" : "收件箱"}</summary>
            <div className="flex flex-wrap gap-2">
              <Button size="sm" variant="ghost" disabled={!!busy} onClick={async () => {
                if (rule.enabled === false && rule.config.auto_execute && !await confirmAction(`核对存量并自动归档新增资源至 ${rule.target_dir_path}？${archiveSummary(destinations,rule)}`)) return;
                void work(rule.id, async (signal) => { await call(`/api/v1/organizer/rules/${rule.id}`, "PATCH", {enabled: rule.enabled === false, expected_updated_at:rule.updated_at}, signal); await rules.reload(); }); }}>{rule.enabled === false ? "启用" : "停用"}{rule.manual ? "策略" : "收件箱"}</Button>
              <Button size="sm" variant="ghost" disabled={!!busy || !!rule.retired_at} onClick={async () => { if (!await confirmAction(`永久退役${rule.manual ? "策略" : "收件箱"}“${rule.name}”？保留所有计划、执行与占用依据，不能重新启用。`)) return; void work(rule.id, async (signal) => { await call(`/api/v1/organizer/rules/${rule.id}`, "DELETE", undefined, signal); setPlan(null); await rules.reload(); }); }}>退役{rule.manual ? "策略" : "收件箱"}</Button>
            </div>
          </details>}
        </div>
      </section>)}</div>
      {showRetired && <div className="flex gap-2 mt-3"><Button variant="ghost" size="sm" disabled={!after} onClick={() => setAfter(null)}>第一页</Button><Button variant="ghost" size="sm" disabled={!rules.data?.next} onClick={() => setAfter(rules.data!.next!)}>下一页</Button></div>}
    </Card>}
    {plan && <div ref={planPanel} tabIndex={-1} role="region" aria-label="预演结果" className="scroll-mt-20">
      {expired===plan && <p role="alert" className="text-sm text-warn">计划已失效。重新核对后会保留未变化的选择，恢复的名称需再次应用。
        <Button size="sm" disabled={!!busy || !!stale || !active} onClick={()=>active && void work("recheck",async signal=>{
          const next = await call<OrganizerPlan>(`/api/v1/organizer/rules/${active.id}/${browser ? "selection" : "plan"}`, "POST",
            browser ? selectionRequest.current : undefined,signal);
          if (signal.aborted) return;
          const {ids,edits} = retryDraft.current;
          setCarry({plan:next,result:restoreDraft(plan,next,ids,edits)});
          setExpired(undefined);
          setPlan(next);
        })}>重新预览</Button></p>}
      {stale && <p role="alert" className="text-sm text-warn">规则或目标已变化，旧预演仅供查看。请核对规则并重新预演。</p>}
      {inbox && active && !showRetired && !stale ? <Card title="待处理中心" description={active.name} actions={<Button size="sm" disabled={!!busy} onClick={() => setInbox(false)}>查看完整预演</Button>}>
        <OrganizerInbox filters={filters} setFilters={setFilters} key={plan.run_id + ":" + plan.plan_hash} plan={plan} rule={active} busy={!!busy} onScan={() => void loadPlan(active, true, true)} onIsolation={(ids, hold) => void isolate(ids, hold)} onEdit={id => {
          editing.current = id;
          setInbox(false);
        }} />
      </Card> : <Card title="核对整理结果" description={plan.source_path ? [active?.name, plan.rename_only ? "原地改名 · " + plan.source_path : plan.source_path + " → " + (plan.target_path ?? active?.target_dir_path)].join(" · ") : active?.name}>
      {!stale && active && !active.manual && !showRetired && <Button variant="ghost" size="sm" disabled={!!busy} onClick={async () => {
        if (await confirmDiscard()) setInbox(true);
      }}>返回待处理中心</Button>}
      {!stale && plan.draft && !plan.execution && handoff && <p className="text-sm wrap-anywhere">{handoff}</p>}
      {plan.draft && !plan.execution && <p className="text-xs text-muted">确认执行后才会保存记录。核对结果临时保留，过期后请重新核对。</p>}
      <OrganizerPlanView carry={carry?.plan === plan ? carry.result : undefined} key={JSON.stringify([plan.run_id, plan.plan_hash, !!stale])} plan={plan} selection={!stale} busy={!!busy || !!stale || !!rules.error || !!overview?.recovery?.held || expired===plan} onNaming={!plan.draft || plan.execution ? undefined : async (edits, retry_ai, selected) => {
        if (pending.current) throw new Error("当前操作尚未完成");
        const controller = new AbortController();
        pending.current = controller;
        setBusy("naming");
        try {
          const next = await call<OrganizerPlan>(`/api/v1/organizer/runs/${plan.run_id}/naming`, "POST", {plan_hash: plan.plan_hash, edits, retry_ai}, controller.signal);
          if (!controller.signal.aborted) {
            setCarry({plan:next,result:carrySelection(plan,next,selected)});
            setPlan(next);
          }
        } catch (error) {
          if (!controller.signal.aborted && error instanceof ApiError && error.code==="organizer_preview_stale") {
            retryDraft.current={ids:selected,edits};
            setExpired(plan);
          }
          throw error;
        } finally {
          if (!controller.signal.aborted) setBusy(null);
          pending.current = null;
        }
      }} onExecute={async (ids) => {
      const chosen = plan.items.filter(i => ids.includes(i.item_id));
      const recycle = plan.cleanup_mode === "DELETE" && plan.source_path ? recycleSummary(chosen) : null;
      const files = chosen.flatMap((i) => i.files);
      const metadata = files.filter(f=>f.metadata).length;
      const subtitles = files.filter((f) => f.subtitle).length;
      const cleanupNote = plan.cleanup_mode === "MOVE_TO_TRASH_DIR"
        ? "残留源目录及杂项将移入杂项回收目录（不执行永久删除）。"
        : recycle?.count ? "归档后将清理杂项，下一步确认清单。" : "杂项和原目录全部保留。";
      const names = chosen.slice(0,5).map(i=>i.source.source_name+" → "+(i.folder_name || i.files[0]?.target_name || "原目录")).join("、");
      if (!await confirmAction(names + (chosen.length > 5 ? " 等" : "") + "。 " + (plan.rename_only ? `在 ${plan.source_path} 原地改名 ${ids.length} 项？不移动、不清理。${handoff}` : `执行选中的 ${ids.length} 项整理，移动 ${files.length - subtitles - metadata} 个视频、${subtitles} 个字幕${metadata ? `、${metadata} 个附属文件` : ""}至 ${plan.target_path ?? active?.target_dir_path} 并按预演改名？${cleanupNote}${handoff}`))) return;
      if (recycle?.count && !await confirmAction(`确认将 ${plan.source_path} 下已选条目中的 ${recycle.text} 移入 115 回收站？仅在整批归档核验通过后执行，回收站仍占用空间。`, { ackLabel: "我已核对要清理的文件和目录" })) return;
      await work(plan.run_id!, async signal => {
        try {
          const result = await call<OrganizerExecution>(`/api/v1/organizer/runs/${plan.run_id}/execute`, "POST", {
            plan_hash: plan.plan_hash, selected_item_ids: ids, confirm_recycle_count: recycle?.count,
          },signal);
          if (signal.aborted) return;
          setExecutionId(result.execution_id);
          setPlan({...plan, draft:false,execution:result});
          await rules.reload();
        } catch (error) {
          if (!signal.aborted && error instanceof ApiError && error.code==="organizer_preview_stale") {
            retryDraft.current={ids,edits:[]};
            setExpired(plan);
          }
          throw error;
        }
      });
    }} />
      {!plan.draft && <details className="mt-3 text-xs text-muted">
        <summary className="cursor-pointer py-2">计划标识</summary>
        <p className="font-mono wrap-anywhere">计划 ID：{plan.run_id} · 摘要：{plan.plan_hash}</p>
      </details>}
      {plan.execution && <Button size="sm" variant="ghost" onClick={() => setExecutionId(plan.execution!.execution_id)}>查看此计划的执行</Button>}</Card>}
    </div>}
    {historyRule && <Card title="整理执行历史" description="最近 50 次执行；每份核对结果只能执行一次。">{history.error && <p role="alert" className="text-xs text-danger">{history.error}</p>}{history.data?.executions.length === 0 && <p className="text-xs text-muted">此规则尚无执行记录。</p>}<div className="flex flex-wrap gap-2">{history.data?.executions.map((e) => <Button key={e.execution_id} variant="secondary" size="sm" onClick={() => setExecutionId(e.execution_id)}>{executionStatuses[e.status]} · {e.execution_id}</Button>)}</div></Card>}
    {executionId && <div ref={executionPanel} tabIndex={-1} aria-label="当前整理执行" role="region" className="scroll-mt-20">
      <OrganizerExecutionView key={executionId} id={executionId} call={call} busy={!!busy} work={work} />
    </div>}
    {editor && <OrganizerEditor tasks={destinations} rules={rules.data?.rules ?? []} key={existing?.id ?? String(editor)} manual={manual} rule={existing ?? undefined}
      inboxFolder={browser ? inboxFolder : undefined} accounts={browser ? available.filter(a => a.id === preferred) : available}
      call={call} onClose={() => setEditor(null)} save={async draft => {
        await call("/api/v1/organizer/rules" + (existing ? "/" + existing.id : ""), existing ? "PATCH" : "POST",
          existing ? {...draft,expected_updated_at:existing.updated_at} : manual ? {...draft, manual:true} : draft);
        setPlan(null);
        await rules.reload();
      }} />}
  </div>;
}
