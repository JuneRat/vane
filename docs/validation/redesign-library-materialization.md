# 接续第 6 项：library 物化应用服务验证

日期：2026-12-09。本批仅本地源码、专用隔离数据库及离线 Mock，不部署、不切换真实实例或处置真实文件。当前进度以[项目状态](../status.md)为准；业务契约见[library 物化](../library-materialization.md)。

## 实现与环境

library 迁入真实 staged 差异、路径规划、身份采用、内容更新、孤儿意向资格及修复选择。sync 通过存储、受管文件、元数据和进度窄端口调用同一服务，保留 CAS/短事务、共享 cloud/CDN、dirfd 不覆盖写入与进程运行适配；业务域不接收 SQL、HTTP 或根目录句柄。状态转换、统计和中断事实以 library 为单一实现。

使用现有专用容器 `vane-redesign58-01a25647`，PostgreSQL 18.6、映射 `127.0.0.1:32769`、夹具角色 `vane_fixture`。最终轮次使用新空白库 `vane_library_materialize_01a25647` 与 `vane_library_materialize_sync_final_01a25647`；初轮及单例夹具复核使用本轮另一个专用库 `vane_library_materialize_sync_01a25647`。不使用前批数据代替本轮隔离验证。无新增迁移，沿用 0001–0033。全部上游为内存驱动或 localhost Mock，本地文件只在测试创建的临时根中操作。

构建环境为 `CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2`。数据库用例串行派发，内部并发/锁/故障测试保留；每个数据库过滤套件检查实际非零通过数，未把缺少环境变量的提前返回计为成功。汇总与逐项日志保存在 `/tmp/vane-redesign58-library-materialize-results.json`、同前缀 `.log`；最终收尾以 `/tmp/vane-redesign58-library-materialize-closeout-results.json` 及对应 `*-closeout.log` 为准，全部检查退出码为 0。

## 验证结果

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 最终源码通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 最终源码通过 |
| `cargo test --workspace` | 581 项通过、365 项默认忽略；11 组 doc-tests 完成 |
| 可选 organizer-probe Clippy | 通过 |
| library 离线单测 | 36 项通过、1 项容量 benchmark 默认忽略，属于工作区不重复累加 |
| 隔离 sync_pg | 最终新空白库 62/62 通过 |
| 隔离 library_cases | 最终隔离库 43/43 通过 |
| 隔离 managed / prewarm / recovery | 分别 2/2、18/18、7/7 通过；过滤套件之间不重复累计 |
| 文档与差异 | 本地链接、章节锚点及 `git diff --check` 通过；最终结果回填后复核通过 |

## 关键故障断言

- 受检 staged ID/分类/路径/大小/SHA1 及固定运行范围；跨账号/任务数据在任何本地效果前拒绝。
- 明确的 Aligned/Blocked/Deferred 回执；延迟和阻止的创建不提交已有行的新 play key、大小、SHA1 或身份，也不推进水位；远端事实仍计为 seen。
- 内容对齐先于远端事实 CAS；持久化失败保留已完成文件效果及旧变化信号。DELETED 行重新出现复用原 ID，仅在对齐后更新原事实。
- 局部观察不收敛未 staged 的孤儿意向，也不采用复制对象的旧身份；候选在采用前重读，歧义始终保持。完整孤儿恢复不写/删外来字节。
- 文件间取消保留先前已完成效果；中止优先于暂停，未对齐失去水位资格；修复 JSON 还原不能绕过数量、唯一 ID 或版本校验。
- 真实 PostgreSQL/临时文件测试覆盖外来父目录阻止创建、外来目标阻止已有行重建，以及下载回执时行版本改变令创建意向 CAS 失效。每项保留旧远端事实/保护标志和外来文件；明确排除由 Vane 删除测试障碍后再“成功”的假通过。

本批不等同于第 6–8 项整体完成。下一独立子批补齐事实 CAS 失败的完成资格、同 ID 分类变化、下载 SHA1 校验和崩溃后 WRITING 旧内容的安全结算；随后将固定请求的运行准入、完成判定和恢复资格迁入 library，并验证取消与预约释放顺序。第 7 项管理闭环和第 8 项交付准备尚未实施。Missing 协议、消失目录处置、实际自动 unlink、恢复未决意向的通用修复和容量/NAS/长稳继续后置，430004 与成功空 data 继续 Unknown。

初轮同步回归 61 项通过，新增 stale-CAS 用例把 seen 清除删除保护标志的既有规则混入夹具断言。现改为保持 ACTIVE 路径/状态、只递增行版本，仍断言无创建、无新事实提交、原 ID/事实保留及正常 seen；单例 1/1 和最终新空白库完整 62/62 通过，没有改动生产 seen 规则。初轮失败日志和汇总保留，不计为最终通过。
