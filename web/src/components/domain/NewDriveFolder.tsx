import { useRef, useState } from "react";
import type { Directory, DirectoryPage } from "../../api";
import { useConsole } from "../../lib/console";
import { formatError } from "../../lib/format";
import { Button } from "../ui/Button";
import { Field, Input } from "../ui/FormControls";
import { Modal } from "../ui/Modal";

export function NewDriveFolder({ accountId, page, enter, disabled }: {
  accountId: string;
  page: DirectoryPage;
  enter: (id: string) => void;
  disabled?: boolean;
}) {
  const { call, overview } = useConsole();
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const sent = useRef(false);
  if (!page.can_create_directory) return null;
  const blocked = disabled || overview?.recovery?.held;
  const parent = page.current;
  async function create() {
    if (sent.current || blocked || !name.trim()) return;
    sent.current = true;
    setBusy(true);
    try {
      const folder = await call<Directory>(`/api/v1/accounts/${accountId}/directories`, "POST", {
        parent_id: parent.id, parent_path: parent.path, name: name.trim(),
      });
      setOpen(false);
      enter(folder.id);
    } catch (e) {
      setError(formatError(e) + " 请关闭弹窗，刷新目录核对结果后再操作。");
    } finally {
      setBusy(false);
    }
  }
  return <>
    <Button type="button" size="sm" variant="secondary" disabled={blocked} onClick={() => {
      setName(""); setError(""); sent.current = false; setOpen(true);
    }}>新建文件夹</Button>
    {open && <Modal title="新建网盘文件夹" size="sm" onClose={() => { if (!busy) setOpen(false); }}>
      <p className="mb-3 text-sm wrap-anywhere text-secondary">将直接在网盘 {parent.path} 下创建文件夹。</p>
      <Field>
        <span>文件夹名称</span>
        <Input autoFocus value={name} disabled={busy || !!error} onChange={event => setName(event.target.value)}
          onKeyDown={event => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) {
              event.preventDefault();
              void create();
            }
          }} />
      </Field>
      {error && <p role="alert" className="mt-2 text-sm text-danger">{error}</p>}
      <div className="mt-4 flex justify-end gap-2">
        <Button type="button" variant="ghost" disabled={busy} onClick={() => setOpen(false)}>取消</Button>
        <Button type="button" loading={busy} disabled={blocked || !name.trim() || !!error} onClick={() => void create()}>创建并进入</Button>
      </div>
    </Modal>}
  </>;
}
