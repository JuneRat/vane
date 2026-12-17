import { useState } from "react";
import { Folder, ChevronRight } from "lucide-react";
import type { Call } from "../../api";
import { Modal } from "../../components/ui/Modal";
import { Button } from "../../components/ui/Button";
import { usePollingQuery } from "../../hooks/usePollingQuery";

type Listing = { directories: string[]; truncated: boolean };

export function OutputPicker({call, onSelect, disabled}: {
  call: Call; onSelect: (path: string) => void; disabled?: boolean;
}) {
  const [path, setPath] = useState<string | null>(null);
  const {data, error, reload} = usePollingQuery<Listing>(call, path === null ? null :
    "/api/v1/output-directories?path=" + encodeURIComponent(path));
  const absolute = path ? "/media/" + path : "/media";
  return <div className="space-y-2">
    <Button type="button" disabled={disabled} variant="secondary" size="sm" onClick={() => setPath("")}>
      <Folder size={14}/>浏览本地目录
    </Button>
    {path !== null && <Modal title="选择 STRM 输出目录" description="这里显示 Vane 容器内的目录。其他挂载路径可返回手动填写。" onClose={() => setPath(null)}>
      <div className="space-y-3">
        <div className="flex items-center justify-between gap-2 rounded-lg bg-subtle p-3">
          <code className="min-w-0 text-sm wrap-anywhere">{absolute}</code>
          {path && <Button type="button" variant="ghost" size="sm" onClick={() => setPath(path.split("/").slice(0,-1).join("/"))}>上一级</Button>}
        </div>
        {error ? <div role="alert" className="text-sm text-danger">{error}。请检查 /media 挂载和运行用户的读取权限。 <Button type="button" variant="ghost" onClick={() => void reload()}>重试</Button></div>
          : !data ? <p role="status">正在读取目录…</p> : <>
          <div className="max-h-[40vh] divide-y divide-line overflow-y-auto">
            {data.directories.map(name => <button key={name} type="button" className="flex w-full items-center gap-3 rounded-lg p-3 text-left text-sm hover:bg-subtle" onClick={() => setPath(path ? path + "/" + name : name)}>
              <Folder size={16} className="shrink-0 text-accent"/><span className="min-w-0 flex-1 wrap-anywhere">{name}</span><ChevronRight size={15}/>
            </button>)}
            {!data.directories.length && <p className="p-3 text-sm text-muted">{path ? "没有可浏览的子目录，可选用当前目录。" : "未发现可选子目录。请核对 NAS 上的专用目录是否已挂载到 /media，并确认 Movies 或 TV 子目录存在。"}</p>}
          </div>
          {data.truncated && <p className="text-xs text-warn">仅显示部分目录，未找到时可手动填写。</p>}
        </>}
        <p className="text-xs text-muted">浏览只检查目录是否可见。保存并绑定后，在首页运行「检查目录与连接」验证实际读写。</p>
        <div className="flex justify-end gap-2">
          <Button type="button" variant="ghost" onClick={() => setPath(null)}>取消</Button>
          <Button type="button" disabled={!path || !data || !!error} onClick={() => {onSelect(absolute);setPath(null);}}>选用当前目录</Button>
        </div>
      </div>
    </Modal>}
  </div>;
}
