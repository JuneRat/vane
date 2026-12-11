# 共用清理门控候选的有限交付验证

日期：2026-12-11。[功能批次](library-cleanup-unification-2026-12-11.md)的共用清理门控与迁移 0039 已构建为固定 arm64 候选。本轮按用户关于重心的反馈收窄收尾，不追加旧 schema 和其他恢复矩阵。[结构化记录](recovery-library-cleanup-candidate-2026-12-11.json)保存实际输入、结果、源码范围和日志摘要。

## 固定镜像与测试夹具

| 输入 | 实际值 |
| --- | --- |
| 镜像 source revision / revision label | `58be3245e9b75adffcc7061dbfbb37db1ab43dd7` |
| 本地 tag | `vane:recovery-cleanup-candidate-58be3245e9b7` |
| 不可变 image ID | `sha256:e11b369471bfdfffd64c5e7692646d184f6ed04d791780d3ace1a475761c6402` |
| 架构 / version | `arm64` / `vane 0.4.0-rc.8 (58be3245e9b75adffcc7061dbfbb37db1ab43dd7)` |
| 镜像源指纹 | `3b0905bb64fae24e27f66a76110fe55b2a8c49a268d0c4562ac761447f19d99d` |
| 干净 git archive SHA256 | `ddc5f0a18e67d9dbfd6d02c744a7589fa0dd4bbc0ff7be20088a766b37ff0377` |
| 原 Dockerfile / 独立配方 SHA256 | `5638232c6863052609c6d1ad29c216eae44a1e6b2c3ccb0514121e23ac5da8bc` / `221e8861b3e2087d2ad8203e895f43a0bedb290c9ab76adaf0a41213edd4b7f8` |
| 修正后的测试夹具提交 | `92573e277f5e2b6559551eee06e959ebfabeabca` |
| 夹具及门禁源指纹 | `a85fbc9a1e12ae9a5677c552a77d8e293feab6945cf291c33e534337e7375200` |
| 实际 HTTP app.js SHA256 / 大小 | `5a3fa5e74f55002a6352fdde6335104b2b103aebc33a0b55b7b8a484554a6de8` / 600114 bytes |

镜像从干净完整提交的 git archive 构建；独立配方只设置 `CARGO_BUILD_JOBS=2`，标准 release 构建使用 `--locked`。构建退出 0，耗时 301.76 秒，实际 version、revision label 与 arm64 架构一致。归档 `/tmp/vane-cleanup-candidate-j79daoyr/source.tar`，配方 `/tmp/vane-cleanup-candidate-j79daoyr/Dockerfile.two-jobs`。

镜像完成后修正了一处测试夹具的文件 ID 选行条件。镜像源码与夹具提交的差异只有 `backup_drill/cleanup.rs` 和 `paired-backup.md`；生产业务代码、迁移和嵌入前端没有变更。因此保留同一个不可变镜像，分别记录镜像源码和测试夹具源码，避免为测试条件修正重复构建。两者的完整源指纹不同，不宣称一致。

## 已实际执行的验证

| 检查 | 结果 | 耗时 |
| --- | --- | --- |
| Compose 受限身份、真实卷重建与 HTTP app.js | 1 项通过，无失败/错误/跳过 | 25.33 秒 |
| 三密钥 backup_drill | 1 包装用例通过，file/env/passphrase 三次实际 dump/restore | 120.41 秒 |
| 提交前 Rust 门禁 | fmt、完整 Clippy、workspace tests、无 test-hooks 生产 lib/bin 全部通过 | 详见 JSON |

每种密钥模式都有 4 条完整目录观察、1 条完整 FULL、1 条暂停 FULL，以及 2 条分别引用目录/FULL 的 Missing 宽限。实际还原库逐值比较原运行 UUID、完整绑定、范围/路径、字符串目录 ID、完成时间、首次缺失时间、观察次数和引用；暂停 FULL 的目录 ID 和完成时间仍为空。两条宽限次数分别为 1 与 3；清理保留 marker 出现 3 次。

四态 `open/complete/deferred/archived` 子树、原范围、成员身份/版本、fact/observed_at 与 pending facts 同时保留；原请求、运行、重试出处、预热、事件、加密设置与账号身份仍逐值一致。子树保留 marker 出现 3 次。库存篡改、错误密钥和损坏 dump 被拒绝；drill 只读核验恢复库，不启动业务任务。

首轮在第一个模式的清单断言失败：预期 2 条 Missing，实际为 4。夹具未限制原文件 ID，将既有 WRITING/MOVING 行一并纳入样本；补齐条件后上述三密钥实测通过。首轮结果和日志保留原范围，不计为成功；未修改生产清理规则。

修正后的提交前工作区为 695 通过、0 失败、450 默认忽略，11 组 doc-tests。默认忽略不计为镜像验证；前一功能批的 224 项具名数据库/故障回归保留原提交范围。

## 收尾与接续重心

本轮成功验证的 4 个隔离项目，以及首轮失败的 1 个项目，容器、网络和卷均已清理。Docker 库存没有新增残留或既有资源缺失，共享隔离容器继续运行。日志与 SHA256 保存在 JSON，临时归档保留供本机复核。

本批不追加六旧 schema、18 整理执行/12 处置 v1–v5、三密钥凭据 12 场景和媒体 3 场景的完整矩阵；它们继续属于[原 v5 候选](recovery-current-directory-contents-candidate-2026-12-10.md)。本批有限交付验证不替代那些旧版本结果。

后续重心回到新架构的正常业务链路和具体功能缺口，恢复边缘模式与重复交付验证按已知需求单列。真实 Vane/Jellyfin、媒体与生产数据库未切换；Open115 `430004`/成功空 data 继续 Unknown，实际自动 unlink 保持关闭。权限对照、性能/NAS 和长稳仍后置，不能据此宣布完整 R3 完成。当前进度见[项目状态](../status.md)，真实切换范围见[交付方案](../prototype-delivery.md)。
