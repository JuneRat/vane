# 目录当前名称处置的新固定候选

日期：2026-12-10。前代 `cca779d` 之后，本批固定包含 `current_directory` 及内嵌 v3 review 的新候选；完整源码提交 `4fc0bfd9ded6cc2c026d6c714894be20ef98be4c`。旧候选结果保留在[前代记录](recovery-current-location-candidate-2026-12-10.md)，不改记为新镜像验收。

## 固定输入

| 输入 | 实际值 |
| --- | --- |
| 完整 source revision | `4fc0bfd9ded6cc2c026d6c714894be20ef98be4c` |
| 本地镜像 tag | `vane:recovery-current-directory-final-4fc0bfd9ded6` |
| 不可变镜像 ID | `sha256:7a8494c9e6e802ccaa0f397bc70e360cb12fae3872ebbf959e729108969e58ab` |
| 架构 | `arm64` |
| 实际 version | `vane 0.4.0-rc.8 (4fc0bfd9ded6cc2c026d6c714894be20ef98be4c)` |
| Rust/前端/部署源指纹 | `dc93a2eaa0d14c470405b00e2da72bec8c9afda62a781006eedeb1755f942851` |
| 干净 git archive SHA256 | `3b47a79db6991d8836eb3b57ce99568718af2c6238f042dabee78b81f196056b` |
| 原 Dockerfile SHA256 | `5638232c6863052609c6d1ad29c216eae44a1e6b2c3ccb0514121e23ac5da8bc` |
| 实际独立构建配方 SHA256 | `221e8861b3e2087d2ad8203e895f43a0bedb290c9ab76adaf0a41213edd4b7f8` |
| HTTP app.js SHA256 / 大小 | `14bfa843f9a8569bbde907cafd7c24ad66802a3146a6b6fe83d7a9c5e4412bba` / 598908 bytes |

候选从干净完整提交的 `git archive` 构建；实际独立 Dockerfile 配方只在构建环境增加 `CARGO_BUILD_JOBS=2`，原归档/仓库配方未改。构建前重新计算源码指纹，与完整门禁一致；实际 image inspect 的 revision label、arm64 和 `version` 均匹配。构建耗时 184.11 秒，实际退出码 0。归档 `/tmp/vane-current-directory-final-dyscbv1s/source.tar`，独立配方 `/tmp/vane-current-directory-final-dyscbv1s/Dockerfile.two-jobs`，日志 `/tmp/vane-current-directory-final-build.log`，结果 `/tmp/vane-current-directory-final-image.json`。

## 完整门禁与实际镜像矩阵

本功能完整 fmt、workspace/all-targets Clippy（`-D warnings`）、工作区 672 项成功/426 项默认忽略、11 组 doc-tests 和无 test-hooks 生产目标通过。受影响隔离整理 21 项、会话 8 项、恢复 47 项通过；前端 typecheck/lint/build、39 项离线浏览器及有/无回执的真实 HTTP/PG 浏览器通过。源码和断言见[目录名称功能验证](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/validation/organizer-current-directory-2026-12-10.md)。

| 同一固定镜像的检查 | 实际结果 | 耗时 |
| --- | --- | --- |
| Compose 身份/卷恢复与 HTTP 资产 | 1 项实际执行，0 失败/跳过，受限身份与实际 HTTP app.js 字节匹配 | 18.61 秒 |
| `backup_drill -- --ignored --test-threads=1 --nocapture` | 4 项通过、0 失败/忽略；0005/0013/0016/0018/0022/0033 六旧 schema 升级/重启、0018–0021 只读校验和 14 执行/8 处置恢复通过 | 408.26 秒 |
| `paired_backup_three_key_modes` | 1 项包装，file/env/passphrase × Prepared/Partial/Full/Completed，12 实际场景通过 | 370.34 秒 |
| `paired_media_three_key_modes` | 1 项包装，file/env/passphrase，3 实际场景通过 | 84.63 秒 |

实际进程退出码全部为 0；检查器核对精确测试数、六 schema 标记、14 执行/8 处置的 v1/v2/v3 标记，以及 12/3 个恢复和单跳 302 标记。所有 Cargo 固定 `CARGO_BUILD_JOBS=2`、locked/offline 串行执行；每组前后源码指纹一致。

原账号、配额、迁移、任务/请求、媒体文件、未知整理、回执、取消、claims、原审计和原同步运行经过逐值快照比较，在 dump/restore、只读 verifier 和离线准备前后保持。现代夹具保留 v1 无在途终止、v1 默认布局、v2 文件当前位置以及有/无回执 v3 目录当前名称处置；处置只独立保存终止和关闭修订，原日志保持。24 类损坏与 10 张整理表清单计数伪造均拒绝；同步改审计并重算摘要的跨父目录伪造仍被领域还原拒绝，负向 verifier 也保持只读。

三密钥成套 `/data` dump/restore 保留原 pending/tmp、准备、零/部分/完整尝试与历史终态。新 restore-id、fresh 同身份授权、原准备/终态接续、明确结算、整体开放和 302 贯通。媒体演练在原配置名字下重建新根和文件对象，拒绝旧摘要，原 STRM、普通媒体和非受管内容字节保持；本地意向和凭据阻断分别结算，重启后再次核验才能开放。

运行/还原脚本：`/tmp/vane-directory-candidate-runtime.py`、`/tmp/vane-directory-candidate-restore.py`。结果 `/tmp/vane-current-directory-final-runtime-results.json`、`/tmp/vane-current-directory-final-results.json`，日志 `/tmp/vane-current-directory-final-{backup,credentials,media}.log`。Compose 使用独立 UUID 项目，凭据/媒体使用隔离 `vane-redesign58-01a25647` 的独立 UUID 数据库和临时目录。

本轮文档 116 文件、1279 条本地链接和 237 个章节锚点核对通过，差异检查通过；文档收尾不改变上述 Rust/前端/部署源码指纹。

## 保留范围

仅本地未发布候选；真实 RC8、Jellyfin、媒体盘、网盘写入和真实实例未切换。网盘/媒体服务为离线 Mock，不作为真实 Missing 协议、CDN 网络、播放器解码或 NAS 容量证据。目录模式只接受明确身份、同一原父目录的空目录名字；任意目录移动、非空候选、整体偏离和无法确认身份继续保护。完整 R3、消失目录子树、真实切换及性能/NAS 仍按[项目状态](../status.md#验收缺口与近期工作)和[切换方案](../deployment.md#其他模板)推进，Goal 保持 active。
