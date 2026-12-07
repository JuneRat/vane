import { namingInputs, organizerStatuses, type NamingTrace } from "./organizer";

const statuses: Record<string, string> = { APPLIED: "已应用", DISABLED: "已停用", NO_MATCH: "未匹配，原样通过", REQUIRED_MATCH_MISSING: "必须命中但未匹配", AMBIGUOUS: "多次提取结果有歧义", OUTPUT_LIMIT: "输出超过限制" };
export function OrganizerTraceView({ traces }: { traces: NamingTrace[] }) {
  return <details className="min-w-0 rounded-lg border border-line p-3">
    <summary className="cursor-pointer text-sm font-medium text-ink">每步改名结果（{traces.length} 条管道）</summary>
    <div className="mt-3 space-y-3" aria-label="管道逐步结果">
      {traces.map((trace, index) => <section key={index} className="min-w-0 space-y-2 rounded-lg border border-line p-3 text-xs">
        <p className="text-secondary wrap-anywhere"><strong>{trace.source_name}</strong> · {trace.target === "FOLDER" ? "文件夹名" : "视频名"} · {namingInputs[trace.input_source]}</p>
        <p className="text-muted wrap-anywhere">输入：<code>{trace.input}</code></p>
        <ol className="space-y-2 text-secondary">
          {trace.steps.map((step) => <li key={step.index} className="wrap-anywhere">
            <p>{step.index}. {step.name} · {statuses[step.status] || step.status}</p>
            <p className="mt-1 font-mono text-muted">{step.input} → {step.output === null ? "（停止）" : step.output || "（空）"}</p>
          </li>)}
        </ol>
        <p className="text-secondary wrap-anywhere">输出：<code>{trace.output ?? "（无）"}</code> · {organizerStatuses[trace.status] || trace.status}</p>
      </section>)}
    </div>
  </details>;
}
