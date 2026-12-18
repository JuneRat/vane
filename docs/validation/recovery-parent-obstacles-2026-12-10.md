# 本地意向的父路径阻挡核验

2026-12-10。接续当前候选完整恢复记录 `e0a6447`；本批为本地源码增量，沿用 0001–0037、review version=1 与 0035 审计。当前固定镜像仍为 `78518eb` / `sha256:5a321bc0…`，本批未包含其中；该镜像的实际恢复矩阵保留在[当前候选记录](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation/recovery-local-management-2026-12-10.md)。真实实例未切换。

## 问题与边界

原适配器在父组件是普通文件、软链或其他非目录对象时，无法打开目录即返回 Changed；即使当前根和阻挡对象可明确受检，也无法结算未决登记。

现在从固定根 fd 对每个父组件做 NOFOLLOW stat。实际目录的名字身份须与打开 fd 相同；非目录阻挡绑定其完整对象指纹和全部已有祖先 device/inode，并重新解析比较。读取止于阻挡组件，不打开普通文件、socket 或软链目标。可确认缺失继续是 absent，目录权限错误、读取错误和无效根继续拒绝。

阻挡被观察为 foreign；动作仍由原领域规则产生。无受管端时可明确放弃意向、保存 CONFLICT_CREATE；另一端有完整受管依据时可明确保留该端。原远端事实、阻挡对象和所有文件字节保持。替换阻挡或祖先后旧摘要拒绝，须重新核验；整体开放仍独立检查其他阻断。契约见[逐条恢复处置](../deployment.md#恢复顺序)。

## 复现与定向验证

初次执行因沙箱禁止创建临时 Unix socket，在测试设置阶段 PermissionDenied；日志 `/tmp/vane-parent-obstacle-red.log`，不计产品复现。允许本地离线测试后，原适配器实际执行 1 项并因 Changed 失败，日志 `/tmp/vane-parent-obstacle-red-recheck.log`；环境与产品失败分别保留。

修复后 3 项文件系统回归通过，覆盖普通/硬链接对象、有效/悬空软链、socket、对象与完整祖先链替换，以及不可读目录；权限回归在非 root UID 501 下实际执行。日志 `/tmp/vane-parent-obstacle-focused.log`。随后加强祖先链断言到 ctime 纳秒，最终完整工作区再次执行这些回归，以下源码指纹覆盖加强后的版本。

实际 HTTP/独立 UUID PostgreSQL 定向 1 项通过，日志 `/tmp/vane-parent-obstacle-initial-pg.log`。五种 WRITING/MOVING 布局覆盖软链阻挡、普通文件阻挡、明确保留受管源/目标和缺失父目录放弃登记；软链外存在匹配 STRM 也不认领。错动作与替换软链的旧摘要拒绝，原业务逐值、原字节/链接对象与修改时间保持；处置回执经重启接续、只读审计核验及整体开放通过。没有文件创建/覆盖/删除或网盘写调用，测试设置操作仅作用于自建 fixture。

## 最终门禁

| 检查 | 结果 | 耗时 |
| --- | --- | --- |
| `cargo fmt --all -- --check` | 通过 | 1.81 秒 |
| `cargo clippy --workspace --all-targets --locked --offline -- -D warnings` | 通过 | 209.62 秒 |
| `cargo test --workspace --locked --offline` | 660 项通过、420 项默认忽略，11 组 doc-tests | 872.35 秒 |
| `cargo check --workspace --lib --bins --locked --offline` | 无 test-hooks 生产目标通过 | 48.69 秒 |
| 隔离 `pg_admin recovery_cases`，跳过单列三密钥镜像场景 | 完整 47 项通过；包含新增 1 项与既有取消、故障回滚、身份变化、凭据独立阻断及坏 schema 回归 | 413.78 秒 |

所有真实退出码均为 0，另外核对准确数量、doc-tests 数量及新增 PostgreSQL 场景标记。定向 3 项与 1 项分别属于完整工作区和 47 项，不重复累计。`CARGO_BUILD_JOBS=2` 串行，源码 SHA256 `e28457815dfe04a57220d47f46c3fdcd4049b0736a1a0d9766c8f1a1bb5b466d` 在全部门禁前后保持一致。基线完整 SHA `e0a644769e349ef4a65bb219c9b577ce97892abf`；生产变更仅 `crates/vane-sync/src/intent_recovery.rs`，配套新增/更新测试及本文契约，没有 Cargo、SQL、前端或部署 Python 变化。

结果 `/tmp/vane-parent-obstacle-final-results.json`，脚本 `/tmp/vane-parent-obstacle-final-gates.py`，日志 `/tmp/vane-parent-obstacle-final-{fmt,clippy,workspace,production,recovery}.log`。最终文档链接/锚点及差异检查随本批提交执行；纯文档回填不重建旧生产候选。

完整 goal 和 R3 继续推进；未知整理偏离布局、不可核验目录、Missing 真实协议、消失目录子树、性能/NAS 与真实切换保持各自边界。隔离结果不替代真实对象验收。

本子批之后已收拢 `cca779d` 新固定候选并完成[完整隔离恢复矩阵](recovery-current-location-candidate-2026-12-10.md)；本页原源码与检查结果保持原范围。
