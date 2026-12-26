import { useState } from "react";
import type { Call } from "../../api";
import { useDraftForm } from "../../hooks/useDraftForm";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Card } from "../../components/ui/Card";
import { Button } from "../../components/ui/Button";
import { Badge } from "../../components/ui/Badge";
import { Field, FieldGrid, Input, Select, Textarea, HelpTip } from "../../components/ui/FormControls";
import { RulePreview } from "../../components/RulePreview";
import { useRulePreview } from "../../hooks/useRulePreview";
import { ArrowDown, ArrowUp, Plus, Trash2 } from "lucide-react";
import { type Policies, type Rule, type Rewrite, type Editor, endpoint, lines, SourceBadge, Restore, PolicySyncBanner, usePoliciesQuery } from "./PolicySettings";

export function PlaybackPoliciesSection() {
  const { data: value, error, reload, call } = usePoliciesQuery();
  return (
    <div className="space-y-5">
      <PolicySyncBanner value={value} error={error} onReload={() => void reload()} />
      {value && (
        <>
          <PlaybackRules value={value.playback_rules} call={call} reload={reload} />
          <Rewrites value={value.direct_link_rewrites} call={call} reload={reload} />
        </>
      )}
    </div>
  );
}

type RuleDraft = {
  action: Rule["action"];
  clients: string;
  user_agents: string;
  user_ids: string;
  source_cidrs: string;
};
const ruleDraft = (rule: Rule): RuleDraft => ({
  action: rule.action,
  clients: rule.clients.join("\n"),
  user_agents: rule.user_agents.join("\n"),
  user_ids: rule.user_ids.join("\n"),
  source_cidrs: rule.source_cidrs.join("\n"),
});
const ruleValues = (rules: RuleDraft[]): Rule[] =>
  rules.map((rule) => ({
    action: rule.action,
    clients: lines(rule.clients),
    user_agents: lines(rule.user_agents),
    user_ids: lines(rule.user_ids),
    source_cidrs: lines(rule.source_cidrs),
  }));

function ruleSummary(rule: RuleDraft) {
  const labels = [
    rule.clients.trim() && "客户端",
    rule.user_agents.trim() && "UA",
    rule.user_ids.trim() && "媒体用户",
    rule.source_cidrs.trim() && "来源网段",
  ].filter(Boolean);
  return labels.join("、");
}

function PlaybackPreview({ rules, call }: { rules: RuleDraft[]; call: Call }) {
  const [sample, setSample] = useState({
    client: "",
    user_agent: "",
    user_id: "",
    source_ip: "",
  });
  const preview = useRulePreview<{
    action: Rule["action"];
    matched_rule_index: number | null;
  }>(call, "/api/v1/previews/playback-rules", { rules, sample });

  return (
    <RulePreview
      title="试跑播放规则"
      description="按顺序匹配当前未保存草稿，返回首条命中的分流动作（不涉及鉴权与实际取链）。"
      busy={preview.busy}
      error={preview.error}
      run={() =>
        void preview.run(() => ({
          rules: ruleValues(rules),
          sample: {
            ...sample,
            user_id: sample.user_id || null,
            source_ip: sample.source_ip.trim() || null,
          },
        }))
      }
    >
      <FieldGrid>
        {(
          [
            ["client", "模拟客户端名称", 256, "如 Infuse / VidHub"],
            ["user_agent", "模拟 UA", 4096, "如 VidHub/3.1"],
            ["user_id", "模拟媒体用户 ID", 256, "留空表示未提供"],
            ["source_ip", "模拟来源 IP", 45, "如 192.168.1.20"],
          ] as const
        ).map(([key, label, maxLength, placeholder]) => (
          <Field key={key}>
            <span>{label}</span>
            <Input
              autoComplete="off"
              className="font-mono"
              maxLength={maxLength}
              value={sample[key]}
              placeholder={placeholder}
              onChange={(event) =>
                setSample({ ...sample, [key]: event.target.value })
              }
            />
          </Field>
        ))}
      </FieldGrid>
      {preview.result && (
        <div
          role="status"
          className="flex flex-wrap items-center gap-2 rounded-lg border border-line bg-surface px-3 py-2 text-xs"
        >
          <Badge tone={preview.result.action === "origin" ? "info" : "good"} dot>
            {preview.result.action === "origin" ? "透明回源" : "302 直链"}
          </Badge>
          <span className="text-ink">
            {preview.result.matched_rule_index === null
              ? "未命中任何规则，采用默认 302 直链"
              : `首条命中规则 #${preview.result.matched_rule_index + 1}`}
          </span>
        </div>
      )}
    </RulePreview>
  );
}

function PlaybackRules({ value, call, reload }: Editor<Rule[]>) {
  const draft = useDraftForm({
    version: value.version,
    rules: value.value.map(ruleDraft),
  });
  const { act, busy } = useAsyncAction(reload);
  const reset = (saved: Policies) =>
    draft.reset({
      version: saved.playback_rules.version,
      rules: saved.playback_rules.value.map(ruleDraft),
    });
  const update = (index: number, changes: Partial<RuleDraft>) =>
    draft.set({
      ...draft.value,
      rules: draft.value.rules.map((rule, i) =>
        i === index ? { ...rule, ...changes } : rule,
      ),
    });
  const move = (index: number, offset: number) => {
    const rules = [...draft.value.rules];
    [rules[index], rules[index + offset]] = [rules[index + offset], rules[index]];
    draft.set({ ...draft.value, rules });
  };

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          播放分流规则
          <SourceBadge source={value.source} />
          <HelpTip text="自上而下首条命中生效。不同条件类别间 AND，同类别多行间 OR；空条件匹配全部，未命中默认 302 直链。双层鉴权始终先执行。" />
        </span>
      }
      description="从上到下使用第一条匹配规则。不同条件须同时满足，同类条件匹配任意一项即可。"
      actions={
        <div className="flex items-center gap-1.5">
          <Restore
            kind="playback_rules"
            source={value.source}
            version={value.version}
            busy={busy}
            restore={async (fn, message) =>
              act(async () => {
                const saved = await fn();
                if (saved) reset(saved as Policies);
                return typeof saved === "string" ? saved : undefined;
              }, message)
            }
          />
          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={busy || draft.value.rules.length >= 64}
            onClick={() =>
              draft.set({
                ...draft.value,
                rules: [
                  ...draft.value.rules,
                  {
                    action: "redirect",
                    clients: "",
                    user_agents: "",
                    user_ids: "",
                    source_cidrs: "",
                  },
                ],
              })
            }
          >
            <Plus size={12} />
            添加规则
          </Button>
        </div>
      }
    >
      <form
        className="space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          void act(async () => {
            const rules = ruleValues(draft.value.rules);
            reset(
              await call<Policies>(endpoint("playback_rules"), "PUT", {
                expected_version: draft.value.version,
                value: rules,
              }),
            );
          }, "播放规则已保存");
        }}
      >
        {draft.value.rules.length === 0 && (
          <p className="rounded-lg border border-line bg-subtle/40 px-3.5 py-3 text-xs text-muted">
            当前无额外分流规则：所有托管 Direct Play 和下载均默认发放单跳 302 直链。
          </p>
        )}

        {draft.value.rules.map((rule, index) => (
          <fieldset
            disabled={busy}
            key={index}
            className="space-y-3 rounded-xl border border-line bg-subtle/20 p-4"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <span className="font-mono text-xs font-semibold text-ink">
                  规则 #{index + 1}
                </span>
                <Select
                  aria-label={`规则 ${index + 1} 播放方式`}
                  className="w-36"
                  value={rule.action}
                  onChange={(event) =>
                    update(index, {
                      action: event.target.value as Rule["action"],
                    })
                  }
                >
                  <option value="redirect">302 直链</option>
                  <option value="origin">透明回源</option>
                </Select>
              </div>
              <div className="flex items-center gap-1">
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  aria-label={`上移规则 ${index + 1}`}
                  disabled={busy || index === 0}
                  onClick={() => move(index, -1)}
                >
                  <ArrowUp size={13} />
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  aria-label={`下移规则 ${index + 1}`}
                  disabled={busy || index === draft.value.rules.length - 1}
                  onClick={() => move(index, 1)}
                >
                  <ArrowDown size={13} />
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  aria-label={`移除规则 ${index + 1}`}
                  disabled={busy}
                  onClick={() =>
                    draft.set({
                      ...draft.value,
                      rules: draft.value.rules.filter((_, i) => i !== index),
                    })
                  }
                >
                  <Trash2 size={13} />
                </Button>
              </div>
            </div>

            {!ruleSummary(rule) && <p className="text-xs text-warn">
              匹配所有请求{index < draft.value.rules.length - 1 && "，后面的规则不会生效"}
            </p>}
            <details className="space-y-3">
              <summary className="cursor-pointer text-sm font-medium text-ink">
                匹配条件 · {ruleSummary(rule) || "设置条件"}
              </summary>
            <FieldGrid>
              {(
                [
                  ["clients", "客户端名称（每行一项）"],
                  ["user_agents", "UA 子串（每行一项）"],
                  ["user_ids", "媒体用户 ID（每行一项）"],
                  ["source_cidrs", "来源 CIDR（每行一项）"],
                ] as const
              ).map(([key, label]) => (
                <Field key={key}>
                  <span>{label}</span>
                  <Textarea
                    aria-label={`规则 ${index + 1} ${label}`}
                    rows={2}
                    className="min-h-[60px] font-mono text-xs"
                    value={rule[key]}
                    onChange={(event) =>
                      update(index, { [key]: event.target.value })
                    }
                  />
                </Field>
              ))}
            </FieldGrid>
            </details>
          </fieldset>
        ))}

        <details className="space-y-3">
          <summary className="cursor-pointer text-sm font-medium text-ink">模拟播放请求</summary>
          <PlaybackPreview rules={draft.value.rules} call={call} />
        </details>

        <div className="flex justify-end border-t border-line pt-3">
          <Button loading={busy} disabled={!draft.dirty}>
            保存播放规则
          </Button>
        </div>
      </form>
    </Card>
  );
}

function Rewrites({ value, call, reload }: Editor<Rewrite[]>) {
  const draft = useDraftForm({ version: value.version, rules: value.value });
  const { act, busy } = useAsyncAction(reload);
  const reset = (saved: Policies) =>
    draft.reset({
      version: saved.direct_link_rewrites.version,
      rules: saved.direct_link_rewrites.value,
    });

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          直链域名改写
          <SourceBadge source={value.source} />
          <HelpTip text="精确匹配 115 返回的 CDN 域名，替换为你的反代 HTTP(S) 基址，同时保留签名路径、查询串和客户端 UA（最多 32 条）。" />
        </span>
      }
      description="适用于通过自建中转反代加速或统一直链出口"
      actions={
        <div className="flex items-center gap-1.5">
          <Restore
            kind="direct_link_rewrites"
            source={value.source}
            version={value.version}
            busy={busy}
            restore={async (fn, message) =>
              act(async () => {
                const saved = await fn();
                if (saved) reset(saved as Policies);
                return typeof saved === "string" ? saved : undefined;
              }, message)
            }
          />
          <Button
            type="button"
            variant="secondary"
            size="sm"
            disabled={busy || draft.value.rules.length >= 32}
            onClick={() =>
              draft.set({
                ...draft.value,
                rules: [...draft.value.rules, { from_host: "", to_base: "" }],
              })
            }
          >
            <Plus size={12} />
            添加改写
          </Button>
        </div>
      }
    >
      <form
        className="space-y-4"
        onSubmit={(event) => {
          event.preventDefault();
          void act(async () => {
            reset(
              await call<Policies>(endpoint("direct_link_rewrites"), "PUT", {
                expected_version: draft.value.version,
                value: draft.value.rules.map((rule) => ({
                  from_host: rule.from_host.trim(),
                  to_base: rule.to_base.trim(),
                })),
              }),
            );
          }, "直链改写已保存");
        }}
      >
        {draft.value.rules.length === 0 && (
          <p className="rounded-lg border border-line bg-subtle/40 px-3.5 py-3 text-xs text-muted">
            当前保留 115 返回的原始直链地址。
          </p>
        )}

        {draft.value.rules.map((rule, index) => (
          <div
            key={index}
            className="grid grid-cols-1 items-end gap-2.5 rounded-xl border border-line bg-subtle/20 p-3.5 md:grid-cols-[1fr_1.4fr_auto]"
          >
            <Field>
              <span>源域名 #{index + 1}</span>
              <Input
                required
                className="font-mono"
                value={rule.from_host}
                maxLength={255}
                onChange={(event) =>
                  draft.set({
                    ...draft.value,
                    rules: draft.value.rules.map((old, i) =>
                      i === index ? { ...old, from_host: event.target.value } : old,
                    ),
                  })
                }
                placeholder="cdnfhnfile.115cdn.net"
              />
            </Field>
            <Field>
              <span>目标基址（HTTP/HTTPS）</span>
              <Input
                required
                type="url"
                className="font-mono"
                value={rule.to_base}
                maxLength={8192}
                onChange={(event) =>
                  draft.set({
                    ...draft.value,
                    rules: draft.value.rules.map((old, i) =>
                      i === index ? { ...old, to_base: event.target.value } : old,
                    ),
                  })
                }
                placeholder="https://relay.example/115"
              />
            </Field>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              aria-label={`移除改写 ${index + 1}`}
              disabled={busy}
              onClick={() =>
                draft.set({
                  ...draft.value,
                  rules: draft.value.rules.filter((_, i) => i !== index),
                })
              }
            >
              <Trash2 size={14} />
            </Button>
          </div>
        ))}

        <div className="flex justify-end border-t border-line pt-3">
          <Button loading={busy} disabled={!draft.dirty}>
            保存直链改写
          </Button>
        </div>
      </form>
    </Card>
  );
}
