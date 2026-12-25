import { formatError } from "../../lib/format";
import { useState } from "react";
import { base, type Call } from "../../api";
import { Button } from "../ui/Button";
import { Input } from "../ui/FormControls";
import { confirmAction } from "../ui/ConfirmDialog";
import { toast } from "../ui/Toast";
import { ArrowUpRight, Check, KeyRound, Pencil, Trash2 } from "lucide-react";

export type Open115Settings = {
  app_id: string | null;
  source: "database" | "unconfigured";
};

export function Open115AppIdInline({
  value,
  call,
  onSaved,
  defaultOpen = false,
  mode = "full",
  onNavigateSettings,
}: {
  value?: Open115Settings;
  call: Call;
  onSaved: (next: Open115Settings) => void | Promise<unknown>;
  defaultOpen?: boolean;
  mode?: "full" | "auth-guard";
  onNavigateSettings?: () => void;
}) {
  const [editing, setEditing] = useState<boolean | null>(
    defaultOpen ? true : null,
  );
  const [draft, setDraft] = useState(value?.app_id || "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const isEditing =
    editing !== null ? editing : value !== undefined && !value.app_id;

  async function save(e: React.FormEvent) {
    e.preventDefault();
    setError("");
    const id = draft.trim();
    if (
      !/^[0-9]+$/.test(id) ||
      BigInt(id) < 1n ||
      BigInt(id) > 18446744073709551615n
    ) {
      setError("App ID 必须是有效的正整数");
      return;
    }
    setBusy(true);
    try {
      const saved = await call<Open115Settings>(`${base}/settings/115`, "PUT", {
        app_id: id,
      });
      setDraft(saved.app_id || "");
      setEditing(false);
      toast("115 驱动 App ID 已保存，新扫码授权立即生效");
      await onSaved(saved);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setBusy(false);
    }
  }

  async function clear() {
    if (
      !(await confirmAction(
        "清除 115 驱动 App ID 后，将无法生成新的 OpenAPI 授权二维码。现有网盘账号授权继续按自身有效期运行。",
      ))
    )
      return;
    setBusy(true);
    setError("");
    try {
      const saved = await call<Open115Settings>(`${base}/settings/115`, "DELETE");
      setDraft("");
      setEditing(true);
      toast("已清除 115 驱动 App ID，新授权已停用");
      await onSaved(saved);
    } catch (err) {
      setError(formatError(err));
    } finally {
      setBusy(false);
    }
  }

  if (!value) {
    return (
      <div className="flex items-center gap-2 rounded-lg border border-line bg-subtle/40 px-3 py-2 text-xs text-muted">
        <KeyRound size={13} className="shrink-0" />
        <span>正在读取 115 驱动 App ID…</span>
      </div>
    );
  }

  if (!isEditing && value.app_id) {
    return (
      <div
        className={`flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-subtle/50 px-3 ${
          mode === "auth-guard" ? "py-2" : "py-2.5"
        }`}
      >
        <div className="flex min-w-0 items-center gap-2 text-xs">
          <KeyRound size={13} className="shrink-0 text-accent" />
          <span className="text-muted">
            {mode === "auth-guard" ? "使用 115 驱动 App ID" : "115 OpenAPI App ID"}
          </span>
          <code className="font-mono font-semibold text-ink">{value.app_id}</code>
        </div>
        <div className="flex items-center gap-1">
          {mode === "auth-guard" ? onNavigateSettings && (
            <a
              href="#/storage/drivers"
              onClick={() => onNavigateSettings?.()}
              className="inline-flex items-center gap-1 rounded-md px-2 py-1 text-[11px] font-medium text-accent hover:bg-accent-soft/60 hover:no-underline"
            >
              驱动配置
              <ArrowUpRight size={11} />
            </a>
          ) : (
            <>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onClick={() => {
                  setDraft(value.app_id || "");
                  setEditing(true);
                }}
              >
                <Pencil size={12} />
                修改
              </Button>
              {value.source === "database" && (
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  disabled={busy}
                  onClick={() => void clear()}
                >
                  <Trash2 size={12} />
                  清除
                </Button>
              )}
            </>
          )}
        </div>
      </div>
    );
  }

  return (
    <form
      onSubmit={(e) => void save(e)}
      className="space-y-2.5 rounded-xl border border-accent-line bg-accent-soft/40 p-3.5"
    >
      <div className="flex items-center justify-between gap-2">
        <span className="inline-flex items-center gap-1.5 text-xs font-semibold text-ink">
          <KeyRound size={13} className="text-accent" />
          {value.app_id
            ? "修改 115 驱动 App ID"
            : mode === "auth-guard"
              ? "115 驱动尚未配置 App ID，可在此快捷补填"
              : "填写 115 OpenAPI App ID"}
        </span>
        {value.app_id && (
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => {
              setEditing(false);
              setError("");
            }}
          >
            取消
          </Button>
        )}
      </div>
      <div className="flex flex-wrap items-center gap-2 sm:flex-nowrap">
        <Input
          required
          aria-label="115 App ID"
          inputMode="numeric"
          maxLength={20}
          autoComplete="off"
          className="font-mono"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          placeholder="已获批的 App ID（纯数字）"
        />
        <Button type="submit" size="md" loading={busy}>
          <Check size={14} />
          保存 App ID
        </Button>
      </div>
      <p className="text-[11px] leading-relaxed text-secondary">
        115 官方 OpenAPI 授权需自备已获批的开放平台 App ID（纯数字，可在 115 开放平台 <code className="font-mono">open.115.com</code> 应用管理页查看）。仅用于本机扫码授权，不会上传至第三方服务。
      </p>
      {error && (
        <p role="alert" className="text-xs text-danger wrap-anywhere">
          {error}
        </p>
      )}
    </form>
  );
}
