import { Button } from "./Button";
import { Input } from "./FormControls";
import { useEffect, useRef, useState } from "react";
import { Modal } from "./Modal";
import { AlertTriangle } from "lucide-react";

type Request = {
  message: string;
  name?: string;
  danger?: boolean;
  resolve: (ok: boolean) => void;
};
let dispatch: ((request: Request) => void) | undefined;

export function confirmAction(
  message: string,
  options: { name?: string; danger?: boolean } = {},
) {
  return new Promise<boolean>((resolve) => {
    if (dispatch) dispatch({ message, ...options, resolve });
    else resolve(false);
  });
}

export function ConfirmDialog() {
  const [request, setRequest] = useState<Request | null>(null),
    [value, setValue] = useState(""),
    [ack, setAck] = useState(false);
  const pending = useRef<Request | null>(null);
  useEffect(() => {
    dispatch = (r) => {
      setValue("");
      setAck(false);
      pending.current?.resolve(false);
      pending.current = r;
      setRequest(r);
    };
    return () => {
      dispatch = undefined;
      pending.current?.resolve(false);
      pending.current = null;
    };
  }, []);
  if (!request) return null;
  const finish = (ok: boolean) => {
    pending.current = null;
    request.resolve(ok);
    setRequest(null);
  };
  return (
    <Modal title="确认操作" size="sm" onClose={() => finish(false)}>
      <div className="space-y-4">
        <p className="text-[13px] leading-relaxed text-secondary wrap-anywhere">
          {request.message}
        </p>
        {request.name && (
          <label className="flex flex-col gap-1.5 text-xs font-medium text-secondary">
            <span>输入名称确认</span>
            <Input
              autoFocus
              value={value}
              onChange={(e) => setValue(e.target.value)}
              placeholder={request.name}
            />
            <code className="font-mono text-[11px] text-muted wrap-anywhere">
              {request.name}
            </code>
          </label>
        )}
        {request.danger && (
          <label className="flex cursor-pointer items-start gap-2.5 rounded-lg border border-danger-line bg-danger-soft px-3.5 py-3 text-xs leading-relaxed font-medium text-danger">
            <Input
              type="checkbox"
              className="mt-0.5"
              checked={ack}
              onChange={(e) => setAck(e.target.checked)}
            />
            <span className="flex items-start gap-1.5">
              <AlertTriangle size={14} className="mt-0.5 shrink-0" />
              我理解跳过远端复核可能删除仍存在的远端文件对应的本地托管文件
            </span>
          </label>
        )}
        <div className="flex items-center justify-end gap-2 pt-2">
          <Button variant="secondary" onClick={() => finish(false)}>
            取消
          </Button>
          <Button
            variant="danger"
            disabled={
              (!!request.name && value !== request.name) ||
              (!!request.danger && !ack)
            }
            onClick={() => finish(true)}
          >
            确认
          </Button>
        </div>
      </div>
    </Modal>
  );
}
