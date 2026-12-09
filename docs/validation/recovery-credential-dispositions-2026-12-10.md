# 凭据复制归档持久审计验证（2026-12-10）

来源为新还原身份提交 `4f79d33` 后的 0037 子批。新增不可改写准备、复制尝试、完成回执及受检 catalogue；当前没有文件复制或处置管理动作。数据库专项中的复制观察为显式夹具，不作为实际字节、AAD、fsync 或配套数据盘验收。原 pending/tmp 保留并阻断；有持久文件引用的启动、只读还原和 key-only drill 当前要求配套文件核验。

本批范围包括固定列/快照/摘要、完整协议与历史精确 proof/prepared 引用、恢复单例先于账号的锁序、连续 ordinal 和唯一完成、重复回执、失败/取消零回执、旧确认和新 epoch、损坏现代 schema、三类备份数量及整体快照/最终表锁。迁移不回填或改写原账号、配额、任务、迁移记录或文件。实际文件效果、管理入口和三种密钥成套还原继续按[接续契约](../credential-journal-disposition.md#接续文件步骤)推进。

最终 Rust/Cargo/SQL 来源 SHA-256 为 `a2d731097ca7dc860d3254a2a8fbec6b98f91b57bb42de171c0f52bee40dde59`；下列全部门禁在该来源执行，运行期间指纹未变。Python 备份源码在最终完整部署回归后没有再改动。

| 检查 | 命令 / 范围 | 结果 |
| --- | --- | --- |
| 格式 | `cargo fmt --all -- --check` | 通过 |
| 完整 Clippy | `CARGO_BUILD_JOBS=2 cargo clippy --workspace --all-targets --offline -- -D warnings` | 通过 |
| 工作区 | `CARGO_BUILD_JOBS=2 cargo test --workspace --offline` | 627 passed / 406 ignored，11 组 doc-tests 完成 |
| 生产目标 | `cargo check --workspace --lib --bins --offline`，无 test-hooks | 通过 |
| 完整恢复管理 | `cargo test -p vane-server --test pg_admin --offline recovery_cases -- --ignored --test-threads=1` | 36 passed，含最终复制审计 8 项、新还原身份 7 项及既有恢复保护 |
| 存储 | `cargo test -p vane-db --test pg_integration --offline -- --ignored --test-threads=1` | 33 passed |
| 凭据重启恢复 | `cargo test -p vane-server --test pg_server --offline token_recovery -- --ignored --test-threads=1` | 1 passed |
| 独立 runtime 身份 | `pg_runtime_role -- --ignored --test-threads=1 --nocapture` | 1 passed，覆盖新/旧库 |
| 完整部署 Python | `python3 -m unittest discover -s deploy/tests` | 55 passed / 1 skipped，包含三类清单与 key-only 拒绝回归 |

PostgreSQL 使用隔离容器 `vane-redesign58-01a25647`、`vane_fixture`、回环 32769 与测试库 `vane_credential_auth_storage_01a25b78`，逐用例创建并清理独立数据库，实际执行全部 37 个迁移。runtime 身份另建 `vane-credential-auth-role-01a25b78` 临时 PostgreSQL 18 容器并由 finally 清理；没有调用真实 Compose 项目。Cargo 门禁串行使用 `CARGO_BUILD_JOBS=2`。

机器结果为 `/tmp/vane-credential-disposition-gates.json`，最终日志为 `/tmp/vane-credential-disposition-final-*.log`。首轮结果保留在 `/tmp/vane-credential-disposition-gates-first.json` 与 `/tmp/vane-credential-disposition-first*.log`，最终命令由 `/tmp/vane-credential-disposition-final-gates.py` 执行。文档本地链接、章节锚点和差异检查通过。

8 项 PostgreSQL 用例只验数据库协议：确认相同回执保持原行，账号并发准备与连续尝试序号，失败/取消零回执，原业务与 pending/tmp 字节保留，新授权/配额变化/新还原代次拒绝旧确认，历史 proof/prepared 引用与现代坏 schema 拒绝，以及最终开放在 count/latest 未变时仍受检审计。完整/部分密文复制、真实 fsync、catalogue 发布、迟到 pending 清理和成套数据盘还原尚未验收。

文档检查覆盖 101 个文件、1171 个本地链接和 218 个章节锚点，零错误；最终差异检查通过。

首轮专项为 5 passed / 1 failed：夹具只改 `quota_revision`，现有触发器因配额配置未变而保持原版本，旧确认理应仍有效。夹具改为实际更新 `quota_config.list_qps`，没有放宽生产 CAS；随后新增锁序和最终审计复查用例，共 8 项通过。首轮完整 Clippy 指出测试中三处可用 `std::slice::from_ref` 代替克隆，修正后在最终源码上重跑完整门禁。以上失败轮次独立保留，不计作通过。
