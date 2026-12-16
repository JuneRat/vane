import { useState } from "react";
import { Badge } from "../../components/ui/Badge";
import { Button } from "../../components/ui/Button";
import { Field, FieldGrid, Input, Select, Switch } from "../../components/ui/FormControls";
import { namingInputs, type RenameOperation, type RenamePipeline, type RenameStep } from "./organizer";

const operations: Record<RenameOperation["kind"], string> = { REPLACE: "正则替换", EXTRACT: "正则提取", UPPERCASE: "转大写", LOWERCASE: "转小写" };

export function RenamePipelineEditor({ title, folder = false, value, onChange }: { title: string; folder?: boolean; value: RenamePipeline; onChange: (value: RenamePipeline) => void }) {
  const [expanded, setExpanded] = useState<number | null>(null);
  const update = (index: number, patch: Partial<RenameStep>) => onChange({ ...value, steps: value.steps.map((s, i) => i === index ? { ...s, ...patch } : s) });
  const move = (index: number, direction: number) => {
    const steps = [...value.steps];
    [steps[index], steps[index + direction]] = [steps[index + direction], steps[index]];
    onChange({ ...value, steps }); setExpanded(index + direction);
  };
  return <fieldset aria-label={title} className="min-w-0 space-y-3 rounded-lg border border-line p-3">
    <legend className="px-1 text-sm font-medium text-ink">{title}</legend>
    <Field><span>管道输入</span><Select aria-label={`${title}输入`} value={value.input} onChange={(e) => onChange({ ...value, input: e.target.value as RenamePipeline["input"] })}>
      {Object.entries(namingInputs).filter(([input]) => !folder || input === "VIDEO_STEM" || input === "DIRECTORY_NAME").map(([input, label]) => <option key={input} value={input}>{label}</option>)}
    </Select></Field>
    {!value.steps.length && <p className="text-xs text-muted">没有步骤时直接使用输入名称。多个视频须产出相同文件夹名和各自唯一的视频名。</p>}
    {value.steps.map((step, index) => {
      const label = `${title}步骤 ${index + 1}`;
      const operation = step.operation;
      const setKind = (kind: RenameOperation["kind"]) => {
        if (kind === "UPPERCASE" || kind === "LOWERCASE") return update(index, { operation: { kind } });
        const pattern = "pattern" in operation ? operation.pattern : "";
        const replacement = "replacement" in operation ? operation.replacement : "";
        update(index, { operation: kind === "EXTRACT" ? { kind, pattern, replacement } : { kind, pattern, replacement, replace_all: true, require_match: false } });
      };
      return <details key={index} open={expanded === index}
        onInvalidCapture={event => {
          const step = event.currentTarget;
          if (step.closest("form")?.querySelector("input:invalid, select:invalid, textarea:invalid") !== event.target) return;
          step.open = true;
          setExpanded(index);
        }}
        className="min-w-0 rounded-lg border border-line">
        <summary className="cursor-pointer px-3 py-2 text-xs text-secondary" onClick={(e) => { e.preventDefault(); setExpanded(expanded === index ? null : index); }} aria-label={`编辑${label}`}>
          <span className="wrap-anywhere">{index + 1}. {step.name || "未命名步骤"} · {operations[operation.kind]}</span>{!step.enabled && <Badge tone="neutral">已停用</Badge>}
        </summary>
        <div className="space-y-3 border-t border-line p-3">
          <FieldGrid>
            <Field><span>步骤名称</span><Input aria-label={`${label}名称`} required maxLength={64} value={step.name} onChange={(e) => update(index, { name: e.target.value })} /></Field>
            <Field><span>操作</span><Select aria-label={`${label}操作`} value={operation.kind} onChange={(e) => setKind(e.target.value as RenameOperation["kind"])}>{Object.entries(operations).map(([kind, name]) => <option key={kind} value={kind}>{name}</option>)}</Select></Field>
          </FieldGrid>
          {"pattern" in operation && <>
            <Field><span>匹配正则</span><Input aria-label={`${label}正则`} className="font-mono" required maxLength={256} value={operation.pattern} placeholder="例如 (?P<title>.+)_(\d{4})" onChange={(e) => update(index, { operation: { ...operation, pattern: e.target.value } })} /></Field>
            <Field><span>{operation.kind === "EXTRACT" ? "提取结果" : "替换内容（留空即删除）"}</span><Input aria-label={`${label}替换内容`} className="font-mono" maxLength={1024} value={operation.replacement} placeholder="例如 ${2}-${title}" onChange={(e) => update(index, { operation: { ...operation, replacement: e.target.value } })} /></Field>
          </>}
          {operation.kind === "REPLACE" && <>
            <Switch label={`${label}替换全部匹配`} checked={operation.replace_all} onChange={(v) => update(index, { operation: { ...operation, replace_all: v } })} />
            <Switch label={`${label}必须命中`} checked={operation.require_match} onChange={(v) => update(index, { operation: { ...operation, require_match: v } })} />
          </>}
          {operation.kind === "EXTRACT" && <p className="text-xs text-muted">必须命中；整个输出由捕获组模板生成。多次匹配产出不同结果时，视为歧义并跳过。</p>}
          <Switch label={`${label}启用`} checked={step.enabled} onChange={(v) => update(index, { enabled: v })} />
          <div className="flex flex-wrap gap-2">
            <Button type="button" size="sm" variant="secondary" aria-label={`${label}上移`} disabled={index === 0} onClick={() => move(index, -1)}>上移</Button>
            <Button type="button" size="sm" variant="secondary" aria-label={`${label}下移`} disabled={index === value.steps.length - 1} onClick={() => move(index, 1)}>下移</Button>
            <Button type="button" size="sm" variant="ghost" aria-label={`${label}删除`} onClick={() => { onChange({ ...value, steps: value.steps.filter((_, i) => i !== index) }); setExpanded(null); }}>删除</Button>
          </div>
        </div>
      </details>;
    })}
    <Button type="button" size="sm" variant="secondary" disabled={value.steps.length >= 32} onClick={() => {
      onChange({ ...value, steps: [...value.steps, { name: "新步骤", enabled: true, operation: { kind: "REPLACE", pattern: "", replacement: "", replace_all: true, require_match: false } }] });
      setExpanded(value.steps.length);
    }}>添加{title}步骤</Button>
  </fieldset>;
}
