import { Input, Field } from "../components/ui/FormControls";
import { useState } from "react";
import { client } from "../api";
import { Button } from "../components/ui/Button";
export function LoginPage({
  onLogin,
  message,
}: {
  onLogin: (token: string) => void;
  message: string;
}) {
  const [token, setToken] = useState(""),
    [error, setError] = useState(message),
    [busy, setBusy] = useState(false);
  return (
    <main className="grid min-h-screen place-items-center bg-[radial-gradient(ellipse_at_top_left,var(--accent-soft),var(--bg)_60%)] p-6">
      <div className="w-full max-w-[440px] rounded-[20px] border border-line bg-surface p-7 shadow-panel md:p-[42px]">
        <div className="mb-8 flex items-center gap-2.5 text-2xl font-bold tracking-[-1px]">
          <i className="flex size-[34px] items-center justify-center rounded-[10px] bg-brand text-[23px] text-white not-italic">
            V
          </i>
          Vane
        </div>
        <p className="my-2.5 wrap-anywhere text-[10px] tracking-[2.5px] text-muted">
          自托管媒体管理
        </p>
        <h1 className="text-[25px] leading-normal font-bold tracking-[-0.7px] md:text-2xl">
          进入你的控制台
        </h1>
        <p className="my-2.5 wrap-anywhere text-muted">
          连接网盘、管理入库，让媒体直接播放。
        </p>
        <form
          className="[&>button]:mt-3 [&>label]:mb-4 [&>section]:mb-[18px] my-7"
          onSubmit={async (e) => {
            e.preventDefault();
            setBusy(true);
            setError("");
            try {
              await client(token)("/api/v1/overview");
              const credential = token;
              setToken("");
              onLogin(credential);
            } catch (e) {
              setError(String(e));
            } finally {
              setBusy(false);
            }
          }}
        >
          <Field>
            管理员令牌
            <Input
              type="password"
              autoComplete="off"
              required
              value={token}
              onChange={(e) => setToken(e.target.value)}
            />
          </Field>
          <Button className="w-full" loading={busy}>
            进入控制面
          </Button>
        </form>
        {error && (
          <p
            role="alert"
            className="my-2.5 wrap-anywhere rounded-lg border border-warn bg-surface px-4 py-3 text-sm text-warn"
          >
            {error}
          </p>
        )}
        <small className="block font-normal wrap-anywhere text-xs text-muted">
          令牌仅保留在当前页面内存，刷新后需要重新输入。
        </small>
      </div>
    </main>
  );
}
