# 部署与维护

已有项目先用 `docker compose config --services` 确认模式。NAS 单文件模板由应用启动迁移。仓库根目录和飞牛模板有独立的 `migrate` 服务，见[其他模板](#其他模板)。旧单容器和 0.4 的数据不能直接导入。

## 单文件 Compose

<!-- repository-install -->
下方两份模板均固定到 [Beta 5 双架构镜像摘要](validation/nas-postgres.md#beta-5-预发布)，也可从 [GitHub 预发布页](https://github.com/JuneRat/vane/releases/tag/v0.5.0-beta.5) 下载。首次安装请使用新项目、空媒体目录和空库。自行构建时在仓库根运行 `docker build -t vane:nas-local .`，使用 [deploy/nas](../deploy/nas) 下的源码模板。
<!-- /repository-install -->

1. 在 NAS 的新项目目录选择一份模板作为 `compose.yaml`。[默认模板](../deploy/nas/beta4/compose.yaml) 自动启动独立的 PostgreSQL 18，数据库仅接入项目内部网络。复用现有实例请按[外部库配置](#使用已有-postgresql)操作。`vane` 在每次启动时检查并应用待执行的迁移。默认只有 `postgres` 和 `vane` 两个容器，已有数据库时只启动 `vane`。迁移失败时不会开放业务端口。
2. 在项目环境变量中设置 `VANE_SETUP_CODE`，用密码管理器生成至少 16 位随机字母数字串。默认绑定所有 IPv4 接口，仅用于可信局域网。可用 `VANE_BIND_ADDR` 限定私网网卡，限制 19798 和 19799 的访问来源。
3. 点击部署或运行 `docker compose up -d`。等服务健康后访问 `http://NAS_IP:19799`，首次输入初始化码并设置独立的管理密码（至少 12 个字符）。以后使用密码登录，重复提交初始化码无法重置密码。若启动失败先查看 vane 日志。不要反复初始化或删除卷。
4. 首次入库前打开「系统设置 → NAS 地址」。通过局域网 IP 访问时会预填地址，确认后保存。通过域名访问时手动填写 NAS 私有 IPv4。此项决定 STRM 解析地址，不改变 Docker 端口绑定。

部署前确认 NAS 的 19797、19798 和 19799 端口空闲。若 19798 已被占用，请先确认占用服务。如使用 `39798:19798`，请在「系统设置 → NAS 地址」把 STRM 解析端口同步改为 39798，确认媒体服务器能访问后再入库。

### 使用已有 PostgreSQL

选择 [compose.external.yaml](../deploy/nas/beta4/compose.external.yaml) 并在空目录中命名为 `compose.yaml`。常驻服务只有 Vane。数据库需从容器网络可达，容器内的 localhost 指向容器自身。

外部库模板要求 Compose 支持从环境变量生成 `secrets` 并以仅 root 可读的权限挂载。若 NAS 面板不支持，请使用默认模板或支持该功能的 Docker Compose。

在 PostgreSQL 18 上准备专用空库和两个不同的登录角色。库所有者执行建表与授权，受限角色只运行应用。使用独立密码，角色名和库名建议使用小写字母、数字及下划线。运行角色不可拥有对象、继承其他角色或具备管理与建表权限。

| 项目环境变量 | 设置 |
| --- | --- |
| `VANE_PG_HOST`、`VANE_PG_PORT` | 数据库主机名或 IP，端口默认 5432 |
| `VANE_PG_DB` | Vane 专用数据库名 |
| `VANE_PG_USER`、`VANE_PG_PASSWORD` | 库所有者及密码，仅迁移与离线备份使用 |
| `VANE_PG_RUNTIME_USER`、`VANE_PG_RUNTIME_PASSWORD` | 已创建的受限运行角色及密码 |
| `VANE_PG_SSLMODE` | 默认 `prefer`，允许回退到明文连接。跨不可信网络须先配置并验证 TLS |
| `VANE_SETUP_CODE` | 同默认模板的首次设密流程 |

密码单独传递，不要拼进地址。保管好项目环境变量，勿分享完整 Compose 渲染结果。部署前运行 `docker compose config --quiet`。外部模板的 `pgtools` 仅在备份或恢复时作为客户端按需运行。

### 数据库启动排查

运行 `docker compose logs vane`。若模板单列迁移服务，另查 `docker compose logs migrate`。不要分享完整配置、口令或连接串。

| 提示 | 排查步骤 |
| --- | --- |
| `PG_CONNECTION`、`PG_CONFIG`、`PG_TLS` | 核对容器内主机名、端口、网络和 TLS 配置 |
| `PG_AUTH` | 核对相应服务的账号、密码及数据库访问规则 |
| `PG_VERSION`、`PG_DATABASE`、`PG_TARGET` | 确认 PostgreSQL 18 支持 uuidv7()，选用专用空库或该项目的现有库 |
| `PG_PERMISSION`、`PG_ROLE`、`PG_ROLE_MISSING` | 核对库所有者的建表授权能力及受限角色要求，外部角色需提前建好 |
| `PG_HISTORY`、`PG_KEY` | 停止部署，核对版本和[成套备份](#停服备份)，保留现有卷和迁移历史 |

运行中数据库中断时，`/healthz` 在两秒查询超时内返回 503。数据库可用后连接池自动重连。等待健康检查恢复为 200，再确认登录和业务读写。

### 持久化与权限

`nas-start` 先运行迁移，成功后以 UID 10001 运行应用。媒体目录只补建缺失的 Movies 和 TV，拒绝符号链接，检查写权限。保留 `./media` 和 `data` 卷，后者含主密钥与管理密码哈希。

默认部署另有 `pgdata`、`init-password` 和 `runtime-password`。维护口令卷只读挂载，运行口令由迁移阶段配置，常驻进程只能读取运行口令。外部模式由数据库管理员保管两套口令。限制 Docker 管理权限，不要使用 `down -v`。

### NAS 地址设置

在「系统设置 → NAS 地址」保存私有 IPv4 和解析端口，默认 19798。未设时使用启动配置 `http://vane:19798`。提交带当前版本和已确认的受管视频数，冲突时先重载。新 STRM 使用新地址，最多保留 32 个历史别名。已有文件和媒体服务器隔离规则不会自动改写，地址改变后须检查内部 Host 和可达性。

### 接入已有 Jellyfin

保留 Jellyfin 的网络和端口。将新项目的 `./media` 只读挂载到 Jellyfin 的 `/media/vane`，将 Movies 和 TV 子目录加入对应媒体库。已有映射可复用。确保 Jellyfin 能访问设置页的解析地址（默认 `http://NAS_IP:19798`）。在 Vane「连接管理 → 媒体服务器」配置以下内容，NAS_IP 替换成实际地址。

| 项目 | 示例 |
| --- | --- |
| 上游地址 | Jellyfin 原入口，如 `http://NAS_IP:8097` |
| 监听端口 | `19797`（与 NAS 播放端口相同） |
| 内部解析 Host | NAS 的 IP，不含协议和端口，仅限单个媒体服务器使用该 Host |
| 路径映射 | 媒体服务器 `/media/vane` 对应 Vane `/media` |
| 客户端播放入口 | `http://NAS_IP:19797` |

其他媒体实例同样须能读到对应文件。独立媒体监听端口随路由更新，Docker 端口映射和防火墙需另行配置。基础播放、管理、解析和指标监听地址变更须重启。后续按[首部影片](guide.md#从空项目到第一部影片)操作。

### 可选的收件箱整理写入

只需要预演时保留默认配置。需要移动或改名时，先核对收件箱、归档目录和预演结果，再按以下步骤授权。

1. 在 NAS 项目环境变量或 `.env` 中加入 `VANE_ORGANIZER_WRITE_ENABLED=true`，默认关闭。保留项目名和卷，运行 `docker compose up -d` 重建服务。
2. 进入「整理归档」，检查已有自动归档规则，再确认「开启全局整理写入」。已授权的自动规则可能开始移动和改名。只做手动整理时，保持各规则的自动归档关闭。

收件箱分别显示部署许可、全局写入和实际状态。恢复部署许可前先检查全局写入是否仍开启，避免自动规则恢复执行。要暂停写入，先关闭全局整理写入。撤销部署许可时移除上述配置并重建服务。

## 其他模板

根目录 [docker-compose.yml](../docker-compose.yml) 使用[环境变量示例](../.env.example)，替换数据库双口令、管理令牌、媒体根与解析地址。配置优先级为命令行、`VANE_*` 环境、TOML、默认值。先核对现有 Compose 覆盖文件，确保 `migrate` 与 `vane` 使用同一镜像，PG 健康且迁移退出 0 后再启动应用。源码用 `docker compose up -d --build`，镜像包用 `docker compose pull` 和 `docker compose up -d --no-build`。仅使用独立迁移服务的配置可参考[整理候选覆盖](examples/inbox-organizer-release.compose.yml)和[授权写入覆盖](examples/inbox-organizer-write-window.compose.yml)。

[飞牛模板](../deploy/fnos/compose.yaml)适用于已有桥接 Emby 的独立新项目。进入 `deploy/fnos` 后，用实际私网地址执行 `sudo sh init.sh 192.168.1.10` 和 `sudo docker compose config --quiet`。保留脚本生成的项目名、私有 `.env` 和 `media`，不要用 `-p` 覆盖。按上面的交付形式启动。只将 Emby 加入脚本输出的 edge 网络，追加 `/实际安装路径/deploy/fnos/media:/media/vane:ro`。核对 `http://vane:19798` 可达、映射 `/media/vane → /media`。这两类模板使用管理令牌登录，默认播放端口 8097。

## 备份前提

下列命令针对 NAS 单文件模板和默认文件密钥，需 Python 3.9+、Docker Compose、[backup.py](../deploy/backup.py) 及 [backup_data.py](../deploy/backup_data.py)。系统设置可下载离线步骤，网页不会操作 Docker。使用其他模板时须按实际服务和身份调整，单独迁移模式升级也要同步更新 `migrate`。

format 3 要求原版本、精确迁移历史、同一快照的 `vane.dump` 与凭据审计引用、完整独立的静止 `data/` 及 `manifest.json`。禁止只复制密钥。保留日志、未决副本与空目录。拒绝软硬链接、特殊文件、超过 16384 项或 64 层的目录树。媒体单独快照。

`file` 保存快照中的 32 字节 `master.key`，`passphrase` 保存 16 字节 `master.salt`，原口令单独保管，`env` 的原 `hex:` / `base64:` 主密钥也单独保管。drill 使用原 `VANE_MASTER_KEY` 环境值或终端隐式输入口令，清单不保存环境密钥或口令。密钥模式由操作者明确指定，不能从停写快照推断在线配置。

## 停服备份

在项目目录确认当前项目名和配置，保留原 Compose、环境、应用镜像及数据库版本。停止其他写入者。保持 PostgreSQL 在线，停止应用，单独为媒体目录创建一致快照。备份目录须在挂载之外并限制访问。下列命令逐条执行，失败立即停止，每次使用全新快照目录。

```sh
umask 077
image=$(docker compose images -q vane)
docker compose stop vane
mkdir ./vane-data-snapshot
docker compose cp vane:/data/. ./vane-data-snapshot
```

默认部署使用独立的 postgres 服务。外部库在下列 `create` 后加 `--external`，工具通过模板里的临时 pgtools 客户端连接原库，使用同一导出快照读取清单并执行 pg_dump。两种模式都用临时 PostgreSQL 18 演练。

```sh
bundle=$(python3 deploy/backup.py create ./backups --data-snapshot ./vane-data-snapshot --key-mode file)
python3 deploy/backup.py drill "$bundle" --image "$image"
```

私密保存 format 3 备份、媒体快照及镜像 ID。备份含主密钥和已有的管理密码哈希，不包含网盘源文件。首次成功启动后即可演练空库备份。出现 `master key check failed` 时停止恢复，核对数据库、数据卷和密钥来源，勿删除密钥或校验记录。仅备份时可用 `docker compose start vane` 重启原项目。

## 升级

仅限发布说明明确支持的版本。完成备份和演练后，将 `vane` 改为目标镜像摘要，保留项目名、环境、卷和 PostgreSQL 版本。执行 `docker compose config --quiet`、`docker compose pull vane`、`docker compose up -d --wait vane`。核对版本、登录、媒体目录。失败时保留现场，不要让旧应用连接已迁移的库。

## 隔离恢复

停服前可在「系统设置 → 运维与备份参考 → 隔离恢复」下载离线步骤。默认库和外部库的还原命令只执行对应的一条。

使用可信的配套备份和原版本镜像，先运行上述 drill。实际恢复须新建独立项目、网络、空库和卷。保持原实例和新项目业务停服，核对数据库目标，尤其不能让外部模板指向原库。还原媒体副本和数据卷内容，保留文件权限和相对路径，确保 UID 10001 能访问。不要将原库、原媒体挂载或原数据卷交给恢复副本。

默认部署只启动新项目的 postgres，待其健康后执行下列还原命令。外部模式跳过启动数据库，第一行改用 `docker compose run --rm --no-deps -T pgtools pg_restore --single-transaction --no-owner --no-acl < "$bundle/vane.dump"`。所有命令均在新项目目录执行，先将 `bundle` 设为备份包的绝对路径。

按[恢复顺序](#恢复顺序)为本次还原预先生成并保存一个全新的非零 UUID，将其赋给当前终端的 `RESTORE_ID`。即使备份中已有恢复保护，也需要新 ID。若最后一步回执丢失，只用同一个 ID 重试最后一步。

```sh
docker compose exec -T postgres pg_restore --single-transaction --no-owner --no-acl -U vane -d vane < "$bundle/vane.dump"
docker compose run --rm --no-deps vane nas-migrate
docker compose run --rm --no-deps vane verify-restore
docker compose run --rm --no-deps vane prepare-recovery --restore-id "${RESTORE_ID:?请先设置并保存本次还原的 UUID}"
```

核对返回的恢复代次与保存的 UUID 一致，确认保护已启用后再启动隔离副本，核验原密码、绑定及真实文件。按[恢复顺序](#恢复顺序)决定何时重新开放写入。数据库回退无法撤销网盘操作。

## 恢复顺序

首次升级至迁移 `2026121901` 且已有同步任务，或确认需要更换挂载身份时，先停全部 core/all、核对备份和原文件。完成迁移后用新的恢复 UUID 执行上面的 `prepare-recovery`，再按下列步骤操作。旧任务不会自动认领目录。核对 `root_changes` 中的路径、原身份和本次观察的设备号与 inode，确认没有错误卷、目录别名或待恢复的原挂载。确认开放会同时登记这些目录、重置缺失计数和子树复核进度。单纯掉线应先恢复原挂载，无需接受新的身份。

手工还原不会自动启用保护。启动前必须执行上面的 `prepare-recovery`。它使用独占维护锁。只有当前保护代次的同一 ID 可以安全重试。历史授权、旧代次与 drill 都不能替代此次准备。

1. 启动匹配版本 core。管理台首页显示恢复保护，可查看、取消、重置和核验旧工作。取消同步/入库、拒绝旧删除审批、整理只读核验与显式处置仍可使用，重新授权和任务/媒体配置修正仍保留当前鉴权、会话与 CSRF 要求。
2. 通过管理台“核验恢复状态”。固定管理令牌部署也可用 `vane admin --timeout-secs 120 recovery review` 获取阻断项与证据摘要。逐项处理后重新核验，本地未决文件意向、无法解释的网盘布局或凭据恢复日志继续阻断，不通过直接修改数据库状态绕过。
3. 管理员确认当前状态后使用“确认开放后台写入”，固定管理令牌部署也可用 `vane admin --timeout-secs 120 recovery admit <epoch> <evidence_hash>`。服务端重新执行核验、比较摘要，再原子保存准入与审计。成功返回 HTTP 204，不会修改整理写开关或重放已取消的旧工作。

[核验命令](guide.md#管理-cli) · [未决写入处置](features.md#恢复保护)

数据库恢复后若路由修订低于旧 proxy，节点会拒绝该快照，持续失配超过 90 秒后健康检查返回 503。先确认 core 的数据库、密钥和绑定正确，再逐个摘流、重启受影响的 proxy。核对新快照、路由及 `/healthz` 后再恢复流量。

## 发布与核对

维护者通过仓库 Actions 的 Images 工作流在目标提交触发候选发布（`publish=true`）。核对两种架构、发布结果与 `image.json` 中的清单摘要。公开可拉取需从未登录 GHCR 的环境验证。候选不等同于版本标签。使用同一次运行的 `vane-deploy-*` 产物，保留整个目录及镜像。

```sh
sha256sum -c SHA256SUMS
tar -xzf vane-deploy.tar.gz
cd vane-deploy
```

核对 `RELEASE.json` 的版本、revision 和镜像摘要。部署后用 `docker compose exec vane vane version` 和 `docker compose ps -a` 检查。镜像包包含模板、运维脚本和离线手册，启动前仍需准备对应容器镜像。

若镜像标签创建后打包失败，使用同一提交、原先通过验证的两份镜像产物和空输出目录重跑发布作业。已有标签只读复核，linux/amd64 与 linux/arm64 各自摘要均匹配才继续生成部署包。平台错配、摘要不同或无法确认标签状态时停止。该流程不覆盖已有镜像标签，也不替换已存在的 GitHub Release 附件。
