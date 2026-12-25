# NAS 独立 PostgreSQL 演练

2026-12-15，基于 `83481ae` 的 Beta 4 开发版，macOS OrbStack，Linux ARM64 本地镜像 `vane:beta4-split-local`，独立 PostgreSQL 18 Alpine。测试用随机项目名、内部网络与临时卷，无宿主机业务端口。外部库用独立 PG 容器模拟，未访问真实 NAS、网盘或生产数据库。

- 默认部署只需设置初始化码。检查应用容器无 postgres、psql 和数据库维护口令挂载。首次设密成功，重复初始化被拒绝。重建后原密码和数据库记录保留。故意损坏迁移校验和后，迁移失败，应用没有启动。
- 外部部署用非超级用户的专用库所有者和已建登录角色。无关表、角色有 CREATE 权限、角色缺失三个用例在创建迁移历史之前被拒绝。受限身份可以更新业务表，不能改写迁移记录。重复迁移成功，未创建默认角色。停服执行 prepare-recovery 后写入保护生效。
- 首次两套空库的备份演练均因没有加密凭据而无法核对密钥。加入停用的模拟媒体服务器后，两种模式都通过 format 3 备份、临时库还原、清单和凭据解密核验。临时项目及测试卷已清理。
- 部署工具 101 项、Web 98 项回归通过。Rust 格式、Clippy、工作区默认测试通过。独立 PostgreSQL 部署按[安装说明](../deployment.md#单文件-compose)使用新项目和空库，无 Beta 3 原地升级。AMD64、真实 NAS、远程数据库 TLS 和真实媒体播放待测。

## 空库与断线复验

2026-12-15，在 `f81b496` 上增加迁移 2026121503 后，以 ARM64 镜像 `vane:beta4-pg-recovery` 在 OrbStack 上复验。PG 18 Alpine 由本机以 AMD64 仿真运行。Rust 格式、Clippy、工作区默认测试和 101 项部署回归通过。

- 两种模板都通过了首次设密后无账号、无媒体服务器的成套备份和隔离还原。指定错误密钥时只读验证失败。加入停用的模拟服务器后，两种模板再次备份、还原并验证真实密文。
- 两种模板都在关闭自动重启的情况下停止数据库，确认健康检查返回 503。数据库恢复后同一个 Vane 容器返回 200，拒绝在线 prepare-recovery，并能登录和写入模拟媒体配置。
- 外部库分别验证错误密码、端口不可达、缺建表权限、非专用库、运行角色权限过高及角色缺失。各项均返回对应分类提示，未输出测试口令和连接串。旧版 PG 的版本判断由单元测试覆盖。

## Beta 4 候选发布

2026-12-16（北京时间），[发布任务](https://github.com/JuneRat/vane/actions/runs/49591940606) 已将 `41c2533` 的 `0.5.0-beta.4` 候选镜像推送至 GHCR。远端清单确认包含 Linux AMD64 和 ARM64。[默认部署](../../deploy/nas/beta4/compose.yaml) 和[外部库部署](../../deploy/nas/beta4/compose.external.yaml) 的迁移与应用服务均固定为 `ghcr.io/junerat/vane@sha256:817f5839817e494d4e5ff60c43b20bcf1810e224be7b99f5a063c228538f4673`。部署归档及两份模板均通过 SHA-256 校验。

此前 [101fa1c](https://github.com/JuneRat/vane/actions/runs/49561436219) 的测试在同库重启时更换了密钥，另有恢复测试保留了已关闭的应用。[1a08e3c](https://github.com/JuneRat/vane/actions/runs/49585242176) 仍有两条启动路径遗漏测试密钥。统一测试环境并完整重启后，本机 PostgreSQL 18 复跑 11 项均通过。发布流水线通过双架构部署演练、真实 PostgreSQL 集成、受限角色、恢复和浏览器检查。未打版本标签，未切换现有实例，真实 NAS 验收仍待完成。

## NAS 候选 4692419

2026-12-17，[发布任务](https://github.com/JuneRat/vane/actions/runs/50021698529)通过双架构构建与恢复演练、PostgreSQL 集成和浏览器检查。此前 [4d0c258](https://github.com/JuneRat/vane/actions/runs/50017641292) 的测试触发器干扰同库其他用例。限定到单个文件并清理触发器后，本机 PostgreSQL 18 并发复跑 74 项全部通过。

`ghcr.io/junerat/vane@sha256:193b616fe90733f2ebee1b9b7f0ba0403de4bc921db9619ac79e12a572815760` 已匿名核对 linux/amd64 与 linux/arm64 清单。部署归档及两份 Compose 的 SHA-256 均通过。仍为 0.5.0-beta.4 候选，未打正式标签。真实 NAS 挂载、原子交换和客户端播放待验收。

## NAS 容器内迁移

2026-12-18，基于 `0e7dd93` 的新入口与源码模板，macOS ARM64、OrbStack、Docker Compose 5.5.0，使用本地 `vane:beta4-pg-recovery`（镜像 ID 前缀 `3416ea4e70aa`）替换入口脚本，临时项目运行 PostgreSQL 18。未构建发布镜像，未连接真实 NAS。

`deploy.tests.test_nas` 四项通过。默认项目仅 postgres 与 vane，外部库仅 vane，备份时才使用 pgtools。验证首次设密、保留卷重建、断线重连、备份与隔离还原。两个模板均检查运行用户无法读取维护口令和运行角色权限。手工破坏临时库迁移校验值后应用退出，外部库错误凭据、不可达、权限错误、非空目标与无效角色均阻止启动。测试项目已清理。

## NAS 候选 511237a

2026-12-18，[发布任务](https://github.com/JuneRat/vane/actions/runs/50273390268)通过 Linux AMD64 和 ARM64 构建、容器内迁移、受限账号与恢复演练、PostgreSQL 18 集成和浏览器检查。版本仍为 0.5.0-beta.4，未打版本标签。

匿名查询 `ghcr.io/junerat/vane@sha256:206eaebcaa1dbbd67ab915e73d54fb8cf9942e9ee1012f98ba5be0dad63170d5` 确认包含两个架构。两者均可匿名拉取，ARM64 离线运行 version 返回 0.5.0-beta.4 和提交 511237a。部署归档和两份模板通过 SHA-256 校验。模板与源码仅相差镜像引用。默认启动 postgres 和 vane，使用已有库时只启动 vane。真实 NAS 挂载与客户端播放待验收。

## Beta 5 预发布

2026-12-18，[v0.5.0-beta.5](https://github.com/JuneRat/vane/releases/tag/v0.5.0-beta.5) 对应提交 `2004fd0`。[发布任务](https://github.com/JuneRat/vane/actions/runs/50314937456)通过双架构构建与迁移恢复演练、PostgreSQL 18 集成、受限角色和浏览器测试。

匿名核对 GHCR 标签及清单，`ghcr.io/junerat/vane@sha256:92aa6a6aa29071f55caf371169508197db2a991cbbfa176cab488abe20047d99` 仅包含 `linux/amd64` 和 `linux/arm64`。两种镜像均按摘要拉取，在断网只读容器中运行 `version` 均返回 `0.5.0-beta.5` 和提交 `2004fd0`。部署归档和两份 Compose 通过 SHA-256 校验。真实 NAS 挂载与客户端播放仍待验收。

## Beta 7 预发布

2026-12-21，[v0.5.0-beta.7](https://github.com/JuneRat/vane/releases/tag/v0.5.0-beta.7) 对应提交 `06af459`。[发布任务](https://github.com/JuneRat/vane/actions/runs/50699645501)通过双架构构建与容器内迁移恢复演练、PostgreSQL 18 并发迁移与集成、受限角色和浏览器测试。

匿名核对 GHCR 标签及清单，`ghcr.io/junerat/vane@sha256:4d8674ab900714ac486a0e2eabd6e5ac7741ad66d5d8a37cc90ca0e4c561f0b0` 仅包含 `linux/amd64` 和 `linux/arm64`。两种镜像均按摘要匿名拉取，在断网只读容器中运行 `version` 均返回 `0.5.0-beta.7` 和提交 `06af4595670bdd68cbc29fcc60106bb984e51383`。部署归档和两份 Compose 通过 SHA-256 校验，与源码模板仅相差镜像引用。真实 NAS 挂载与客户端播放仍待验收。

## 安装与首次登录

2026-12-25，基于 `b47e43b` 后的开发工作区构建 `vane:p0-install-b47e43b`。在 macOS 上运行[隔离 Compose 测试](../../deploy/tests/test_nas.py)，使用 PostgreSQL 18 Alpine、临时目录和独立项目。外部数据库用独立容器模拟。未接触现有实例、真实网盘或 NAS 媒体服务器。

- 去掉数据库健康检查和启动顺序依赖，先启动 Vane，观察到退避后再启动改名为 `db-custom` 的数据库。应用容器 ID 保持不变，自动就绪。指定 `--pg-service db-custom` 后备份及隔离还原成功。
- 首次生成临时密码，改密前重建容器不再打印。单独提交临时密码、未登录请求业务接口及重复使用旧临时密码均返回 401。正式密码和数据库探针记录在重建后保留。
- 从临时状态和正式密码状态均可用环境变量恢复。替换后旧密码与旧会话失效，托管时在线改密返回 409，移除变量重建后仍可登录。无效密码和缺少配对密钥均阻止启动。
- 外部库错误口令在启用等待时仍返回 `PG_AUTH`。标准和外部库均验证空库、有模拟凭据时的备份还原。低版本拒绝由版本解析单元测试覆盖，未启动旧版 PostgreSQL。未验证真实 NAS 的目录权限和自定义端口取源。
- [双角色部署](../../deploy/tests/test_runtime_role.py)通过一次性迁移、受限角色登录、保留命名卷重建及还原验证。部署测试 107 项、浏览器测试 147 项通过。Rust 默认工作区测试通过，未单独运行标记为 `ignore` 的数据库集成测试。

## 事件调度与输出补偿

2026-12-25，以第一阶段提交 71e8043 后的开发工作区构建本地镜像 vane:p0-events-71e8043。测试使用临时 PostgreSQL 18、独立 Compose 项目、模拟网盘和本地临时输出。未升级现有实例，未向真实网盘发起请求。

- [数据库测试](../../crates/vane-db/tests/pg_integration.rs)覆盖空库、完整 2026122402 升级和迁移记录缺失时拒绝启动。开发中修改新增迁移后，早期草稿库触发校验保护，最终版本在新库验证。部署回归 107 项通过，包含独立库、模拟外部库、受限运行角色与成套备份还原。
- [事件采集](../../crates/vane-db/tests/pg_integration/event_observability.rs)核对 60、120 和 300 秒到期时间、截断与重新授权后缺口保留。[收件箱](../../crates/vane-server/tests/pg_admin/organizer_execution.rs)验证空闲时无定时检查、连续事件合并、稳定性确认被新事件打断、已排定工作与有限重试。
- [入库](../../crates/vane-server/tests/pg_admin/library.rs)验证锁忙、离线挂载、相邻目录不受影响、跨批次保留缺口、无范围不补扫及手动全量核对。保留受管文件保护、整理交接和维护暂停检查。服务端数据库集成按相关场景选测，未完成全部忽略项。实际请求频率和 NAS 挂载恢复仍待真实环境观察。
