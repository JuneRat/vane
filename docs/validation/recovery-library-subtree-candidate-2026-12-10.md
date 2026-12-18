# 已知子树核对的固定候选

批次起始日期：2026-12-10；收尾日期：2026-12-11。原子功能提交 `62c9c880df7a52d7652f11069ebbeb221c3094a9` 已固定新 arm64 候选，包含迁移 0038。完整功能门禁与失败修正见[子树验证](library-subtree-reconciliation-2026-12-10.md)，[结构化候选结果](recovery-library-subtree-candidate-2026-12-10.json)保存实际输入、退出码和耗时。

## 固定输入

| 输入 | 实际值 |
| --- | --- |
| 完整 source revision / revision label | `62c9c880df7a52d7652f11069ebbeb221c3094a9` |
| 本地 tag | `vane:recovery-subtree-final-62c9c880df7a` |
| 不可变 image ID | `sha256:37138bd410b2b26fbd8ca411c4ed5e968aa1f284ae222a93f5b2e43e9ee3264f` |
| 架构 / version | `arm64` / `vane 0.4.0-rc.8 (62c9c880df7a52d7652f11069ebbeb221c3094a9)` |
| Rust/SQL/前端/部署源指纹 | `b3ecd8583640ba15042e1dadef992b2466b979a11ed53e7b7e6909d4420cc4df` |
| 干净 git archive SHA256 | `ecbb30814c4116b24895bd2128c3ddcb03f792923daf75a5c66701626e742775` |
| 原 Dockerfile SHA256 | `5638232c6863052609c6d1ad29c216eae44a1e6b2c3ccb0514121e23ac5da8bc` |
| 实际独立构建配方 SHA256 | `221e8861b3e2087d2ad8203e895f43a0bedb290c9ab76adaf0a41213edd4b7f8` |
| 实际 HTTP app.js SHA256 / 大小 | `12e2976c937bfdfccb91f6b509ec3a04ec080657c8150169c8f1971e9c6f61eb` / 600358 bytes |

从干净完整提交的 git archive 构建；独立配方仅设置构建环境 `CARGO_BUILD_JOBS=2`，仓库 Dockerfile 保持原配方。标准 Dockerfile 执行 release `--locked`；原生 Cargo 门禁与恢复测试使用 `--locked --offline`，Cargo/Docker 构建串行。构建退出 0，耗时 328.16 秒；image inspect 的架构、revision label 和实际 version 均匹配。门禁、构建、运行与恢复前后源指纹一致。

## 同一固定镜像的实际验证

| 检查 | 实际结果 | 总执行耗时 |
| --- | --- | --- |
| Compose 受限身份、实际卷恢复及 HTTP 资产 | 1 项通过，0 失败/错误/跳过；服务 app.js 与提交字节一致 | 18.57 秒 |
| 三密钥 backup_drill | 1 包装用例通过，file/env/passphrase 三次实际 dump/restore；四种子树状态和 pending facts 逐值保持 | 116.69 秒 |

三密钥演练在独立 UUID Compose 项目与临时目录进行，使用相同固定 image ID 和完整 revision。`open/complete/deferred/archived` review 的原请求、固定范围、文件 UUID/行版本、逐 ID fact/observed_at 与未完成成员在实际还原库逐值一致；原请求/运行、重试出处和业务记录同时保留。open 夹具的未来 retry_after 阻止后台接管，不将暂停的恢复进度误当当前可执行工作。唯一子树保留 marker 出现三次：`subtree restore: open/complete/deferred/archived scopes and original member facts preserved`。

```sh
cargo test -p vane-server --test backup_drill --locked --offline three_key_modes_restore_real_records_without_running_jobs -- --ignored --test-threads=1 --nocapture
```

本候选本批实际镜像验收覆盖上表 Compose/HTTP 与三密钥子树还原。六旧 schema、18 整理执行/12 处置 v1–v5、三密钥凭据 12 场景和媒体 3 场景的完整矩阵仍属于前代 `9e07466`，见[原 v5 候选](recovery-current-directory-contents-candidate-2026-12-10.md)。本批没有将该旧结果改记为新镜像测试。新增领域/库状态的完整 Rust 门禁、64 项 library、47 项恢复准入和 native pg_dump/pg_restore 证据见[功能验证](library-subtree-reconciliation-2026-12-10.md)。

构建归档 `/tmp/vane-subtree-final-y6eij7i7/source.tar`，实际配方 `/tmp/vane-subtree-final-y6eij7i7/Dockerfile.two-jobs`；脚本为 `/tmp/vane-subtree-candidate-{build,runtime,backup}.py`，结果为 `/tmp/vane-subtree-final-{image,runtime-results,backup-results}.json`，日志为 `/tmp/vane-subtree-final-{build,backup}.log`。

## 保留范围

这是本地未发布候选，真实 Vane/Jellyfin、媒体盘和生产数据库未切换。上游 Missing 来自离线 Mock；Open115 `430004`/成功空 data 仍为 Unknown，自动 unlink 未开放。已知子树只包含原持久成员，未知远端子树、有效第二账号权限对照、性能与 NAS 容量仍按[当前剩余范围](../status.md#验收缺口与近期工作)推进。实际切换仍采用[交付方案](../deployment.md#其他模板)。

## 收尾与接续

本轮 UUID 隔离 base DB 已删除并复核不存在，共享测试容器仍在运行；上述三密钥及 Compose 资产演练的四个具名项目均已清理容器、网络和卷。接续任务见[批次记录](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/history/status-2026-12-12.md#本批交付后的接续任务)。
