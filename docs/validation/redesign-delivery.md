# 统一替换与交付验证

日期：2026-12-09–10。第 8 项本地隔离交付完成，真实实例保持原 RC8。

## 原生门禁与隔离数据库

下表记录入口清理提交 `2af6529` 的完整验证，源码修改时间均早于该轮完成时间；首轮镜像发现的修复及最终复验另记下文。默认 Cargo 不配置真实数据库；PG 按套件使用专用隔离库，外部 HTTP 用离线夹具。另检查无测试 feature 的生产目标，避免测试 feature 遮蔽生产警告。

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

最终候选比较 0005/0013/0016/0018/0022/0033 升级与重启、三种密钥备份还原、旧整理格式只读校验、未知写入和原交接运行保留；包含原目标重试关系与本地意向逐值比较。

首轮候选源码 `2af65292c5711ff36dca4e08aa8848cf46fc7cf5`，arm64 镜像 `sha256:074c627b76f7b65898a4aca7578dc331cccc029a9794e7e9f4aa2109bc5ecb53`。镜像四项测试为 3 项通过、1 项失败：六个 schema 的升级/重启、三种密钥还原及未知整理/原运行保留通过；0018 旧库的直接只读校验因账号行缺少 0033 新增的 quota_revision 失败。此候选不计为完整交付通过。

修复为专用账号只读还原查询，按迁移及列存在性区分旧格式和损坏的现代格式；旧格式只在内存中赋予迁移约定的版本 1，仍经过受检领域构造。新增隔离存储专项已通过，比较账号/配额/迁移逐值保留、升级后实际版本 2 保留，并拒绝失败迁移、非法版本和已迁移库缺列。首轮新增测试的构造签名和多语句准备方式错误已修正，不计为成功结果。

Compose 夹具另增加禁用媒体实例的真实加密凭据，避免空库无法证明密钥匹配；使用首轮镜像的独立夹具验证已通过，含新卷、一次迁移、受限登录、成套密钥备份、旧密码/数据卷重建、pg_restore、幂等离线保护与受限启动。新候选复验也已通过。

修复后的原生门禁于 2026-12-10 完成：`cargo fmt --all -- --check`、完整 `cargo clippy --workspace --all-targets -- -D warnings`、无测试 feature 的 `cargo check --workspace --lib --bins` 全部通过；`cargo test --workspace` 为 596 项通过、377 项默认忽略，11 组 doc-tests 完成。`cargo test -p vane-db --test pg_integration --locked --offline -- --ignored --test-threads=1 --nocapture` 在专用库 `vane_delivery_recovery_storage_01a25b78` 执行，33 项全部通过；默认部署 Python 为 54 项执行、53 项通过、1 项镜像环境用例跳过。所有代码修改早于这轮完整门禁；随后提交为 `fbf2924`，从干净源码构建候选，镜像不启用 `test-hooks`。

| 最终候选 | 固定值或结果 |
| --- | --- |
| 源码 | `fbf292471db90f72aa7b64f9263fe0181c788ee5` |
| 标签 | `vane:redesign-delivery-01a2591b-fbf292471db9`，不覆盖 RC8 |
| 镜像 ID | `sha256:ee0bfed4530dd0ede26e0f9a527e6a19a6921b4f872a0a755126179e9077253e` |
| 架构与版本 | arm64；`vane 0.4.0-rc.8 (fbf292471db90f72aa7b64f9263fe0181c788ee5)` |
| 构建 | 通过，433.58 秒；索引网络延迟后恢复，无源码构建失败 |
| 镜像备份还原 | `cargo test -p vane-server --test backup_drill --locked --offline -- --ignored --test-threads=1 --nocapture`；4 项通过、0 项失败、0 项忽略，测试执行 310.25 秒 |
| 实际 Compose | `python3 -m unittest discover -s deploy/tests -p test_runtime_role.py -v`；1 项通过、0 项跳过，18.087 秒 |

两项镜像门禁均使用固定镜像 ID，源码与构建提交相同且工作区干净；测试项目、网络与卷由各夹具清理。只读旧格式校验确认账号、配额、迁移和整理日志原值保留；升级/还原确认原文件意向、暂存、重试关系、未知写入及原运行保留。最终回填后 94 份文档的 1124 个本地链接、193 个锚点和差异空白检查通过。首轮失败证据继续保留，不能被最终结果覆盖。

## 恢复与播放

真实 HTTP/PG 浏览器链路已通过：停用任务的等待请求取消后，在控制台按原目标新键重试；核对相同目录 ID/路径、只提交新键、同键回放、刷新深链、CSRF 拒绝及再次取消不分配运行。

独立临时 PostgreSQL 的 `pg_runtime_role` 1 项、`pg_restore_snapshot` 1 项和 `pg_password` 2 项全部通过。受限运行身份覆盖新库及旧 schema；proxy 恢复使用真实 91 秒观察，旧授权视图不被继续接受，健康状态转为 503，重启后重新加载还原视图并恢复路由。专用角色容器及匿名卷已清理。

默认工作区播放回归覆盖授权、单跳 302、转码回源和跨节点隔离；最终候选的 Compose 卷重建、维护还原、离线保护与受限启动已通过。实际网盘、CDN、媒体解码及 NAS 不在本次离线范围。

## 真实实例切换范围

见[具体方案](../prototype-delivery.md)。只读记录当前镜像/挂载/端口；没有停止真实容器、迁移真实库、删除真实数据或改写真实媒体。Missing 协议、容量及未决意向通用修复继续按[剩余范围](../status.md#r3-当前剩余范围)保留。
