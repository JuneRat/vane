# 当前位置处置的备份还原回归

2026-12-10，接续 `ed49e17` 的原文件当前位置核验。此子批只扩展备份演练夹具和验证说明，无生产 Rust、Cargo、SQL、迁移或部署脚本变更。固定交付候选另行构建和完整复验。

## 持久种子与逐值核对

`backup_drill/organizer.rs` 保留原六个执行：PENDING、未知 mkdir、未知 move、取消、未链接预留和关联原同步运行的待复核交接。另加六个执行：v1 `abandon_remaining`、内嵌 v1 planned_layout review 的 `abandon_reviewed`，以及 move/rename × 有/无成功回执的四个 current_location review。总计 12 个执行、6 份处置；当前位置 review 为 version=2，处置本身仍为迁移 0026 的 version=2。

核验从当前 journal 命令取得未决文件 ID，再变更其合法父 ID、名字及 RFC3339 mtime；不按输入顺序猜测文件 ID。处置种子经领域构造与受检 restore，保存 expected/closed revision、原 hash 和匹配审计；原 IN_FLIGHT、回执、VERIFIED 前缀及取消保持，关闭修订只增加 1，不补完成或产生交接。

整库实际 pg_dump/pg_restore 后，两次只读 verify-restore 前后逐值比较 10 张整理表，包括处置、claim scope 和 task claims；同时比较原 sync_runs/tasks、accounts、account_quota_states 和迁移账本。清单核对全部 10 张整理表的非空计数，逐项伪造零计数必须在隔离 drill 拒绝。原源库保持。

## 损坏证据拒绝

保留原规则、计划、journal、检查点和交接的九个损坏场景。新增七个处置场景：处置版本未知、review 版本/位置组合错误、缺 location、非法名字、错误 world_hash，以及越界父目录但世界摘要已按伪造位置重新计算。

新增场景同步更新关闭修订的 audit，使拒绝来自领域 restore 校验，而非仅依赖陈旧审计不匹配；每次失败后再比较完整损坏快照，证明只读检查不修复或改写损坏记录。随后恢复原行并逐值复核。错误固定为 `organizer recovery record or binding is invalid`，不回显凭据。

## 验证结果

全部门禁真实退出码 0；`CARGO_BUILD_JOBS=2` 串行，locked/offline，不绕过 hooks。

| 检查 | 结果 | 耗时 |
| --- | --- | --- |
| fmt | 通过 | 1.73 秒 |
| 完整 workspace/all-targets Clippy、`-D warnings` | 通过 | 55.20 秒 |
| 完整工作区测试 | 665 项通过、423 项默认忽略，11 组 doc-tests | 370.47 秒 |
| 无 test-hooks 的 workspace/lib/bins 生产目标 | 通过 | 17.35 秒 |
| 实际镜像 `backup_drill` 整理恢复 | 1 项包装通过、0 失败/忽略，12 个执行、6 份处置和全部负向场景完成 | 132.26 秒 |

首次工作区测试在沙箱下无法绑定离线 Mock 的本地端口，3 项因此失败；源码未改动，在允许本地端口的环境重跑完整工作区并通过。失败结果与日志分别保留 `/tmp/vane-location-restore-fixture-gates-sandbox-results.json`、`/tmp/vane-location-restore-fixture-gates-workspace-sandbox.log`，不计通过。

最终门禁结果 `/tmp/vane-location-restore-fixture-gates-results.json`、日志 `/tmp/vane-location-restore-fixture-gates-{fmt,clippy,workspace,production}.log`；预验结果 `/tmp/vane-current-location-preflight-restore-results.json`、日志 `/tmp/vane-current-location-preflight-restore.log`。源码 SHA256 `10fe51bc239b46860158e204f048fcf48c9a0a749e44d3e7f3b532c75d884280` 在门禁及实际演练前后相同，包含 Rust/Cargo/SQL、前端源码/测试/资产及部署 Python。

预验镜像使用已提交生产源码 `ed49e176ed4161212792b1fc97f7bca0cad83abb` 的 git archive；宿主运行本次新增夹具，归档不含尚未提交的夹具/文档。arm64 镜像 `sha256:2b9fe868f31302598bf1c6b6fdc32abd5045c563ce27e1c1de1228555282ed52`，标签 `vane:recovery-current-location-preflight-ed49e176ed41`，version/OCI revision 与该完整提交一致。归档 SHA256 `02dc98c964fdcb8b84ac77ba0b27b5e388814e5eeb245389dfc2033516b5097f`；原 Dockerfile SHA256 `5638232c6863052609c6d1ad29c216eae44a1e6b2c3ccb0514121e23ac5da8bc`，实际配方仅增加 build 环境 `CARGO_BUILD_JOBS=2`，配方 SHA256 `221e8861b3e2087d2ad8203e895f43a0bedb290c9ab76adaf0a41213edd4b7f8`，不修改归档源码。

预验构建 380.66 秒，结果 `/tmp/vane-current-location-preflight-image.json`、日志 `/tmp/vane-current-location-preflight-build.log`。该预验不替代包含本次完整提交的新固定候选及完整恢复矩阵；当前交付输入仍按[项目状态](../status.md)与[交付方案](../prototype-delivery.md)确认。

本批只使用隔离 PostgreSQL/Compose 和离线网盘模型。真实网盘、NAS、任意偏离布局与真实实例切换仍按对应范围推进；不据此宣布完整 R3 或 Goal 完成。
