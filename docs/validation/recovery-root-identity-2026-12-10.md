# 整体恢复的本地根对象身份验证

2026-12-10，接续媒体联合恢复提交 `6301f6b`。本子批修复整体恢复观察的固定目录对象与当前配置名字不一致窗口；完整源码门禁与受影响隔离恢复回归全部通过；新候选构建与交付回归仍待完成。

## 问题与修复

原整体核验先在文件线程打开任务根，之后在另一文件线程按配置路径 `symlink_metadata` 取设备号与 inode。若两步之间同路径换根，已打开 fd 与后续路径可以指向不同目录，原流程没有比较它们。源码核对及独立临时目录实际复现这种对象差异；未操作真实媒体或实例。

`RootDir::observed_identity` 从固定 fd 读身份，再以相同 NOFOLLOW 目录入口打开当前配置名字，比较 device/inode。`SyncEngine::observe_root_identity` 在同一个有界文件线程完成打开和受检读取；整体 recovery 使用该窄接口。变化或无法打开时经过类型化错误拒绝核验。读取不创建或修改文件，不在数据库事务观察文件系统。

设备号和 inode 仍使用原整体入口的字符串表示，恢复证据格式、API、配置和 0001–0037 schema 不变，未回填原行。配置根的祖先仍允许系统目录别名；最终根和受管子项遵守各自 NOFOLLOW 入口。该观察不阻止之后的外部修改，开放确认重新核验，后续物化继续逐文件检查归属。

## 验证范围

- 单元回归覆盖稳定根、固定 fd 后同路径换根、当前名字的软链替换及合法新根读取。
- 隔离整体恢复 API 覆盖旧摘要拒绝、软链根拒绝、新根重新核验后明确开放，并保留原根与新根的外来文件。
- 受影响隔离恢复回归覆盖本地意向、凭据准备/复制/完成与终态接续；新候选阶段另行复验实际三密钥媒体联合恢复，确认合法新对象接续。
- 提交前执行 fmt、完整 Clippy、workspace、无 test-hooks 生产目标；新候选从干净提交固定后，另执行旧 schema/三密钥/未知整理备份还原及实际 Compose 运行身份/卷恢复。

## 已通过的源码门禁

格式化后、初始隔离 API 与全部门禁前后，Rust/Cargo/SQL/前端/部署 Python 指纹均为 `84788a6db6659eb8f173d58cfd96177fa4fde0e096d272f1f6f439ddbe958b0d`。没有在门禁期间修改这些文件。

| 检查 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过 |
| `cargo test --workspace --offline` | 657 项通过、419 项默认忽略，11 组 doc-tests 完成 |
| `cargo check --workspace --lib --bins --offline` | 通过，不启用 `test-hooks` |
| 初始根身份隔离恢复 API | 1 项通过，旧摘要/软链拒绝、新根明确开放及原/新根外来文件保留 |
| 隔离 `pg_admin recovery_cases -- --ignored --test-threads=1 --nocapture --skip paired_backup_three_key_modes --skip paired_media_three_key_modes` | 46 项通过，包含上述 API；原 `paired_files` 回归保留，交集不重复累计 |
| 默认部署 Python | 72 项通过、1 项镜像环境用例跳过 |
| 本地文档链接/章节锚点与 `git diff --check` | 通过 |

所有 Cargo 设置 `CARGO_BUILD_JOBS=2` 串行运行，缓存 `--offline`。结果 `/tmp/vane-root-identity-final-results.json`，日志前缀 `/tmp/vane-root-identity-final-`；初始 API 日志 `/tmp/vane-root-identity-api-initial.log`。单元根身份用例属于完整工作区，不重复累计。隔离 PostgreSQL 入口为 `postgres://vane_fixture@127.0.0.1:32769/vane_credential_auth_storage_01a25b78`，每个测试独立建立并清理 UUID 数据库。

## 待固定新候选

本子批修改生产源码，需要从干净新提交的 `git archive` 构建并核实 arm64、完整版本和镜像 ID；随后执行备份还原 4 项、实际 Compose 身份/卷还原 1 项，以及成套凭据 12 场景和媒体 3 场景。候选结果仍待回填。旧 `fbe43dc` 的已通过范围仍见[成套凭据还原](recovery-paired-restore-2026-12-10.md)和[媒体联合恢复](recovery-paired-media-2026-12-10.md)，不替代本批候选验证。


全部目录、数据库和 Docker 对象使用独立测试范围；外部 HTTP 为离线 Mock。真实实例切换、Missing 协议、真实网盘写入及性能/NAS 保持原未完成边界。
