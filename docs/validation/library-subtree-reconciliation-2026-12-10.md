# 消失目录已知子树核对验证

批次起始日期：2026-12-10；收尾日期：2026-12-11。本批基于专用 Missing 实验 `fdeb18c`，新增迁移 0038；行为见[子树契约](../library-reconciliation.md#消失目录的已知子树核对)。本地实现、完整门禁与隔离数据库恢复验证已完成；新固定候选已完成[本批实际恢复验证](recovery-library-subtree-candidate-2026-12-10.md)，不计真实实例切换。

## 固定范围与实现

父分页缺席只提名已知直系目录。保存原请求/绑定、根 ID/路径、目录/文件成员与文件版本；逐原 ID 独立复核，每片 4 次，重启接续未保存成员。Present/Unknown 保留整组；全部 Missing 且登记未变，才进入独立观察、24 小时、预算及受管文件门控。执行前复核原根与文件，归档/恢复 gap 无执行资格。

数据库新增 review/member 与观察登记标记；事实提交的取消/账号/绑定/恢复栅栏、正向文件宽限重置均为本地短事务。恢复快照包含范围/成员摘要，旧确认不能跨变化；开放保留原事实并重置派生资格。备份保存库存及原未完成成员进度。

## 已知失败轮次

首轮 4 项 PostgreSQL 测试 1 通过、3 失败：夹具只入库 Movie 内文件，没有持久发现 Movie 本身，因此未提名子树。修正夹具为先完成父观察再模拟消失，不增加对未知目录的遍历权限。

扩展夹具首轮编译使用不存在的 `State::Paused`，未执行测试；修正为原请求 Running、运行 PAUSED_COOLDOWN 并等待实际片结束。一次沙箱执行在连接隔离 PostgreSQL 前遇到 PermissionDenied，11 项全部未完成行为验证，不计验收。后续使用同一专用随机测试库和本地 Mock：13 项中 12 通过、1 恢复用例缺少持久账号身份而被正确拒绝。按现有恢复夹具绑定身份后继续验证，没有放宽生产恢复检查。

## 正向事实与并发登记修正

收尾复核发现查询期间文件行版本变化时，正向成员事实已保存，但原登记版本 CAS 不匹配使旧缺失宽限保留。新增现有正向保护用例的两种并发子场景：成员事实保存和直接当前 ID 保护。修正前该精确用例执行 1 项并失败，明确断言旧宽限仍为 1；日志为 `/tmp/vane-subtree-positive-race-red.log`。修正将内部文件 UUID 的派生宽限清除独立于登记字段 CAS，并在同一短事务中提交；并发登记字段继续由原版本保护。

修正后同一精确用例 1 项通过，两个并发子场景均完成，行版本与出现登记保持并发修改后的值，旧宽限清零。唯一 marker 为 `positive grace race: stored and direct positives clear grace without overwriting changed rows`；日志和结构化结果为 `/tmp/vane-subtree-positive-race-green.{log,results.json}`。新增子场景未增加测试函数数量，完整 library 仍为 64 项，新增子树测试仍为 14 项。

修正前已通过的 fmt、Clippy、692/443 工作区与 11 组 doc-tests、无 test-hooks 生产检查保留在 `/tmp/vane-subtree-pre-concurrency-fix-{results.json,*.log}`。旧 library 编译与收尾等待器在集成执行前终止，进程退出 143 表示本次主动取消，不是新功能测试失败；这些旧源码门禁不能作为修正后最终验证，后续按新指纹重跑全部门禁。

## 旧正向夹具与新宽限规则对齐

修正正向事实并发后，第二轮完整 library 执行 64 项，63 通过/1 失败；新增 14 项子树用例均执行，两个正向并发路径均完成。唯一失败为 `library_current_presence_resets_grace_with_version_guard_and_keeps_protection`：旧夹具仍要求登记版本 CAS 不匹配时保留旧宽限，实际已经按本批规则清为 0。完整结果及其原源码身份保留在 `/tmp/vane-subtree-stale-presence-before-results.json`，对应日志已另存为 `/tmp/vane-subtree-stale-presence-before-gates-library.log`。

夹具先证明旧宽限确实存在，再要求原内部文件 UUID 的正向事实清除宽限，并逐项验证过期 CAS 保留当前行版本、出现序号/时间、缺失扫描值和管理员保护。使用当前版本再次登记后，行版本仅增加一次、出现序号更新、缺失扫描归零且保护仍保留。精确夹具修正后 1 项通过；唯一 marker 为 `current presence: stale version clears grace and preserves registration protection`，结果保留在 `/tmp/vane-subtree-stale-presence-green-results.json`。生产实现未因旧断言回退；最终完整门禁与交付继续按修正后源码指纹执行。

## 恢复迁移夹具与当前目录对齐

完整恢复回归在源码 `f34d5d322d0057e79288f557610e62b95788c8d297122f04db073cbd02210304` 下执行 47 项，46 通过/1 失败；同轮完整 library 为 64 通过。唯一恢复失败是 `recovery_copy_schema_absence_is_readonly_only_for_real_earlier_migrations`：旧夹具将迁移 0037 改为 0038，与本批已存在的 0038 冲突。原结果与完整日志保留在 `/tmp/vane-subtree-recovery-fixture-before-results.json` 及 `/tmp/vane-subtree-recovery-fixture-before-gates-recovery.log`，恢复日志 SHA256 为 `23f50ee2b262f6dcd5a447ca83c70d82cb9228e67a1c34ff9ae2ed3256cc988e`。

夹具改用未占用的后续版本，区分“后续迁移仍在但缺少 0037”的损坏现代库与移除 0037 及后续迁移记录的早期库，并按原值恢复完整迁移记录集合。只读业务快照仍要求完全一致，生产恢复校验未放宽。修正后先精确验证该用例及旧正向保护用例，再执行完整原门禁；定向和全量实际结果按各自源码指纹归档，旧绿色结果不替代新源码验证。

## 原生 dump 的连接用户修正

源码 `10ef242b30117706b8bb8a1889a5fb1b4d3394d0def8cd5d168dfc40418872cf` 下，完整 library 64 项与恢复 47 项均通过；native snapshot 执行 1 项并失败于首次 `pg_dump`，未完成实际还原。夹具硬编码 `postgres`，本轮专用容器只有配置的 `vane_fixture` 角色。只读角色核对确认 `postgres` 不存在；同一隔离 base 的 schema-only dump 使用 `postgres` 返回 1，使用 `vane_fixture` 返回 0，输出均丢弃。原结果和日志保留在 `/tmp/vane-subtree-snapshot-user-before-results.json` 与 `/tmp/vane-subtree-snapshot-user-before-gates-snapshot.log`，snapshot 日志 SHA256 为 `07a67e0ee520e4c51384fa9f62cd415c135c6ec4318e39da37734f17becd56a9`；诊断为 `/tmp/vane-subtree-snapshot-user-diagnostic.json`。

夹具改从现有 SQLx 连接配置取得用户名，两次 dump 与两次 restore 使用同一配置身份；未创建额外数据库角色或改写共享容器配置。修正后先独立复验真实 native snapshot，再精确复验迁移夹具及正向保护，随后按新源码指纹重跑全部原门禁。上述 64/47 绿色结果与此前两个精确用例均保留原源码身份，不替代最终源码验证。

首轮完整 Clippy 发现一处可合并的条件分支，修正后通过。首次完整 library 回归为 63 通过/1 失败，新增 14 项子树用例均通过；旧分页接续测试直接运行引擎，遗漏正式派发器的 run 绑定与持久 Running 状态，被新增提交栅栏拒绝。夹具补齐同一受理步骤，未放宽生产检查；最终先单独通过该分页用例，再重跑下述完整门禁。首轮结果和日志保留在 `/tmp/vane-subtree-review-first-{final-gates-results.json,gates-library.log}`。

## 最终验证

Rust/SQL/前端/部署源指纹为 `b3ecd8583640ba15042e1dadef992b2466b979a11ed53e7b7e6909d4420cc4df`，基线 `fdeb18c60bd09d0411a7b0790b8589e7e8ea04b0`。每项检查前后指纹一致；[结构化结果](library-subtree-reconciliation-2026-12-10.json)保存实际命令、退出码、耗时和各项日志 SHA256。Cargo 串行使用 `CARGO_BUILD_JOBS=2`，原生命令 `--locked --offline`；所有最终进程退出码为 0。

| 检查 | 实际结果 |
| --- | --- |
| 分页接续受理修正 | 1 项通过，无失败/跳过 |
| 恢复迁移夹具及正向保护精确回归 | 2 项通过，无失败/跳过；与最终源码指纹一致 |
| 原生 dump 用户修正独立复验 | 1 项通过，四态保留标记一次；与最终源码指纹一致，不与完整 snapshot 重复累计 |
| fmt / 完整 workspace-all-targets Clippy | 通过；Clippy 使用 `-D warnings` |
| workspace tests | 692 通过、443 默认忽略；11 组 doc-tests 完成，依赖 DAG 用例通过 |
| 无 test-hooks 生产 lib/bin | 通过 |
| 完整 library PostgreSQL 回归 | 64 项通过，含全部 14 项新增子树用例 |
| 恢复准入 PostgreSQL 回归 | 47 项通过；三密钥矩阵独立保留原范围 |
| 实际 pg_dump/pg_restore | 1 项通过；四种状态与未完成逐 ID 事实原值保持 |
| 默认部署 Python | 89 成功、1 项镜像环境用例按条件跳过 |
| 文档与空白差异 | 122 份文件、1330 个本地链接、256 个章节锚点通过；diff check 通过 |

新增 14 项隔离 PG + Mock 回归覆盖：Unknown/Present 整组保护、逐 ID 缺失和独立宽限、行版本变化、执行前根/文件查询、双预算冻结、管理员保护与外来文件字节、分片取消与查询期间取消、原成员重启接续、终态无引用归档及归档剩余数据校验、账号/绑定/恢复提交栅栏、恢复摘要变化拒绝与原事实保留。领域另有 8 项单元测试，计入工作区总数。

实际数据库演练在本轮专用随机 base DB 的独立 child DB 内执行，本地 HTTP 为 Mock。native snapshot 先 dump 四种 review 状态，修改成员事实，再 restore 并逐值比较原范围、版本、时间与 pending facts；唯一 marker 为 `subtree pg_dump/pg_restore: four states and pending facts preserved`。真实库与媒体未参与。

主要隔离命令：

```sh
cargo test -p vane-server --test pg_admin --locked --offline library_cases:: -- --ignored --test-threads=1 --nocapture
cargo test -p vane-server --test pg_admin --locked --offline recovery_cases -- --ignored --test-threads=1 --nocapture --skip paired_backup_three_key_modes --skip paired_media_three_key_modes
cargo test -p vane-server --test pg_restore_snapshot --locked --offline -- --ignored --test-threads=1 --nocapture
```

完整日志为 `/tmp/vane-subtree-gates-{regression,fmt,clippy,workspace,production,library,recovery,snapshot,python,docs,diff}.log`，结果为 `/tmp/vane-subtree-final-gates-results.json`。固定候选已完成[实际镜像验证](recovery-library-subtree-candidate-2026-12-10.md)，旧 `9e07466` 的完整恢复矩阵继续保留原范围。

## 保留边界

真实 Vane/Jellyfin、媒体和生产数据库未切换。无有效第二 115 账号，430004 与成功空 data 仍 Unknown，实际自动 unlink 未开放。本批 Mock 的 Missing 只证明本地门控，已知子树不代表完整远端子树；性能/NAS 不计通过。
