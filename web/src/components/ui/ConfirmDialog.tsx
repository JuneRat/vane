import { Button } from "./Button";
import { Input } from "./FormControls";
import { useEffect, useRef, useState } from "react";
import { Modal } from "./Modal";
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
    <Modal title="确认操作" onClose={() => finish(false)}>
      <p className="my-2.5 wrap-anywhere text-muted">{request.message}</p>
      {request.name && (
        <label className="flex flex-col gap-1.5 self-start text-sm font-medium text-muted">
          输入任务名称确认
          <Input
            autoFocus
            value={value}
            onChange={(e) => setValue(e.target.value)}
          />
          <small className="block font-normal wrap-anywhere text-xs text-muted">
            {request.name}
          </small>
        </label>
      )}
      {request.danger && (
        <label className="my-3.5 flex flex-row items-center gap-[9px] self-start text-sm font-medium rounded-lg border border-danger bg-surface px-4 py-3 text-danger">
          <Input
            type="checkbox"
            checked={ack}
            onChange={(e) => setAck(e.target.checked)}
          />
          我理解跳过远端复核可能删除仍存在的远端文件对应的本地托管文件
        </label>
      )}
      <div className="my-3 flex flex-wrap items-center gap-2.5">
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
    </Modal>
  );
}
