# 当前数据库与凭据数据盘成套备份

更新日期：2026-12-12。当前开发迁移只支持 format 3 与当前 schema；以下当前协议保留完整快照和未知副作用保护。带日期的旧验证只适用于其原版本。

## 输入与停写范围

`deploy/backup.py create` 增加 `--data-snapshot PATH --key-mode file|env|passphrase`。输入必须是由操作者明确提供的、已停写且与当前待 dump 数据库配套的独立 `/data` 快照。该工具不停止 core，不检查在线 core 的密钥配置，也不把拷贝一个正在变化的目录当成一致快照。

先停止所有使用该数据库和 `/data` 的 core/all 进程及其他写入者，完成配套数据盘快照；保持数据库业务停写至备份结束。备份目录必须位于快照之外。数据库保持在线。默认使用当前 Compose `postgres` 的 `POSTGRES_USER` / `POSTGRES_DB`。使用[外部 PG 模板](nas-install.md#使用已有-postgresql)时给 create 加 `--external`，通过同项目的 pgtools 连接指定专用库。

```bash
python3 deploy/backup.py create /private/backups \
  --data-snapshot /private/snapshots/vane-data \
  --key-mode file
python3 deploy/backup.py drill /private/backups/vane-backup-... \
  --image <已固定且包含对应恢复功能的镜像>
```

`file` 保存快照中的 32 字节 `master.key`；`passphrase` 保存 16 字节 `master.salt`，原口令单独保管；`env` 的原 `hex:` / `base64:` 主密钥也单独保管。drill 使用原 `VANE_MASTER_KEY` 环境值或终端隐式输入口令，清单不保存环境密钥或口令。密钥模式由操作者明确指定，不能从停写快照推断在线配置。

## format 3 清单与文件边界

新 bundle 包含 `vane.dump`、完整 `data/` 和作为完成标记的 `manifest.json`。清单保存：

- `format: 3`、密钥模式、dump SHA-256 和 `recovery_preparation_required: true`。
- 同一 PostgreSQL export snapshot 中的迁移校验和、业务数量，以及凭据恢复三类回执的 ID、账号、epoch、准备/最终尝试引用、ordinal、review_hash 和 snapshot_hash。dump 使用该 export snapshot，不分别查询不同时点的引用。
- 子树 review/member 库存；实际 dump 保留固定范围、原请求、版本、逐 ID 事实/时间及未完成进度。drill 按精确当前基线检查库存，清单遗漏或数量不符拒绝；只读 verifier 独立校验身份和范围。
- 共用清理观察库存；缺失宽限沿用原 UUID 与时间，drill 检查当前基线必须存在的库存，只读 verifier 核对运行/请求、绑定、范围、目录 ID、完成时间及宽限引用。
- 每个 `/data` 子项的相对路径、普通文件/目录类型和原权限模式；普通文件额外记录字符串字节数及完整 SHA-256。原 pending/tmp、空/部分/完整尝试、其他普通文件及空目录全部复制，不按文件名或完成状态筛掉恢复证据。

固定候选的 `backup_drill` 三密钥用例还逐值比较完整目录/FULL 和暂停 FULL 的原观察、绑定、范围、目录身份、完成时间与 Missing 宽限引用，检查暂停 FULL 仍缺完成时间与目录身份；原 WRITING/MOVING 意向独立保留，不人为纳入 Missing 样本。清单篡改后的观察数量也必须被拒绝。原有限实测见[历史候选记录](validation/recovery-library-cleanup-candidate-2026-12-11.md)，镜像和修正夹具分别记录源码，不以夹具代码存在替代镜像验收。

复制固定源与目标目录 fd，子项使用 NOFOLLOW；文件使用 NONBLOCK 和 EXCL，避免链接或特殊文件替代与覆盖。最终根不跟随软链接，但根路径的祖先可以使用系统目录别名。拒绝软链接、硬链接、FIFO 等特殊项，以及超过 16384 项或 64 层的树。文件按 1 MiB 分块读取；清单最大 64 MiB。`/data` 应保持凭据/配置范围，媒体树使用独立快照。

备份前后核对名字集合、字节、对象、owner、权限、长度和修改时间；同字节的新 inode 替代仍拒绝。子项原模式保留；凭据文件 owner 必须与其 `token-recovery` 目录一致，不能利用复制后的统一 owner 掩盖源端异常。目标 owner 是执行备份的身份，恢复部署须按运行身份授权目标盘，不能声称原 inode、owner 或时间在跨盘复制后相同。目录根采用私有权限，源字节及原对象保持。

副本、目录、dump 和清单执行 fsync。源或副本变化、取消或任一步失败均返回失败并保留不完整 bundle，方便检查；工具不递归删除可能混入的外来文件。没有完成标记的目录不能作为备份成功。清单及 dump 需存放在受保护的私有位置；摘要用于配套核对，不能替代备份来源的可信保管。

## 隔离 drill 与实际恢复

format 3 drill 在创建 Docker 对象前核对完整数据盘清单。清单路径只参与比对，不作为读取/写入路径；重复字段、错误 JSON 类型、遗漏、增加或摘要不符均拒绝。随后在无发布端口、无外部路由的新 PostgreSQL 匿名卷实际 `pg_restore`，从还原后的迁移读取三类审计及引用，精确比较后才运行候选镜像的只读 `verify-restore`。

整理处置的 v1 终止、内嵌 v1 默认布局核验和 v2 当前位置核验与原 journal、关闭修订审计、claims 一并保留。只读校验重新经过领域受检还原；版本/位置不合法、越界父目录（即使摘要重新计算）、损坏世界摘要或引用均拒绝，不以 SQL 行存在或数量相等替代核验。[实际备份还原回归](validation/organizer-current-location-backup-2026-12-10.md)覆盖 12 个执行、6 份处置及逐值不改写。

候选使用当前 uid:gid，将 bundle 的 `data` 只读挂载到 `/data`，仅共享隔离 PostgreSQL 的网络；不挂载生产数据或媒体目录。结束后再核对全部配套文件。只读校验还会经过实际凭据密文/AAD、catalogue、前缀及终态依据检查；部分副本保留，不自动续写或结算。

当前只接受 format 3 与完整的 2026121201、2026121401、2026121501、2026121502、2026121503 迁移集合。原 format 1/2、旧 schema 和 key-only bundle 均拒绝。完整数据盘快照及显式 key mode 是必填条件。首次备份前先成功启动 core/all，建立[主密钥绑定](database.md#主密钥绑定)。没有账号或媒体服务器也能核验。已有凭据仍须逐条解密并通过领域校验。

drill 不准备新 epoch、不重新授权、不执行归档/结算，也不开放后台。实际恢复必须按[恢复顺序](recovery-admission.md#恢复顺序)生成并保存新的 restore-id，在启动前持久准备；备份里的旧 held/proof 继续作为历史。新代次需 fresh 同身份授权和当前文件核验，接续原准备或历史终态，再单独核验并明确开放。已有部分尝试保留，旧确认不能重放。媒体目录绑定和播放仍需配套验证。

工具回归见[成套备份验证](validation/recovery-paired-backup-2026-12-10.md)，实际 12 场景、新 ID/授权/接续/开放与固定候选见[成套恢复验证](validation/recovery-paired-restore-2026-12-10.md)。它不代表真实网盘、NAS 或真实实例切换通过。

整理的 Docker 还原夹具已扩展至 v5：18 个执行、12 份独立处置，包含有/无回执 mkdir 的原计划文件子集和完整成员。备份、实际还原和重复只读核验比较原 journal/hash、未知回执、取消、claims、审计及原同步运行；同步修改处置审计的逐成员损坏和重算摘要越界成员也必须拒绝。原批次同一固定镜像的完整结果见[历史候选](validation/recovery-current-directory-contents-candidate-2026-12-10.md)，先前 v1–v4 候选保留原范围。

损坏证据的构造同样保留原目录身份来源：有回执时使用原回执，无回执时才传明确人工 ID。越界成员按正常顺序保存并重算世界摘要，确保实际验证领域成员资格。

配套媒体树的复制、新根/文件对象、未决本地登记、凭据接续及重新开放另见[媒体联合恢复验证](validation/recovery-paired-media-2026-12-10.md)。这是小样本隔离验证；媒体盘仍独立快照，不纳入公共 `/data` 备份入口。

2026-12-12 当前 format 3、精确基线与固定镜像结果见[当前迁移交付](validation/current-architecture-migration-2026-12-12.md)。整理还原夹具使用环境密钥时明确声明 `--key-mode env`，不得借文件模式省略实际密钥条件。

2026-12-12 当前受限运行身份 Compose 演练已同步 format 3：先停止本轮隔离 core，复制独立 `/data` 快照，显式传入 `--data-snapshot` 与 `--key-mode file`，核对 `data/master.key`。固定候选 `7cd84c9` 的镜像复核通过初始化、受限身份、成套备份、实际还原及重启；旧夹具省略参数及读取 `keys` 的两次失败日志保留，生产备份协议没有恢复旧兼容。备份工具 21 项单元回归通过。
