import { useState } from "react";
import { Button } from "../../components/ui/Button";
import { Card } from "../../components/ui/Card";
import { Input } from "../../components/ui/FormControls";

const backup = [
  "在 NAS 项目目录准备部署包里的 nas_backup.py、Python 3.9+ 和 Docker Compose。保存原 Compose、环境配置及旧镜像。确认已设管理密码，并停止其他目录写入者。",
  'cid=$(docker compose ps -q vane)\nimage=$(docker inspect --format \'{{.Image}}\' "$cid")\ndocker compose stop vane',
  'python3 nas_backup.py create "$cid" ./vane-snapshot\npython3 nas_backup.py verify ./vane-snapshot "$image"',
  "单独记录原镜像 ID，私密保存快照。它包含主密钥、数据库和整个媒体目录。仅做备份时，校验通过后运行 docker compose start vane。",
];
const restore = [
  "只使用可信快照。在同架构主机准备原镜像和 nas_backup.py，设 image 为保存的本地镜像 ID。使用全新的输出目录，禁止覆盖原卷。",
  'python3 nas_backup.py verify ./vane-snapshot "$image"\npython3 nas_backup.py restore ./vane-snapshot "$image" ./vane-restored',
  "核对新卷清单、restore-id 和独立项目名。清除外部 Compose 项目名覆盖，在新目录单独配置 VANE_SETUP_CODE。副本默认断网且无发布端口。",
  "cd vane-restored\ndocker compose up -d --pull never --wait\ndocker compose ps",
  "演练结束后停止副本。正式切换前停止原项目，核对媒体挂载，只向可信管理端开放 19799。登录核验恢复状态，检查旧任务和真实文件后再决定是否开放写入。",
];

function versionParts(value: string) {
  const parts = /^(\d{1,8})\.(\d{1,8})\.(\d{1,8})(?:-(beta|rc)\.(\d{1,8}))?$/.exec(value);
  if (!parts) return null;
  return [Number(parts[1]), Number(parts[2]), Number(parts[3]),
    parts[4] === "beta" ? 0 : parts[4] === "rc" ? 1 : 2, Number(parts[5] || 0)];
}

function download(steps: string[]) {
  const text = ["Vane 单镜像维护 · 逐条执行，遇到错误立即停止。不要删除原卷。",
    ...steps.map((step, i) => (i + 1) + ". " + step)].join("\n\n");
  const link = document.createElement("a");
  link.download = "vane-maintenance.txt";
  link.href = URL.createObjectURL(new Blob([text], {type:"text/plain;charset=utf-8"}));
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
}

export function NasMaintenance({ version, held }: { version?: string; held?: boolean }) {
  const [mode, setMode] = useState("停服备份");
  const [target, setTarget] = useState("");
  const current = versionParts(version || "");
  const next = versionParts(target.trim());
  const delta = current && next ? next.map((v, i) => v - current[i]).find(n => n !== 0) || 0 : null;
  const upgrade = mode === "版本升级";
  const warning = held ? "恢复保护中，请先在首页核验恢复状态。" :
    delta === null ? "请核对当前版本和目标版本，示例 0.5.0-beta.3。" :
    delta <= 0 ? "目标版本未高于当前版本。回退请使用升级前快照和原镜像。" :
    "目标版本较新。请另行核对发布说明及数据库兼容性。";
  const steps = mode === "隔离恢复" ? restore : upgrade ? [
    "核对从 " + version + " 到 " + target.trim() + " 的升级说明，确认数据库兼容。",
    ...backup.slice(0,3),
    "记录原镜像 ID，私密保存快照。只替换原 Compose 的镜像摘要，保持项目名、环境和全部挂载。",
    "docker compose config --quiet\ndocker compose pull vane\ndocker compose up -d --wait vane",
    "核对健康、版本、登录和媒体目录。迁移失败时停服保留现场，按隔离恢复流程使用原镜像与旧快照。禁止直接降级已迁移的卷。",
  ] : backup;
  const blocked = upgrade && (held || delta === null || delta <= 0);
  return <Card title="单镜像升级与备份" description="仅适用于默认文件密钥和标准挂载。请在停服前下载步骤，页面不会操作 Docker。">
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
  </Card>;
}
