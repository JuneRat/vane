# 统一替换与交付验证

日期：2026-12-09。第 8 项隔离交付准备，真实实例保持原 RC8。

## 原生门禁与隔离数据库

已核对最终 Rust、Cargo、Python 和浏览器测试文件修改时间均早于下面完整验证的完成时间；中断后的接续没有改动这些源码。默认 Cargo 不配置真实数据库；PG 按套件使用专用隔离库，外部 HTTP 用离线夹具。另检查无测试 feature 的生产目标，避免测试 feature 遮蔽生产警告。

| 检查 | 命令或范围 | 最终结果 |
| --- | --- | --- |
| 格式 | `cargo fmt --all -- --check` | 通过；接续时再次通过 |
| Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | 通过；最终源码完整复验通过 |
| 生产目标 | `cargo check --workspace --lib --bins` | 通过，不启用 `test-hooks` |
| 默认工作区 | `cargo test --workspace` | 596 项通过、376 项默认忽略；11 组 doc-tests 完成 |
| 存储与对账 | `pg_integration`、`pg_reconcile` | 32 项、2 项通过 |
| 受限入口与同步 | `pg_webhook`、`sync_pg`、`incremental_pg` | 3 项、66 项、19 项通过 |
| 管理与服务 | `pg_admin`、`pg_server` | 236 项、7 项通过 |
| 真实 HTTP/PG 浏览器 | `browser_e2e` | Rust 外层 1 项、浏览器内层 5 项通过，不重复累计 |
| 前端 | typecheck、lint、build、离线浏览器回归 | 全部通过；32 项离线浏览器测试通过 |
| 部署工具 | `python3 -m unittest discover -s deploy/tests` | 54 项执行，53 项通过、1 项镜像环境用例跳过 |

PG 命令统一为 `cargo test --workspace --test <suite> -- --ignored --test-threads=1 --nocapture`，每套件使用 `vane_delivery_*_01a2591b` 专用库，非真实 Vane 数据库。旧路径/事件独立准入已从生产实现删除；现行固定请求回归调用 library 准入，历史检查点夹具仅在测试编译。原数据、暂存、占用及副作用断言继续保留。

接续回填后 94 份文档的 1121 个本地链接、194 个章节锚点及 `git diff --check` 通过。此时固定源码，镜像阶段和最终结果按下面章节追加，不将待执行项计为通过。

## 候选镜像与备份还原

待原生门禁后固定源码提交和唯一候选镜像。比较 0005/0013/0016/0018/0022/0033 升级与重启、三种密钥备份还原、旧整理格式只读校验、未知写入和原交接运行保留；新增原目标重试关系与本地意向逐值比较。

## 恢复与播放

真实 HTTP/PG 浏览器链路已通过：停用任务的等待请求取消后，在控制台按原目标新键重试；核对相同目录 ID/路径、只提交新键、同键回放、刷新深链、CSRF 拒绝及再次取消不分配运行。

独立临时 PostgreSQL 的 `pg_runtime_role` 1 项、`pg_restore_snapshot` 1 项和 `pg_password` 2 项全部通过。受限运行身份覆盖新库及旧 schema；proxy 恢复使用真实 91 秒观察，旧授权视图不被继续接受，健康状态转为 503，重启后重新加载还原视图并恢复路由。专用角色容器及匿名卷已清理。

默认工作区播放回归覆盖授权、单跳 302、转码回源和跨节点隔离；候选 Compose 卷重建仍待下述镜像阶段。实际网盘、CDN、媒体解码及 NAS 不在本次离线范围。

## 真实实例切换范围

见[具体方案](../prototype-delivery.md)。只读记录当前镜像/挂载/端口；没有停止真实容器、迁移真实库、删除真实数据或改写真实媒体。Missing 协议、容量及未决意向通用修复继续按[剩余范围](../status.md#r3-当前剩余范围)保留。
