# 凭据复制归档领域协议验证

2026-12-10。提交前基线 `e64ce59`。本子批实现 cloud 的受检准备、尝试、复制核验、完成及顺序引用还原，没有新增迁移或外部效果。实际行为与后续适配器步骤分列于[复制归档契约](../credential-journal-disposition.md)。

## 已覆盖的领域断言

- 原确认摘要、原固定来源、私有对象身份与准备 UUID 受检；错误摘要、owner、别名和格式不能生成准备。
- 不存在、零长度、精确前缀和完整副本有不同资格。领域只接受元数据及引用的结构约束；前缀字节必须由后续文件适配器比对，不解密为凭据。每份原来源必须有完整有效原件或完整副本作依据，部分尝试不能完成。
- 新尝试保留旧部分尝试，完成引用一套完整副本并保留此前观察；坏摘要、重复/缺失/乱序引用、错误序号、对象别名及外来引用拒绝。已完整副本进入完成阶段，不能再生成复制尝试。
- 复制还原后的 device/inode 与新 epoch 可重新核验，同一用户的 fresh 授权保存在最终核验中，原准备不覆写；错误用户或代次拒绝，旧日志版本 99 不需小于新授权版本 2。
- 目标名称只从账号、准备、尝试 UUID 与有界索引生成，拒绝越界和额外路径字段；每准备最多 32 次尝试，达到上限不丢弃持久引用。原日志仍禁止零长度，空前缀只适用于新尝试观察。
- 当前前缀、对象、授权与配额绑定改变核验摘要；顺序还原验证准备、全部尝试和可选完成，不能删除先前尝试或把部分尝试当最终副本。

## 检查结果

| 检查 | 结果 |
| --- | --- |
| 新领域专项 | 8 passed |
| fmt、完整 workspace/all-targets Clippy | 通过 |
| 完整工作区 | 623 passed / 391 ignored；11 组 doc-tests 完成 |
| 无 test-hooks 生产 lib/bins | 通过 |
| 既有加密文件保护专项 | 7 passed |

最终命令和结果保存于本机 `/tmp/vane-credential-copy-protocol-gates.json`，五项命令退出码均为 0。本文件保存长期结果。以 `CARGO_BUILD_JOBS=2` 串行执行 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --offline -- -D warnings`、`cargo test --workspace --offline`、`cargo check --workspace --lib --bins --offline` 与 `cargo test -p vane-server --lib --offline token::recovery::tests`。该子批只新增纯领域协议及受检类型的私有空前缀校验入口，常规日志的非空约束保持；不修改 PostgreSQL schema、存储过程、网络发送或运行身份，不以此前批次的隔离 PostgreSQL 结果冒充本批新增协议的持久验证。

首轮完整 Clippy 检出 `manual_contains` 和 `collapsible_if` 两项写法警告，已按建议修改并重新执行完整门禁；失败轮次不计通过，没有关闭或跳过 lint。

## 验收边界

上述回归是领域状态与引用检查，没有执行文件复制、fsync、PostgreSQL 处置事务、真实取消或崩溃窗口。pending 仍阻断，尚无管理处置按钮或 CLI 动作，也没有固定新的候选。后续必须补齐不可改写审计、实际密文/AAD/前缀核验、取消与崩溃接续、受检 catalogue、较新 pending 保护、整体开放及 file/env/passphrase 成套数据盘恢复。新的还原须建立新代次，包含备份中已 held/proof 的场景；旧无参准备的幂等接续不能代替新还原身份。性能、NAS、Missing 实验和真实切换按原范围保留。
