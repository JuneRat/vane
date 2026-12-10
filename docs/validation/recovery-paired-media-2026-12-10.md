# 媒体根重建与联合恢复验证

2026-12-10，接续成套凭据还原提交 `ab74726`。本子批补充配套媒体树实际复制后的本地意向与凭据联合恢复验证；三种密钥联合演练及最终门禁全部通过；本批完成小样本隔离验证，真实实例仍未切换。

## 固定候选与范围

沿用生产源码 `fbe43dccd69542382a2a19406766c9998d4ca5fb`、arm64 镜像 `sha256:4c07684ae5d5e4f8e693e000b56072f9dfd97787f11b159761a8ff722cd9d2f6`。构建输入和已有 12 场景见[成套凭据还原](recovery-paired-restore-2026-12-10.md)。本批只修改测试和文档，没有生产代码、迁移或数据回填；不重复固定或构建相同生产镜像。

每种 file/env/passphrase 密钥使用独立 UUID 数据库和测试目录。实际生产请求先物化一个 ACTIVE 视频；测试通过受检实体与持久端口另设 WRITING 受管源、MOVING 外来源加受管目标，以及无 SHA1 的未核验元数据，作为已持久化意向的恢复夹具。该设定不作为生产写入崩溃的证明，取消/崩溃及提交故障仍见[本地意向验证](recovery-local-intents-2026-12-10.md)和[凭据复制验证](recovery-credential-execution-2026-12-10.md)。

停止源应用后，实际复制独立 `/data` 与媒体快照，再执行 `backup.create`、只读 `backup.drill` 和新数据库 `pg_restore`。媒体树仅在本测试中使用同一固定 fd/NOFOLLOW/EXCL 复制器；没有把媒体树加入公共 `/data` 备份入口，也不据此承诺 NAS 容量。

## 联合恢复出口

测试把原媒体根改名保留于独立测试路径，再在原配置路径复制新媒体树，模拟挂载内容的合法重建；原文件不覆写或删除。这不是实际 NAS 挂载切换。数据库、任务路径与原身份保持，候选离线准备保存新的 restore-id 后，启动新数据盘。

已验证旧凭据与本地确认拒绝且无文件效果；当前根身份和内容强指纹重新核验后，允许明确保留源、保留目标或放弃未核验登记。原远端事实、外来内容、STRM、凭据原件及旧审计保持。凭据结算后其他本地意向继续阻断，全部处置与重启核验后才能明确整体开放；原生播放入口须返回单跳 302，最后候选只读 `verify-restore` 再次通过。

根身份变化不会让原摘要获得处置资格；新摘要只接受当前观察，不证明媒体树来自原快照。无法打开的目录、软链父目录、读取失败及任意偏离未知整理布局继续保护，见[恢复契约](../recovery-admission.md#未决本地意向的逐条核验与处置)。

## 已通过的联合演练

`cargo test -p vane-server --test pg_admin --offline paired_media_three_key_modes -- --ignored --test-threads=1 --nocapture` 实际执行 1 项集成测试、3 个密钥场景，全部通过，0 项失败，耗时 125.13 秒（含编译）。源码指纹 `a853c803eba46d1434a84d926f8db81137eedd6812b2b9e98c89f6cf6d7488cd` 在格式化后及执行前后均相同。结果 `/tmp/vane-paired-media-final-matrix-results.json`，日志 `/tmp/vane-paired-media-final-matrix.log`；环境跳过或零用例不计通过。

| 密钥模式 | 结果 |
| --- | --- |
| file | 新媒体根与逐文件新 inode、原权限/字节、三类本地处置、凭据接续、重启、明确开放及单跳 302 全部通过 |
| env | 同上，全部通过 |
| passphrase | 同上，全部通过 |

源库、备份、实际还原及离线新代次准备前后的原账号/身份/配额/任务/请求/文件/迁移和原授权/准备回执逐值保持；本地处置只改变允许的登记字段，原远端事实逐值保持。原媒体文件对象在已改名保留根下保持，重建后的全部媒体文件在核验、处置、重启和播放前后保持字节、device/inode、mode、owner、mtime/ctime。原凭据、备份与媒体快照也再次复查。

首轮 3 个场景已通过，随后增加逐文件新 inode、原权限和原字节断言，使用上文最终指纹重跑 3 场景。首轮日志 `/tmp/vane-paired-media-initial1.log` 保留，不替代最终矩阵。

## 最终门禁

最终矩阵与本表检查使用相同源码指纹 `a853c803eba46d1434a84d926f8db81137eedd6812b2b9e98c89f6cf6d7488cd`，全部通过；验证期间没有修改 Rust、前端或部署 Python。

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过 |
| `cargo test --workspace --offline` | 656 项通过、418 项默认忽略，11 组 doc-tests 完成 |
| `cargo check --workspace --lib --bins --offline` | 通过，不启用 `test-hooks` |
| 隔离 `pg_admin recovery_cases::local_intents:: -- --ignored --test-threads=1` | 6 项通过，覆盖外来/无 SHA1/软链、旧版本/绑定/策略/根、未取消工作、审计失败/取消回滚、坏审计及凭据独立阻断 |
| 默认部署 Python | 72 项通过、1 项镜像环境用例跳过 |
| 本地文档链接/章节锚点与 `git diff --check` | 通过 |

所有 Cargo 使用 `CARGO_BUILD_JOBS=2` 串行执行，缓存 `--offline`。最终结果 `/tmp/vane-paired-media-final-results.json`，日志前缀 `/tmp/vane-paired-media-final-`。新增实际联合矩阵独立执行；未改变生产行为的既有恢复 45 项、会话 8 项、候选备份还原 4 项、实际 Compose 身份/卷恢复 1 项及 12 场景仍沿用 `ab74726` 的[对应验证](recovery-paired-restore-2026-12-10.md)，不重复计为本批新检查。所有生产输入仍与 `fbe43dc` 一致，候选无需重建。


全部外部 HTTP 为离线 Mock。数据库、Docker 和媒体目录均为测试对象，真实实例、真实媒体盘、网盘写操作、Missing 协议及性能/NAS 未执行。

整体本地根身份的生产修复及后续新候选实际复验见[根身份验证](recovery-root-identity-2026-12-10.md)。本页固定输入和结果保留原批次范围。
