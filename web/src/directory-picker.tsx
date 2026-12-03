import { useEffect, useRef, useState } from "react";
import { base, type Account, type Call, type Task } from "./api";

type Directory = { id: string; name: string; path: string };
type Page = { current: Directory; breadcrumbs: Directory[]; directories: Directory[]; next_offset: string | null };

export function DirectoryPicker({ accounts, task, call }: { accounts: Account[]; task?: Task; call: Call }) {
  const [account, setAccount] = useState(task?.account_id ?? accounts[0]?.id ?? "");
  const [id, setId] = useState(task?.remote_root_id ?? "0");
  const [path, setPath] = useState(task?.remote_root_path ?? "/");
  const [open, setOpen] = useState(false);
  const [page, setPage] = useState<Page | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState("");
  const [offsets, setOffsets] = useState(["0"]);
  const request = useRef(0);
  useEffect(() => () => { ++request.current; }, []);
  async function browse(parent: string, cursors = ["0"]) {
    const sequence = ++request.current;
    setLoading(true); setError(""); setPage(null);
    try {
      const query = new URLSearchParams({ parent_id: parent, offset: cursors[cursors.length - 1], limit: "100" });
      const result = await call<Page>(base + "/accounts/" + account + "/directories?" + query);
      if (sequence === request.current) { setPage(result); setOffsets(cursors); }
    } catch (e) { if (sequence === request.current) setError(String(e)); }
    finally { if (sequence === request.current) setLoading(false); }
  }
  return <>
    <label>账号<select aria-label="账号" required name="account" value={account} onChange={(e) => {
      ++request.current; setAccount(e.target.value); setId("0"); setPath("/"); setOpen(false); setPage(null); setLoading(false);
    }}>
      {!accounts.length && <option value="">请先添加 115 账号</option>}
      {accounts.map((a) => <option value={a.id} key={a.id}>{a.name}</option>)}
    </select></label>
    <label>远端根目录 ID<input required name="rid" inputMode="numeric" value={id} onChange={(e) => setId(e.target.value)} /></label>
    <label>远端根路径<input required name="remote" value={path} onChange={(e) => setPath(e.target.value)} /></label>
    <div className="directory-picker">
      <button className="quiet" type="button" disabled={!account || loading} onClick={() => { setOpen(true); void browse("0"); }}>浏览网盘目录</button>
      {open && <section aria-label="网盘目录选择">
        <div className="actions"><strong>选择远端根目录</strong><button type="button" className="quiet" onClick={() => { ++request.current; setOpen(false); setLoading(false); }}>关闭目录选择</button></div>
        {loading && <p role="status">正在读取网盘目录…</p>}
        {error && <p role="alert">{error}。可重新点击“浏览网盘目录”。</p>}
        {page && <>
          <nav aria-label="网盘路径" className="actions">{page.breadcrumbs.map((d) => <button type="button" className="quiet" key={d.id} onClick={() => void browse(d.id)}>{d.name}</button>)}</nav>
          <p><code>{page.current.path}</code></p>
          <button type="button" onClick={() => { setId(page.current.id); setPath(page.current.path); setOpen(false); }}>选择当前目录</button>
          <ul className="directory-list">{page.directories.map((d) => <li key={d.id}><button type="button" className="quiet" onClick={() => void browse(d.id)}>打开 {d.name}</button></li>)}</ul>
          {!page.directories.length && <p>此页没有子目录。{page.next_offset ? "仍有下一页可查看。" : ""}</p>}
          <div className="actions">
            <button type="button" className="quiet" disabled={offsets.length === 1} onClick={() => void browse(page.current.id, offsets.slice(0, -1))}>上一页目录</button>
            <button type="button" className="quiet" disabled={!page.next_offset} onClick={() => page.next_offset && void browse(page.current.id, [...offsets, page.next_offset])}>下一页目录</button>
          </div>
        </>}
        <small>仅列出目录；分页按网盘原始列表推进，含文件的页面可能没有子目录。</small>
      </section>}
    </div>
  </>;
}
