import { useState } from "react";
import { useConsole } from "../../lib/console";
import { useAsyncAction } from "../../hooks/useAsyncAction";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { confirmAction } from "../../components/ui/ConfirmDialog";
import { Input } from "../../components/ui/FormControls";

const backup = [
  "在 NAS 项目目录准备部署包里的 deploy/backup.py 和 backup_data.py、Python 3.9+ 和 Docker Compose。保留原镜像、配置和项目名。停止其他写入者，单独备份 media 目录。",
  'umask 077\nimage=$(docker compose images -q vane)\ndocker compose stop vane\nmkdir ./vane-data-snapshot\ndocker compose cp vane:/data/. ./vane-data-snapshot',
  "保持 PostgreSQL 在线。使用已有 PG 时，在 create 后加 --external。每次使用全新快照目录。",
  'bundle=$(python3 deploy/backup.py create ./backups --data-snapshot ./vane-data-snapshot --key-mode file)\npython3 deploy/backup.py drill "$bundle" --image "$image"',
  "私密保存备份目录、媒体副本和镜像 ID。仅做备份时，演练通过后运行 docker compose start vane。",
];
const restore = [
  "准备原版本镜像和可信备份。将 bundle 设为备份目录，image 设为原镜像 ID。先在新临时库中演练。",
  'python3 deploy/backup.py drill "$bundle" --image "$image"',
  "停止所有 core/all 和应用进程。使用新项目、隔离网络、专用空库和新卷，核对数据库目标。还原 data 和 media 副本，保留路径与权限。切勿挂载原卷。以下在新项目目录执行。",
  "仅选对应模板的一条还原命令。默认模板先启动新项目的 postgres 并等待健康，再执行：\ndocker compose exec -T postgres pg_restore --single-transaction --no-owner --no-acl -U vane -d vane < \"$bundle/vane.dump\"",
  "仅外部数据库模板使用此替代命令：\ndocker compose run --rm --no-deps -T pgtools pg_restore --single-transaction --no-owner --no-acl < \"$bundle/vane.dump\"",
  "docker compose run --rm --no-deps vane nas-migrate\ndocker compose run --rm --no-deps vane verify-restore",
  "启动前开启恢复保护暂停，避免旧备份立即触发后台扫描或清理：",
  "docker compose run --rm --no-deps vane prepare-recovery",
  "启动隔离副本后，在 Web 控制台首页检查账号、目录和待审任务，确认无误后点击「确认恢复后台调度」。",
];

function versionParts(value: string) {
  const parts = /^(\d{1,8})\.(\d{1,8})\.(\d{1,8})(?:-(beta|rc)\.(\d{1,8}))?$/.exec(value);
  if (!parts) return null;
  return [Number(parts[1]), Number(parts[2]), Number(parts[3]),
    parts[4] === "beta" ? 0 : parts[4] === "rc" ? 1 : 2, Number(parts[5] || 0)];
}

function download(steps: string[]) {
  const text = ["Vane NAS 维护 · 逐条执行，遇到错误立即停止。不要删除原卷。",
    ...steps.map((step, i) => (i + 1) + ". " + step)].join("\n\n");
  const link = document.createElement("a");
  link.download = "vane-maintenance.txt";
  link.href = URL.createObjectURL(new Blob([text], {type:"text/plain;charset=utf-8"}));
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}

export function NasMaintenance({ version, held }: { version?: string; held?: boolean }) {
  const { call, refresh } = useConsole();
  const { act, busy } = useAsyncAction(refresh);
  const [mode, setMode] = useState("停服备份");
  const [target, setTarget] = useState("");
  const current = versionParts(version || "");
  const next = versionParts(target.trim());
  const delta = current && next ? next.map((v, i) => v - current[i]).find(n => n !== 0) || 0 : null;
  const upgrade = mode === "版本升级";
  const warning = held ? "当前处于维护/恢复暂停保护，请先在首页恢复后台调度。" :
    delta === null ? "请核对当前版本和目标版本，示例 0.5.0-beta.5。" :
    delta <= 0 ? "目标版本未高于当前版本。回退请使用升级前快照和原镜像。" :
    "目标版本较新。请另行核对发布说明及数据库兼容性。";
  const steps = mode === "隔离恢复" ? restore : upgrade ? [
    "核对从 " + version + " 到 " + target.trim() + " 的升级说明，确认数据库兼容。",
    ...backup.slice(0,-1),
    "记录原镜像 ID，私密保存快照。确认模板包含 VANE_NAS_MIGRATION，替换 vane 的镜像摘要，保持项目名、环境和全部挂载。",
    "docker compose config --quiet\ndocker compose pull vane\ndocker compose up -d --wait vane",
    "核对健康、版本、登录和媒体目录。迁移失败时停服保留现场，按隔离恢复流程使用原镜像与旧快照。禁止直接降级已迁移的卷。",
  ] : backup;
  const blocked = upgrade && (held || delta === null || delta <= 0);
  return <div className="space-y-5">
    <Card title="维护模式开关" description="临时暂停或恢复所有后台同步、事件轮询、预热与删除调度。">
      <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
        <p className="text-secondary">
          当前状态：{held ? "已暂停后台调度（维护保护中）" : "正常运行中"}
        </p>
        {held ? (
          <Button
            size="sm"
            disabled={busy}
            onClick={async () => {
              if (!(await confirmAction("确认恢复后台调度？"))) return;
              void act(
                () => call("/api/v1/recovery/admit", "POST", { acknowledge_current_state: true }),
                "后台调度已恢复",
              );
            }}
          >
            恢复后台调度
          </Button>
        ) : (
          <Button
            size="sm"
            variant="secondary"
            disabled={busy}
            onClick={async () => {
              if (!(await confirmAction("确认暂停后台调度？暂停期间不会自动同步、预热或执行删除。"))) return;
              void act(() => call("/api/v1/recovery/pause", "POST"), "已进入维护暂停模式");
            }}
          >
            暂停后台调度
          </Button>
        )}
      </div>
    </Card>
    <Card title="NAS 升级与备份" description="仅适用于默认文件密钥和标准挂载。请在停服前下载步骤，页面不会操作 Docker。">
    <div className="space-y-4 text-sm wrap-anywhere">
      <p>当前版本 · {version || "读取中"}</p>
      <div className="flex flex-wrap gap-2">{["停服备份","版本升级","隔离恢复"].map(name =>
        <Button key={name} size="sm" aria-pressed={mode === name} variant={mode === name ? "primary" : "secondary"}
          onClick={() => setMode(name)}>{name}</Button>)}</div>
      {upgrade && <>
        <label className="block">目标版本<Input value={target} maxLength={48} onChange={e => setTarget(e.target.value)} /></label>
        <p role="status" className={blocked ? "text-warn" : "text-secondary"}>{warning}</p>
      </>}
      {!blocked && <ol className="list-decimal space-y-2 pl-5">{steps.map((step,i) =>
        <li key={i} className="whitespace-pre-wrap leading-relaxed">{step}</li>)}</ol>}
      <Button disabled={!!blocked} onClick={() => download(steps)}>下载离线步骤</Button>
    </div>
  </Card>
  </div>;
}
