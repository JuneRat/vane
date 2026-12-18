# 成套备份工具验证

2026-12-10，接续凭据管理提交 `2b8bd56`。本子批只包含部署工具与现行契约；没有 Rust、迁移或业务数据回填。

## 已覆盖的工具行为

`backup.py create --data-snapshot --key-mode` 复制完整停写数据树，保存同一 PostgreSQL export snapshot 的审计引用与 dump；format 2 drill 比较文件清单、实际还原引用后只读验证。发布包带入 `backup_data.py`。契约与实际恢复步骤见[成套备份](../deployment.md#备份前提)。

离线用例覆盖三种明确密钥模式、不检查在线 core、原件/部分/空尝试/普通外来文件/空目录保留、字节与源对象不变、软硬链接和特殊项拒绝、复制前后源及目标替代、同字节 inode 替代、预算、重复字段和严格 JSON 类型、源内目标拒绝、owner 不一致拒绝，以及失败不递归清理外来输出。drill 的 Docker 调用均 Mock，核对只读挂载、隔离网络、审计遗漏/引用变化/密文变化拒绝及验证后文件复查。

## 最终工具检查

`PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s deploy/tests -v`：73 项执行，72 项通过、1 项镜像环境用例跳过。日志 `/tmp/vane-paired-backup-deployment-final2.log`。文档本地链接/章节锚点和 `git diff --check` 通过。宿主 Python 3.9 已通过，子项检查使用 `os.stat(..., follow_symlinks=False)`，不依赖该版本尚未支持的 `Path.stat(follow_symlinks=...)`。

早期异常证据保留 `/tmp/vane-paired-backup-initial-tests2.log`；修正后通过，早期结果不计最终验收。最终增加失败输出保护与 JSON 类型/重复字段断言后重跑全部部署回归。

## 后续实际演练

本记录的 Docker Mock 不计实际 `pg_dump` / `pg_restore` 或镜像验收。[后续实际恢复子批](recovery-paired-restore-2026-12-10.md)已完成三种密钥、备份本来 held 且有旧证明、准备/部分/完整尝试与历史终态、新 restore-id、fresh 同身份授权、接续、整体开放及播放，并固定包含全部恢复增量的新候选。当前固定候选为 `fbe43dc`，早期 `fbf2924` 验收范围保留；没有执行真实实例切换、真实网盘写入或 NAS 容量验证。
