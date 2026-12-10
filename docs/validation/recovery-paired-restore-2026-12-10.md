# 成套凭据恢复与候选验证

2026-12-10，接续管理 `2b8bd56` 和成套备份工具 `fbe43dc`。本批是实际隔离 PostgreSQL 和候选镜像演练；12 场景成套矩阵及最终门禁全部通过，固定候选完成本地隔离交付；真实实例仍未切换。

## 固定构建输入

候选从干净提交 `fbe43dccd69542382a2a19406766c9998d4ca5fb` 的 `git archive` 构建，独立目录 `/tmp/vane-recovery-candidate-wpkc1942/checkout`，没有把后续测试工作区带入构建。镜像为 arm64，ID `sha256:4c07684ae5d5e4f8e693e000b56072f9dfd97787f11b159761a8ff722cd9d2f6`，版本输出 `vane 0.4.0-rc.8 (fbe43dccd69542382a2a19406766c9998d4ca5fb)`。后续调用使用固定镜像 ID，不跟随 tag；本地构建成功不自动代表交付验收。

构建耗时 214.61 秒，日志 `/tmp/vane-recovery-candidate-build.log`，构建结果 `/tmp/vane-recovery-candidate-image.json`。生产镜像不启用 `test-hooks`。

## 成套恢复矩阵

每种 file/env/passphrase 密钥分别覆盖已准备但未复制、部分尝试、整套已复制未完成和已完成回执，共 12 场景。每个场景从真实应用受理媒体、产生凭据 pending、持久新授权证明及准备/尝试/完成回执；停止源应用后复制独立快照，实际调用生产 `backup.create` 与 `backup.drill`。数据库适配器仅将 Compose 入口替换为已授权隔离 PostgreSQL 容器的 `docker exec`，实际 export snapshot、pg_dump、pg_restore 和候选只读核验均未 Mock。

部分场景在实际应用复制失败后，将该已登记的测试副本缩短为合法密文前缀以模拟崩溃；它验证短前缀保留与新尝试接续，不将注入操作当生产短写证明。文件复制、取消及线程收尾的生产故障窗口仍由[复制执行验证](recovery-credential-execution-2026-12-10.md)覆盖。

实际还原到新 UUID 数据库和新文件对象，逐值比较账号、身份、配额、任务、运行、请求、媒体行、proof、三类回执及迁移；候选 `prepare-recovery --restore-id` 创建新代次后再比较原业务。备份中的旧 proof/会话不能生成新证明，旧确认与错误身份拒绝且零文件变化。新代次同身份保存、当前布局核验后，未完成准备使用原 ID；短前缀保留并新增下一 ordinal，完整尝试直接完成，历史终态不重放复制。

整体核验 ready 后明确 admit，原生真实路由返回单跳 302；原日志及旧尝试的字节、对象、模式、owner 和完整修改时间保持，STRM 与非受管媒体文件的原字节保持。最后使用候选对目标库和只读数据盘 `verify-restore`，备份及源盘也再次检查。媒体目录使用独立测试根并保留原对象；本矩阵的新文件对象来自凭据盘，媒体快照重建后的根身份仍须在实际恢复中重新核验。外部网盘与 CDN 响应使用离线 Mock；302 不作为实际解码/客户端播放验收。

## 已通过的成套矩阵

`cargo test -p vane-server --test pg_admin --offline paired_backup_three_key_modes -- --ignored --test-threads=1 --nocapture` 执行 1 项集成测试、12 个独立场景，全部通过，0 项失败，实际执行 377.67 秒（含编译）。测试入口为 `postgres://vane_fixture@127.0.0.1:32769/vane_credential_auth_storage_01a25b78`；显式 `VANE_TEST_PAIRED_BACKUP_PG_CONTAINER=vane-redesign58-01a25647`，`VANE_TEST_BACKUP_IMAGE` 使用上文固定 ID。

Rust/Cargo/SQL/前端和部署 Python 的源码指纹在格式化后、矩阵执行前及执行后均为 `a2cd9de6995dcef0e179dfdc807988f01988a161dd006ed3c6150b830db9970d`。测试脚本要求每个场景完成 dump、只读 drill、新 epoch、fresh auth、结算、admit 和 302 的标记，总数必须恰好 12；环境跳过或零用例不能计为通过。结果 `/tmp/vane-paired-restore-initial3-results.json`，日志 `/tmp/vane-paired-restore-initial3.log`。

| 密钥 | 已准备未复制 | 短前缀/未完成尝试 | 完整尝试未完成 | 历史完成回执 |
| --- | --- | --- | --- | --- |
| file | 通过 | 通过，新增 ordinal 1 | 通过，只执行完成 | 通过，不复制 |
| env | 通过 | 通过，新增 ordinal 1 | 通过，只执行完成 | 通过，不复制 |
| passphrase | 通过 | 通过，新增 ordinal 1 | 通过，只执行完成 | 通过，不复制 |

## 最终门禁

最终 fmt、完整 Clippy、工作区、生产目标和所有受影响隔离检查全部通过。矩阵和最终门禁使用相同源码指纹 `a2cd9de6995dcef0e179dfdc807988f01988a161dd006ed3c6150b830db9970d`；没有在验证后修改 Rust、前端或部署 Python。

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过 |
| `cargo test --workspace --offline` | 656 项通过、417 项默认忽略，11 组 doc-tests 完成 |
| `cargo check --workspace --lib --bins --offline` | 通过，不启用 `test-hooks` |
| 既有 `pg_admin recovery_cases -- --ignored --test-threads=1 --skip paired_backup_three_key_modes` | 45 项通过；新矩阵已独立完成 1 项/12 场景 |
| `pg_admin session_cases:: -- --ignored --test-threads=1` | 8 项通过 |
| 固定候选 `backup_drill -- --ignored --test-threads=1 --nocapture` | 4 项通过：六个旧 schema 升级/重启、三密钥、旧格式只读、未知整理及原记录保留 |
| 实际 Compose 运行身份/卷恢复 | 1 项通过，未跳过 |
| 默认部署 Python | 72 项通过、1 项镜像环境用例跳过 |
| 本地文档链接/锚点与 `git diff --check` | 通过 |

所有 Cargo 设置 `CARGO_BUILD_JOBS=2` 串行执行，使用缓存 `--offline`。结果 `/tmp/vane-paired-restore-final-results.json`，日志前缀 `/tmp/vane-paired-restore-final-`。前端没有本批变化，沿用管理提交的类型/lint/build、36 项离线浏览器和真实 HTTP/PG 浏览器 1 项通过证据。候选构建后只有测试及文档变化，生产源码与固定提交 `fbe43dc` 一致。


测试夹具首轮因闭包所有权和请求成功枚举名称未通过编译；修正为实际 `Succeeded` 后重新编译执行，生产代码未修改。日志 `/tmp/vane-paired-backup-compile.log` 和 `/tmp/vane-paired-restore-initial.log` 保留，未作为通过证据。实际首轮矩阵的前三个 file 场景通过，在 completed 场景中旧复制入口返回已完成协议没有活动准备的 404，夹具误要求 409；修正为精确契约后重跑，日志 `/tmp/vane-paired-restore-initial2.log` 保留，此轮不计完整矩阵通过。

## 操作范围

全部数据库、Docker 对象和文件目录由测试生成，未操作真实 RC8、Jellyfin、媒体盘或网盘写接口。实际实例切换仍按[切换方案](../prototype-delivery.md)和明确数据处置范围执行。Missing 协议、任意偏离布局或无法确认目录身份的修复、性能/NAS 保持现有未完成边界。

整体本地根身份的生产修复及后续新候选实际复验见[根身份验证](recovery-root-identity-2026-12-10.md)。本页固定输入和结果保留原批次范围。
