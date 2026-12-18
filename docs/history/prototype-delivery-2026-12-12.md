> 历史快照。命令、授权和验收结论仅适用于当时的环境。参阅[当前状态](../status.md)和[开发版部署](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/prototype-delivery.md)。

# 原型替换与真实实例切换方案

当前开发程序仅支持 2026121201 基线，首次切换按[2026-12-12 新开发基线](#当前开发基线切换2026-12-12)执行；后续已完成[容量修复的同 schema 镜像交付](#容量修复的同-schema-镜像交付2026-12-12)，当前已准备[吞吐修复候选](#物化吞吐修复的交付准备2026-12-12)，尚未切换。以下旧候选、旧库升级和备份矩阵保留其原批次范围，不再是当前迁移要求。

2026-12-11 候选增量。第 8 项本地隔离交付已完成；后续按用户指令已[替换本地运行镜像](../validation/local-image-switch-2026-12-11.md)，迁移到 0040 并健康运行，原账号同身份刷新、NAS Emby 连接和整体恢复准入均通过，后台已开放，其他实际环境未切换。下表保留 2026-12-10 的真实对象只读快照。当前主链路候选源码 `7bf28d9` 包含迁移 0040、目录轮转修复、持久媒体刷新和控制台状态；镜像与同版本源码的验收范围分别记录在[主链路候选验证](../validation/mainline-candidate-2026-12-11.md)。前代恢复矩阵保留原版本范围，源码与小样本交付不代表 NAS、真实网盘/CDN、解码、容量或完整 R3 验收。

## 当前主链路候选

固定源码为 `7bf28d93f20f154678611cebe10b42f830c4427e`，本地标签 `vane:mainline-candidate-7bf28d93f20f`，arm64 image ID 为 `sha256:69788751569078ff62689f78aeae9c895ba372083f6c654bc638634bdbf765ca`。这是本机候选，尚未发布到镜像仓库，也没有 amd64 验收；迁往其他主机须传递镜像并重新核对 image ID、架构和完整 version，不能把本地 ID 当作远端仓库 digest。

独立无外网 Compose 已验证前一候选的 0039 schema 升至 0040、原 39 项迁移校验和及专用探针行保留、迁移重复执行、受限运行身份、实际 HTTP 前端资产、媒体配置 API 和重启。状态 API 在实际镜像中验证鉴权及不存在任务的响应；非空状态、目录发现、受管 STRM、刷新重启接续和单跳 302 由同一固定源码的 16 项隔离 PostgreSQL/外部 Mock 集成回归验证。没有为发行二进制增加外部 Mock 地址或 TLS 绕过，不能把源码回归计为实际镜像的完整播放链路。

实际切换前，在私密候选 override 中固定两个服务的同一引用：

```yaml
services:
  vane:
    image: sha256:69788751569078ff62689f78aeae9c895ba372083f6c654bc638634bdbf765ca
  migrate:
    image: sha256:69788751569078ff62689f78aeae9c895ba372083f6c654bc638634bdbf765ca
```

该片段与实际部署的环境和现有 override 合并，先用 `docker compose ... config --images` 核对引用，迁移与启动明确禁用构建及拉取。下文停写、成套备份、新恢复身份与保护开放流程仍是实际接管的前置步骤。候选验收批只准备方案；后续本地替换已更新私密 override，实际结果见[替换记录](../validation/local-image-switch-2026-12-11.md)。

## 对象与不变范围

只读检查到的当前本机部署如下，实施前须再次核对，不从本页推断其他 NAS 使用相同路径：

| 对象 | 已观察值 | 处置 |
| --- | --- | --- |
| Compose 项目 | `vane`；工作目录 `/Users/sun/Code/vane`；`docker-compose.yml` 加本地 override | 私密保存完整配置和环境；本地 override 不提交 |
| Vane 服务 | `vane-vane-1`，`vane:0.4.0-rc.8`，镜像 `sha256:a80bf872e346fa30a1bd9474556169253140a822b538eb1d4a11c3ba1a27fb6a` | 保存旧镜像；候选使用独立不可变引用，不覆盖旧标签 |
| 数据库 | `vane-postgres-1`，PostgreSQL 18，卷 `vane_pgdata` 挂到 `/var/lib/postgresql` | 保留数据库和迁移校验和；初始化身份只用于维护 |
| Vane 数据 | `vane_vane-data` 挂到 `/data` | 成套保存主密钥/盐和凭据恢复日志 |
| 本地媒体 | `vane_local-media` 挂到 `/media` | 包括受管产物及全部外来文件；不能只备份 STRM |
| Jellyfin | `vane-jellyfin-1`，镜像 `jellyfin/jellyfin:10.10`，媒体卷只读挂到 `/media/strm/vane-e2e` | 保留媒体路径、配置卷 `jf-e2e-config` 和绑定；需要停媒体库自动刷新 |
| 监听器 | 8097、19798 发布到宿主全部地址；19799 只在回环；Jellyfin 18096 在回环 | 切换保留实际 STRM base，另核对私网访问限制；不新增公网管理入口 |

原只读快照批没有读取或记录真实 Token、密码、Cookie、密钥、任务内容。待执行清单须在私密操作记录补齐：维护时间、全部 core/proxy 所在机器和版本、实际 schema 与校验和、任务账号/远端根 ID、本地根 device/inode、媒体/节点绑定、密钥来源、备份位置和恢复空间。任一对象与此表不符时先更新记录；该快照不构成切换授权。2026-12-11 后续本地替换已获用户明确指令，范围、私密备份和结果见[实际记录](../validation/local-image-switch-2026-12-11.md)。

## 入口替换与数据映射

| 内容 | 候选行为与保留规则 |
| --- | --- |
| 手动、Webhook、cron、事件、整理入库 | 统一持久请求和 library 固定运行资格；不再有新的路径直跑或独立事件准入生产者 |
| 旧共享密钥 Webhook | 固定 410 迁入提示；使用任务专用凭据和稳定键，按[接入说明](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/ecosystem-triggers.md#旧接口接入)替换发送方 |
| 旧 FULL/INCREMENTAL/PATH_TRIGGER/EVENT 运行 | ID、检查点、暂存、结果保留；不虚构新请求。未结束运行阻止新工作，先核对并显式取消；所需新工作重新选目标受理 |
| 已有持久请求 | 保留来源、原目录 ID/路径、绑定代次、选项、请求/运行关系；同键仍回放原请求；失败或取消后的新键重试保留原目标 |
| 迁移 0033 → 0037 | 0034 新增重试关系，0035 新增本地意向审计，0036 新增授权证明，0037 新增准备/尝试/完成回执；原业务行不回填。更早 schema 按原迁移及明确派生规则升级 |
| 迁移 0038 → 0039 | 0038 保留消失目录已知子树核对；0039 将已完成目录观察映射为共用清理观察，沿用原 UUID、范围和时间，保留已有缺失宽限引用；不删除原业务行 |
| 迁移 0040 与媒体刷新 | 新增逐任务/媒体实例的持久刷新意向；不回填旧完成运行，不将历史入库认作已刷库。新运行结算及受管审批清理同事务交接，解绑只退出相应意向；媒体绑定、API Key、预热配置及旧运行保留。恢复保护阻断发送，状态 GET 不结算或重发 |
| 任务、文件、凭据 | 保留原身份、版本、受管指纹、状态、Token 版本和冷却；quota_revision 由 0033 映射为 1。不重新注册任务，不重置文件状态 |
| WRITING/MOVING 与凭据日志 | 保留原文件和审计。强指纹本地登记按[逐条处置](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/recovery-admission.md#未决本地意向的逐条核验与处置)处理；凭据按新代次同身份授权、准备/复制/完成/结算处理。无法核验或仍未完成时继续阻断 |
| 未决整理与占用 | 取消只停止后续步骤，不回滚远端。无在途可显式终止；未知写入按[处置契约](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/organizer-disposition.md)核验原布局、有限文件当前位置、目录当前名称、受检目录当前位置及有限非空内容。无在途终止及 v1/v2/v3/v4/v5 核验证据、独立处置与关闭修订审计、原日志/回执/取消/claims 一并备份还原，不直接改库解锁 |
| 旧整理交接 | 保留原 completion/request/run；缺少固定目标或无法解释的历史状态保持待复核，不补造成功回执 |
| proxy 授权 | 每节点独立身份与媒体范围；旧全局凭据不自动转换。实际有独立 proxy 时须按[节点授权](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/proxy-grants.md)逐节点签发并成组替换 |

只在集成测试启用低层旧运行夹具，用于证明历史检查点仍被安全拒绝或处置；发行二进制不启用 `test-hooks`。文件修复与删除批准仍是独立受管操作，未被请求入口完整替代，因此保留其资格和锁。

## 停写和成套备份

1. 在维护前，用原版本配套 `backup.py create/drill` 验证在线备份链路和密钥可解密。该脚本依赖运行中 Vane 的 `exec`，此份在线备份不能替代下面的最终停写快照。
2. 暂停外部 Webhook/NAS 自动化发送，停止全部 core/all 与后台执行者，等待正常退出；暂停 Jellyfin 扫描/刷新，记录未结束运行、请求、整理、文件意向和凭据日志。拆分 proxy 摘流，不能通过旧授权快照继续放宽权限。
3. 仅保留 PostgreSQL 服务，数据库业务保持停写。先从停止的 `vane_vane-data` 制作独立 `/data` 快照，同时保存 `vane_local-media` 的配套快照；保留权限、目录结构及外来文件。PostgreSQL 在线运行时不能直接拷贝其文件当作一致物理备份。
4. 使用当前工具制作成套逻辑备份，密钥模式按原配置明确选择 `file`、`env` 或 `passphrase`：

   ```sh
   umask 077
   python3 deploy/backup.py create <私有备份目录> \
     --data-snapshot <独立停写数据盘快照> --key-mode <原密钥模式>
   ```

   format 2 保留全部 pending/tmp、零/部分/完整尝试及普通外来文件，dump 和固定审计引用来自同一 export snapshot；工具不停止或改写源。另存完整 Compose/环境、原环境主密钥/口令和媒体快照。不能用新空 `/data` 卷替代，失败输出原位保留供检查。
5. 为 bundle、媒体快照、配置及旧镜像记录校验和与同一停写批次，确认恢复空间和运行身份。对 bundle 用固定候选执行 `backup.py drill --image <固定引用>`，在独立网络、匿名 PG 卷和只读数据盘核对引用及密文。再对完整组合单独演练新 restore-id、重新授权和开放；只读 drill 不执行这些动作。未证明可还原不进入真实迁移。

## 迁移、保护与开放

1. 为实际 Compose 加私密候选 override，使 `vane` 和 `migrate` 指向同一个已验证镜像引用；核对最终配置，但不要把展开的环境输出写入公开日志。不要使用 `up --build` 意外覆盖原镜像。
2. 旧服务仍保持停止，执行一次性迁移服务及 runtime 授权。本候选迁移范围为 0001–0040，须核对实际库的版本和校验和；维护身份与运行身份保持独立。失败时停止，不编辑历史迁移、删行或绕过校验。
3. 在同一候选与原数据目录上运行 `verify-restore`。这只检查密钥、持久格式、引用及重试关系，不代表当前云端状态已一致，也不开放写入。
4. **为本次实际还原/接管保存一个新 UUID，启动任何 core 前执行 `prepare-recovery --restore-id <UUID>`**。回执丢失复用同一 ID，不能每次重试重新生成；备份中已有 held/授权证明时也必须建立新 epoch。当前固定候选已包含该新恢复身份功能。本次从旧原型接管也采用保护流程，防止旧暂停工作被误作当前工作。命令持独占维护锁；不能依赖锁检测没有新协议的旧二进制，所以停旧进程是前置条件。
5. 启动候选 core，确认恢复状态为 held。通过管理台/CLI 取消旧同步和请求、拒绝旧审批、重置旧预热、核验和处置整理。按当前允许动作逐条核验本地意向登记，无法确认目录身份时继续保护。凭据先完成本代次同身份授权，再核验、准备、复制、完成或接续终态；原件与旧尝试不删除。任何未结算活动日志、未完成准备、其他本地意向或无法解释的云端布局仍在时保持阻断，不能把演练通过当作强制开放资格。
6. 执行 `vane admin --timeout-secs 120 recovery review`，核对当前账号身份、目录 ID/祖先、本地根身份和媒体绑定。保存不含秘密的 epoch/hash 与阻断摘要；管理员接受当前观察后执行 `recovery admit <epoch> <evidence_hash>`。服务端会重新核验，不复用过期摘要。完成后查询 `recovery status`，确认同 epoch/hash 且 `held=false`。固定候选 CLI 会将成功的 HTTP 204 空响应误报为 `invalid admin JSON response`；本地切换已按状态确认成功，不能仅凭该退出码断言准入失败，详见[实际准入记录](../validation/local-image-switch-2026-12-11.md#准入与最终核验)。
7. 先对专用小目录提交新键请求，验证同键回放、原目标、物化内容、取消和新键重试；在关闭自动预热时仍应出现逐实例刷新意向，控制台可查期限和结果，真实媒体服务发现 STRM 后再验证有权播放单跳 302、无权拒绝、解绑后缓存失效、转码透明回源及各 proxy 获准范围。“已受理”仅是刷新 HTTP 回执，不证明媒体发现或播放成功。确认后逐个恢复自动化来源，观察积压和等待原因。

`prepare-recovery`、review/admit 的完整命令与安全边界见[恢复准入](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/recovery-admission.md#恢复顺序)。保护开放会重置缺失派生宽限，保留原观察和审计；Missing 协议未完成前仍不启用 Open115 自动 unlink。

## 失败与回退

任何迁移、校验、身份或副作用核对失败都停止开放。先停候选写入并保全失败状态，再在新隔离卷还原停写前的数据库、数据目录、媒体目录及配置，使用原镜像检查。旧二进制不得直接连接新 schema，也不能仅重启旧标签作为数据回退。

网盘操作与凭据轮换不会随数据库回拨；若候选已经开放写入，必须核对这段期间的远端效果和凭据变化。旧版本不具备新恢复保护时，维持网络/任务停写，不能让旧进程自动重放。只有匹配快照、原授权和未决效果全部解释清楚后才恢复流量。真实切换后的结果单独记录，不回填为本次隔离验证。

## 恢复增量与当前候选

当前主链路候选见[上文](#当前主链路候选)，本节保存前代恢复验证的适用版本。早期 `fbf2924` 的第 8 项验收保留在[原记录](../validation/redesign-delivery.md)。前一固定源码 `58be3245e9b75adffcc7061dbfbb37db1ab43dd7`、arm64 镜像 `sha256:e11b369471bfdfffd64c5e7692646d184f6ed04d791780d3ace1a475761c6402` 包含 0035–0039 和既有恢复增量；同一 image ID 的 Compose/HTTP 与三密钥观察、宽限和四态子树还原通过，见[有限候选验证](../validation/recovery-library-cleanup-candidate-2026-12-11.md)。修正后的夹具源码为 `92573e277f5e2b6559551eee06e959ebfabeabca`，只改变测试文件和说明，生产业务代码与迁移未变，因此分别记录版本并复用固定镜像。六旧 schema、18 整理执行/12 处置、三密钥凭据 12 场景和媒体 3 场景的完整矩阵仍属于[原 v5 候选](../validation/recovery-current-directory-contents-candidate-2026-12-10.md)；上一子树候选保留[原范围](../validation/recovery-library-subtree-candidate-2026-12-10.md)。主链路候选没有重复执行这些恢复矩阵，不能把旧结果移记为新镜像验收；上述候选验收批未切换真实实例，后续本地切换另见本页入口。

| 恢复增量 | 契约与证据 |
| --- | --- |
| 0035 本地意向审计 | [逐条强指纹核验及登记处置](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/recovery-admission.md#未决本地意向的逐条核验与处置)，不改变原字节或远端事实 |
| 0036 同身份授权证明 | [新代次重新授权](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/cloud-access.md#恢复期的同身份重新授权证明)，旧会话幂等不能补造证明 |
| 新 restore-id | [恢复顺序](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/recovery-admission.md#恢复顺序)，每次实际还原新 ID，同次接续复用 |
| 0037 凭据准备/尝试/完成 | [持久审计及实际复制/结算](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/credential-journal-disposition.md)，保留原件及全部尝试，完整回执后比较自身旧记录 |
| API/CLI/控制台管理 | [分阶段确认及终态接续](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/credential-journal-disposition.md#管理处置入口)，整体核验 409 时仍能接续 |
| format 2 成套备份 | [完整停写数据盘和同一 PG 快照引用](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/paired-backup.md)，key-only 遇非空引用拒绝；drill 只读，不开放 |
| 父路径阻挡与有限布局处置 | 本地明确非目录阻挡按原规则结算登记，外来字节保持；未知 move/rename 仅接受原扫描范围内的位置与内容身份，原事实保留；未知 mkdir 的 v3 仅接受明确身份、原父目录内的空目录当前名称；v4 仅接受原完整扫描父范围或 VERIFIED 创建目录内的明确空目录位置变化；v5 仅接受原位置的原计划文件子集 |
| 整体本地根身份 | [固定 fd/当前配置名字 NOFOLLOW 比较](https://github.com/JuneRat/vane/blob/ff7be44bd095ba8df37043521cea0d849deb61e1/docs/recovery-admission.md)，旧摘要或软链拒绝，合法新根须重新确认 |

前代[凭据联合恢复矩阵](../validation/recovery-paired-restore-2026-12-10.md)覆盖 file/env/passphrase 的准备、短前缀、完整尝试及历史完成；还原新 DB/文件对象后保存新 ID，重新同身份授权、原准备接续、整体开放和单跳 302 均通过。原账号/配额/任务/请求/文件/迁移/审计在 backup、restore 和离线准备前后逐值保留；原日志、旧尝试、STRM 及非受管媒体保持。外部 HTTP 为 Mock，不能据此宣布真实网盘、CDN、解码或 NAS 验收。

无法核验的目录身份、任意偏离未知整理布局、Missing 真实协议、性能/NAS 和其他实际环境切换继续按[当前剩余范围](../status.md#验收缺口与近期工作)保留。存在非空引用时，切换必须采用本页成套备份与新 ID 流程；不能回退到 key-only 或借旧 proof 开放。

配套媒体根的实际重建已完成[独立三密钥联合恢复验证](../validation/recovery-paired-media-2026-12-10.md)：新根与文件对象重新核验，旧摘要拒绝，明确登记处置和凭据接续后再整体开放。该小样本通过不代表任意来源媒体树或真实挂载可信；实际切换仍须保管匹配快照并核验当前根与全部未决工作。

前代 `4fc0bfd` 的 v1–v3 镜像范围继续保留在[目录名称候选记录](../validation/recovery-current-directory-candidate-2026-12-10.md)，不改记为 v4 验收。

## 当前开发基线切换（2026-12-12）

本轮用户已允许旧 Vane 开发业务数据不保留。当前程序只支持 2026121201 空库基线，旧库不自动升级；旧迁移链、检查点和备份还原分支已移除。

具体切换：固定同一代码提交/镜像，建立新开发数据库，由维护身份初始化并授予运行身份权限；账号、任务、媒体绑定、节点授权及日常策略作为当前配置明确录入，运行/暂存/物化登记/整理及预热历史不迁入。仅重建 Vane 服务，NAS Emby、Jellyfin、真实网盘及非受管文件保持。新入库可以按当前强指纹规则登记已有受管产物，不能因旧数据库被重建而删除同路径文件。

当前镜像与新库须配套切换；不得把旧数据库塞入新镜像后修改迁移表制造兼容。写开关和自动 unlink 继续关闭。隔离安装、业务回归、固定镜像及实际切换结果见[本轮记录](../validation/current-architecture-migration-2026-12-12.md)，只有记录中的实际运行范围算作已部署。

本轮切换已完成：生产源码 `cdd6354`、镜像 `sha256:85a3cd268f66bc55872af50719f8727ee0aa4ed7d2f0ebfd745aed699ecee842`。原库名保留供正常备份连接，新空库只含 2026121201；具名 inactive 旧库已删除。仅 vane/migrate 固定镜像改变，当前配置、主密钥、17 个原媒体文件字节及原 PostgreSQL/Jellyfin/NAS Emby 保持。自然重新登记、当前双实例刷新、Jellyfin 发现及 NAS 目录依赖以[本轮实际记录](../validation/current-architecture-migration-2026-12-12.md#本地开发实例切换)为准。

## 容量修复的同 schema 镜像交付（2026-12-12）

在上述迁移之后，本地实例已交付固定源码 `7cd84c908c5997c6f861c35b26f58e96b080cc4f` 的宽目录路径受理修复。本地 arm64 标签 `vane:capacity-7cd84c908c59`，image ID `sha256:0cdcb09a023dbdeab7234393ec85735d3ecf13141c38841600967110bcf25f22`。同镜像的独立 Compose 初始化、受限身份、format 3 成套备份、实际还原及重启用例通过；源码门禁与隔离数据库回归另按具名结果复用，详见[本轮证据](../validation/capacity-current-2026-12-12.md#固定镜像与本地交付)。未发布仓库或验收 amd64，跨主机传递须核对实际 image ID、平台及完整版本。

本地实际操作只将私密 override 的 `vane` 和 `migrate` image 字段固定到同一镜像，再执行 `docker compose up -d --no-deps --no-build --pull never vane`。只重建 Vane，不运行 migrate、不清库；2026121201 与全部现行配置保持。原镜像保留，其他服务身份、挂载、媒体/节点绑定、NAS Emby、17 条登记和 17 个原文件字节保持。健康、完整版本及无在途工作核验通过；恢复记录缺失，原 `recovery::allowed` 为 true，没有补造恢复状态。

其他实际环境切换仍须具名授权和可审阅对象方案；同 schema 更新不能照搬上文首次迁移的清库动作，实际还原仍按当前成套备份和新恢复身份保护流程执行。整理写开关和自动 unlink 保持关闭。本次目标规模实验完整完成但物化播放抗干扰未通过，不代表目标容量、完整 R3、实际自动清理或 NAS 验收。

## 物化准备修复的交付方案（2026-12-12）

本批已完成固定镜像和同 schema 替换准备，不切换正式实例。候选源码为 `50688b37997b3c4610b1a4c5535d5f86f53f9ddb`，本地标签为 `vane:materialization-50688b37997b`，平台为 Linux arm64；固定 image ID 为 `sha256:f85a21888b0436efc560f3a12fcdf413fb3bee92cd959d6a9ed5db447ce3f6be`。完整版本、UID 10001 和当前 format 3 的隔离 Compose 交付用例通过，目标规模配对及全量耗时差异见[本批验证](../validation/materialization-performance-2026-12-12.md)。构建输入只采用该提交的 Dockerfile、Cargo 配置、crates 和 web，已逐字节核对，不含本地配置和凭据。候选与现行实例均使用 2026121201，不执行迁移或开发库重建。

实际替换获得指令后，先只读核对本地 Compose 项目中的 `vane`、`migrate`、PostgreSQL、Jellyfin 及 NAS Emby 绑定，确认运行镜像、健康、在途请求、现行媒体登记和字节指纹；核对私密 override 的变更范围仅为两个 image 字段，原配置、身份及挂载保持。将 `vane`、`migrate` 固定到同一已验证 image ID，再执行：

```bash
docker compose up -d --no-deps --no-build --pull never vane
```

只重建 Vane。之后只读核对健康、完整源码版本、原媒体登记/字节、配置及节点授权；不重做归档或用户已确认的播放测试。保留现行 `7cd84c9` 镜像及替换前的两个 image 引用，若候选启动或健康失败，恢复原引用并仅重建 Vane；镜像回退不撤销已完成的业务副作用，不通过改写请求状态或期限制造成功。NAS Emby、非受管文件和网盘源文件保持，整理写开关与自动 unlink 不开放。

本计划没有执行真实切换；候选的离线 302、隔离备份还原及启动结果各有独立口径，不能替代 NAS、目标统一容器预算、真实多任务、长稳、实际自动清理或完整 R3 验收。

## 物化吞吐修复的交付准备（2026-12-12）

当前生产候选源码为 `d54ca3e9d652deaf3a12207896136a9f880e81ac`，包含准备阶段分批让出和未变化附属文件单次强指纹读取优化。原项目 Dockerfile 构建的本地标签为 `vane:throughput-d54ca3e`，固定 Linux arm64 image ID 为 `sha256:6da73eecd7f0636d1cfb199d940df45d8305eb57292c230ba7372c2ba79ca045`；不启用 test-hooks。完整版本、UID 10001、前端检查和当前 format 3 的隔离 Compose 初始化/成套备份/实际还原/受限身份重启通过。具名源码、保护规则、容量结果和限制见[本批验证](../validation/materialization-throughput-2026-12-12.md)。镜像仅在本机，未发布仓库或验收 amd64，不将本地 image ID 当作远端仓库 digest。

候选与现行 `7cd84c9` 均为 2026121201，同 schema 替换沿用上节的只读预检、仅改两个 image 字段、只重建 Vane、健康/完整版本/原登记及字节核验和镜像回退方案；实际指令把 `vane`、`migrate` 固定到本节同一生产 image ID。无需运行迁移、重建库、重新归档或播放重测。专用 `vane:capacity-window-d54ca3e` 是带测试入口的容量镜像，不用于正式部署。

本轮仅完成可审阅准备，`applied=false`，正式实例保持 `vane:capacity-7cd84c908c59`。原配置、挂载、媒体/节点授权、NAS Emby、非受管文件和网盘源文件保持；整理写开关与自动 unlink 不开放。容量、Missing 权限、自动清理和 NAS/长稳各按对应实测范围判断，不能从镜像交付通过推导验收。

## 整理 AI 命名首版的交付准备（2026-12-12）

生产源码固定为 `8d3686cab9bd9ea7be8d4b6f12618d0399a12a7b`，包含首版 `4e1a567` 和键盘修复，本地标签为 `vane:organizer-ai-8d3686c`，固定 image ID 为 `sha256:a31ca8352257914aa777ba2b60005e7cb30890a1039996ccb46f1e80685aab92`。构建使用该提交的 git archive，不包含未跟踪配置和文件，不启用 test-hooks；Linux arm64、UID 10001、完整版本、专用空库启动、配置重启接续、真实数据库备份还原及只读密钥校验通过，范围以[本轮记录](../validation/organizer-ai-naming-2026-12-12.md#固定镜像与部署边界)为准。新命名功能默认关闭，配置使用现有设置表；与运行实例同为 2026121201，不需要迁移、清库或重新归档。

实际替换使用上文同 schema 顺序：先只读核对健康、完整版本、在途请求、原媒体登记与字节、配置/媒体绑定/节点授权；将私密 override 中 `vane` 和 `migrate` 的两个 image 字段固定为本轮同一已验证 image ID，再执行 `docker compose up -d --no-deps --no-build --pull never vane`。只重建 Vane，之后复核原事实、健康与完整版本。整理写开关和自动 unlink 保持关闭，NAS Emby、PostgreSQL、Jellyfin、源文件和非受管产物保持。若候选启动或健康失败，恢复原两个 image 引用并只重建 Vane；业务副作用不能随镜像回退撤销。

首版准备批次只完成准备，`applied=false`，当时运行实例保持 `sha256:0cdcb09a023dbdeab7234393ec85735d3ecf13141c38841600967110bcf25f22`（`7cd84c9`）。用户随后指令执行本地替换，已按上述方案部署固定 `8d3686c` 镜像，`applied=true`；健康、完整版本、17 个原文件字节和 17 条媒体登记、配置/挂载及原媒体/节点授权核验通过，PostgreSQL/Jellyfin 容器保持，原镜像保留。精确结果见[本地部署记录](../validation/organizer-ai-naming-2026-12-12.md#本地部署与接口验收准备2026-12-12)。

用户选择暂不配置真实 AI，先完成部署收尾；设置仍为空、整理写开关关闭，未调用真实 AI 或执行网盘写入。真实接口外发须先明确配置及名称范围，保存 AI 配置不发送测试请求；选择单规则方案、生成预演与人工修改后仍须显式执行。模型兼容性/命名质量、真实授权样本归档、NAS Emby 纳入目录后的发现、Missing、自动清理和容量各自独立验收。

## 整理 AI 接口兼容修复的交付（2026-12-12）

本轮修复空字符串拒答误判，增加显式 JSON Object 输出模式、安全 HTTP 诊断及单次合成接口测试。生产源码为 `09b7069c6e718d50eededbf361ba9979551b82b5`，使用 git archive 构建固定 Linux arm64 镜像 `vane:organizer-ai-compat-09b7069`，image ID 为 `sha256:ef56777e92eae75a3e91c8f4f5ab69060112504248176aed3ac1bf9bdff47099`，不启用 test-hooks；完整版本、UID 10001、隔离两模式测试、加密配置重启和只读还原校验通过。源码、检查及实际镜像结果见[本轮记录](../validation/organizer-ai-compatibility-2026-12-12.md)。

与当前运行首版 `8d3686c` 同为 schema 2026121201，无迁移或清库。`naming_issues` 已改为安全对象；替换前须只读查询现有预演和执行快照，确认无旧非空字符串诊断，不能改写快照或 hash 制造兼容。核对原镜像、无在途工作、17 个媒体文件字节与媒体登记、配置/挂载/媒体绑定/节点授权后，仅将私密 override 的 `vane/migrate` 两个 image 字段固定为同一候选 image ID，并执行 `docker compose up -d --no-deps --no-build --pull never vane`。本会话已有同 schema 本地替换授权，满足检查后执行；其他实际环境仍须具名范围。

只重建 Vane，保留 PostgreSQL、Jellyfin、NAS Emby 和原镜像；健康或完整版本失败时恢复原两个 image 引用并只重建 Vane。之后复核原媒体登记/字节、身份、配置、绑定和授权，不改数据库状态或期限。AI 配置为空，真实 AI 不调用、真实网盘不写入，整理写开关和自动 unlink 继续关闭。交付成功不代表真实服务、真实改名归档、自动清理、目标容量或 NAS/长稳验收。

本轮已按上述授权范围执行，`applied=true`：仅两个 image 字段变化、仅重建 Vane；完整版本/健康/UID 10001 及替换前后 17 项比较通过，17 条媒体记录/17 个原文件字节、schema、环境/挂载/配置/媒体绑定/节点授权和其他服务身份保持，无在途工作。正式 AI 设置仍为空，新增端点的未认证及缺字段请求均在外发前拒绝；没有正式模型请求、网盘写入、刷新或播放重测。镜像仅保留本机，未推送或发布。
