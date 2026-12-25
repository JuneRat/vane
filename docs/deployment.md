# 部署与维护

已有项目先用 `docker compose config --services` 确认模式。NAS 单文件模板默认由应用在启动时自动迁移数据库；仓库根目录的高级加固模板提供独立 `migrate` 服务和双数据库角色分离，见[其他模板](#其他模板)。旧单容器和 0.4 的数据不能直接导入。

**从 v0.6.0 切换到源码开发版**  请先停写、核对未决操作并保留旧库和旧目录。另建专用空库和独立空输出目录，使用同一构建的服务与备份工具，重新扫码并同步，验证收录和播放后再切换。旧库、旧备份和缺少 UID 的 STRM 无法直接沿用。不要修改迁移记录或删除旧卷。下列发布镜像仍是 v0.6.0。

## 单文件 Compose

<!-- repository-install -->
[deploy/nas](../deploy/nas) 下的两份默认模板均使用 `ghcr.io/junerat/vane:v0.6.0` 双架构镜像，也可直接从 [GitHub Releases](https://github.com/JuneRat/vane/releases/tag/v0.6.0) 下载发布包。从源码自行构建时，在仓库根运行 `docker build -t vane:nas-local .` 并在 `.env` 设置 `VANE_IMAGE=vane:nas-local` 即可。旧版 Beta 5 三端口模板归档于 `deploy/nas/beta4/`。首次安装请使用新项目、空媒体目录和空库。
**版本提示**　下述临时密码、环境变量重置和启动等待适用于当前源码构建的镜像。仓库模板的默认标签仍是已发布的 v0.6.0。使用该版本时请配套使用发布包，按原流程从容器首次启动输出获取初始化码。旧镜像不支持 `VANE_ADMIN_PASSWORD`。

<!-- /repository-install -->

**新安装与升级**　新项目在 NAS 面板选定独立项目目录，粘贴[标准模板](../deploy/nas/compose.yaml)。三个相对路径分别保存应用数据与密钥（`./data`）、PostgreSQL 18 数据（`./postgres`）和媒体输出（`./media`）。可改用独立绝对路径，只修改挂载左侧。数据库须使用允许容器修改属主与权限的本地目录，容器内挂载点保持 `/var/lib/postgresql`。不支持修改属主时，使用命名卷，在数据库挂载左侧填 `pgdata` 并在文件末尾添加顶层 `volumes: {pgdata: {}}`。不要放宽整个共享目录权限。面板修改端口时保留容器端口，按实际入口更新访问地址。

已有开发实例升级前配对备份数据库和密钥，运行中复制数据库目录不能替代一致性备份。保留原项目名、数据库凭据、卷声明及挂载，只升级兼容镜像。直接用新模板替换旧 `pgdata` 会连到空库。重建后核对原登录、账号和同步目录，异常时先停写并核对挂载。首次安装可通过面板设置独立随机 `VANE_PG_PASSWORD`，不对外发布数据库端口。

1. 在 NAS 的新项目目录选择一份模板作为 `compose.yaml`。[默认模板](../deploy/nas/compose.yaml)自动启动独立的 PostgreSQL 18（数据库仅接入项目内部网络，不暴露宿主机端口），**零必填环境变量**。复用现有实例请按[外部库配置](#使用已有-postgresql)操作。`vane` 每次启动自动执行 `vane migrate` 检查并应用迁移，失败时不会开放业务端口。
2. 按需设置以下常用环境变量（全部可选）：
   - `PUID` / `PGID` / `UMASK`：默认 `1000` / `1000` / `022`，与 NAS 媒体目录属主对齐即可读写 `./media`。
   - `VANE_ADMIN_PASSWORD` 可选，通常留空。仅在需要指定或重置密码时使用，见[首次登录与密码恢复](#首次登录与密码恢复)。
   - `VANE_BIND_ADDR`：默认 `0.0.0.0`（仅用于可信局域网），可限定为私网网卡地址。
3. 运行 `docker compose up -d`。服务健康后访问 `http://NAS_IP:10032`，按[首次登录与密码恢复](#首次登录与密码恢复)完成设密。
4. 从首页[连接 115 并新建同步目录](guide.md#从空项目到第一部影片)。源码开发版可在创建表单中首次配置 NAS 地址，通过局域网 IPv4 访问时会预填地址。已有地址和取源权限在「设置 → NAS 地址」管理。也可填写同 Docker 网络服务名（如 `vane`）、内网主机名、Tailscale CGNAT 或 IPv6 ULA 地址。此项决定 STRM 解析地址，不改变 Docker 端口绑定。

### 首次登录与密码恢复

未指定管理密码且数据卷中没有 `admin.phc` 时，在 NAS 面板的容器启动输出或 `docker compose logs vane` 中查找「首次登录临时密码」。只在生成时输出一次，重启不会重新生成。限制容器日志的访问权限，勿分享未脱敏的启动输出。

在首次登录页同时填写临时密码和两次新密码。新密码须与临时密码不同，去掉首尾空白后至少 8 个字符，原始长度不超过 512 字节。保存后直接进入首页。平时可在「设置 → 安全与密码」改密。

找不到临时密码或忘记正式密码时，保留原有挂载和数据库，按以下步骤操作。

1. 在 NAS 面板为 Vane 服务设置 `VANE_ADMIN_PASSWORD`，或使用配套模板并在项目的受保护 `.env` 中设置此变量。自写 Compose 需将变量传入应用容器。不要提交含密码的文件。
2. 重建应用容器（默认服务名下执行 `docker compose up -d --force-recreate --no-deps vane`）。直接用指定的正式密码登录。容器重建后原浏览器会话失效。变量生效时网页改密关闭。
3. 登录成功后移除变量并再次重建应用容器，避免长期将密码保留在容器配置中。仍用最后指定的密码登录，网页改密恢复。空值等同未指定，非空但不合规的值会阻止启动并保留原密码。

已有正式密码的实例沿用原哈希。不要同时设置固定令牌和管理密码。旧版 `VANE_SETUP_CODE` 不再用于标准模板。保留旧卷升级前先按[停服备份](#停服备份)保存配对数据。

### 端口说明

默认仅需 **2 个端口**：

| 端口 | 用途 | 说明 |
| --- | --- | --- |
| 10032 | Web 管理和内部取源 | 管理访问限于可信网络。内部 /p/ 默认仅允许回环，请在 NAS 地址中添加媒体服务器直连 IP |
| `10033` | 播放代理入口 | Emby / Jellyfin 客户端直连地址，支持直放 302 与转码回源 |

- **多台媒体服务器且无域名反代**：每个额外服务器只需在控制台配置独立的「监听端口」（如 `10034`），并在 `compose.yaml` 的 `ports` 下追加对应映射（如 `- "10034:10034"`），或在 Linux 下使用 `network_mode: host`。`.strm` 内容保持与媒体服务器解耦，不混入服务器路径前缀。
- **单独隔离 `/p/` 端口（可选）**：如需将管理口与解析口彻底拆开，设置 `VANE_RESOLVER_LISTEN=0.0.0.0:20000`（自动启用 `:20000` 监听器）并在 `ports` 中映射 `20000:20000`；同格式的历史内部地址需维持可达或执行受管地址迁移。
- **修改宿主端口映射**：如使用 `30032:10032`，请在「设置 → NAS 地址」把 STRM 解析端口同步改为 `30032`，确认媒体服务器能访问后再入库。

### 使用已有 PostgreSQL

选择 [compose.external.yaml](../deploy/nas/compose.external.yaml) 并在空目录中命名为 `compose.yaml`。常驻服务只有 `vane`。数据库需从容器网络可达（注意容器内的 `localhost` 指向容器自身）。

在 PostgreSQL 15+（推荐 18）上创建一个**专用空库**和拥有该库权限的登录角色，只需配置 1 个必填环境变量：

| 项目环境变量 | 说明 |
| --- | --- |
| `VANE_DATABASE_URL` | 必填，例如 `postgres://vane:你的密码@192.168.1.50:5432/vane`（跨不可信网络请追加 `?sslmode=verify-full` 或 `require`） |
| `PUID` / `PGID` / `UMASK` | 可选，默认 `1000` / `1000` / `022` |
| `VANE_ADMIN_PASSWORD` | 可选，同默认模板的[首次登录与密码恢复](#首次登录与密码恢复) |

不再要求 Compose `secrets` 或预建双数据库角色，兼容 Synology Container Manager、飞牛、1Panel、Portainer、CasaOS 等各类 NAS 面板。外部模板的 `pgtools` 位于 `backup` profile，仅在备份或恢复时按需运行。若密码包含 `@`、`/`、`#` 等特殊字符，可在 URL 中百分号编码，或从 URL 中省略密码并通过 `PGPASSWORD` 单独传入。

需要双数据库角色最小权限隔离的进阶用户，可参考源码仓库根目录的 `docker-compose.yml`（或先以所有者身份运行一次 `VANE_PG_EXISTING_ROLE=<受限角色> vane migrate`，随后在业务容器设置 `VANE_SKIP_MIGRATE=1`）。

### 数据库启动排查

运行 `docker compose logs vane`。若模板单列迁移服务，另查 `docker compose logs migrate`。不要分享完整配置、口令或连接串。

| 提示 | 排查步骤 |
| --- | --- |
| `PG_CONNECTION`、`PG_CONFIG`、`PG_TLS` | 核对容器内主机名、端口、网络和 TLS 配置 |
| `PG_AUTH` | 核对相应服务的账号、密码及数据库访问规则 |
| `PG_VERSION`、`PG_DATABASE`、`PG_TARGET` | 确认 PostgreSQL 15 或更高版本，选用专用空库或该项目的现有库（已有其他业务表的非空库会被安全拒绝） |
| `PG_PERMISSION`、`PG_ROLE`、`PG_ROLE_MISSING` | 核对数据库角色在 `public` schema 的建表授权能力；双角色模式下核对预建受限角色要求 |
| `PG_HISTORY`、`PG_KEY` | 停止部署，核对版本和[成套备份](#停服备份)，保留现有卷和迁移历史 |

标准 NAS 启动时先连接数据库，暂时不可达则从 1 秒开始退避，最长间隔 30 秒。连接成功后才迁移，不自动重放失败的迁移。账号密码、权限、版本或迁移历史错误须按上表修正。手动执行 `vane migrate` 保留单次运行方式。

默认 NAS 模板和仓库根目录模板中的 PostgreSQL 健康检查设有 60 秒启动宽限期，稳定运行时每 30 秒检查一次，连续失败 3 次标记为不健康。已有部署要同步更新 Compose 模板后才会采用新周期。

运行中数据库中断时，`/healthz` 在两秒查询超时内返回 503。数据库可用后连接池自动重连。等待健康检查恢复为 200，再确认登录和业务读写。

### 持久化与权限

容器启动入口按 `PUID`/`PGID`/`UMASK` 自动调整 `./data` 目录属主后降权运行应用。仅当 `./media` 挂载为**完全空目录**时会自动初始化 `Movies` 与 `TV` 子目录；对于非空 `./media` 目录，启动入口**不会**强行修改其权限或改动既有内容。请在控制台创建同步目录时使用「输出目录自检」核对挂载写权限。

请妥善保留 `./data`（含 `master.key` 主密钥与 `admin.phc` 管理密码哈希）、`./media` 与 `./postgres`（旧项目可能是命名卷 `pgdata`），不要执行 `docker compose down -v`。默认部署的 `postgres` 仅挂接 `internal: true` 的 `backend` 内部网络，不对外暴露 5432 端口；如需自定义库密码可在 `.env` 中设置 `VANE_PG_PASSWORD`。

### NAS 地址设置

在「设置 → NAS 地址」保存媒体服务器可达的局域网私有 IPv4、Tailscale CGNAT、IPv6 ULA 或内网主机名/容器服务名与解析端口，默认 `10032`（若启用了独立 `:20000` 监听器则默认 `20000`）。未设时使用启动配置 `http://vane:10032`。提交带当前版本和已确认的受管视频数，冲突时先重载。新 STRM 使用新地址，最多保留 32 个历史别名。已有文件不会自动改写，可使用同页「受管 STRM 地址迁移」预览并异步批量改写，修改地址后须检查媒体服务器内部 Host 和可达性。

### 接入已有 Jellyfin

保留 Jellyfin 的网络和端口。将新项目的 `./media` 只读挂载到 Jellyfin 的 `/media/vane`，将实际使用的子目录加入对应媒体库。已有映射可复用。确保 Jellyfin 能访问设置页的解析地址（默认 `http://NAS_IP:10032`）。在 Vane「设置 → 媒体服务器」配置以下内容，`NAS_IP` 替换成实际地址。

| 项目 | 示例 |
| --- | --- |
| 上游地址 | Jellyfin 原入口，如 `http://NAS_IP:8096` |
| 监听端口 | `10033`（与默认播放端口相同） |
| 内部解析来源 | 在「设置 → NAS 地址」中添加各媒体服务器直连 IP。容器共用 NAT 出口时，允许该出口会同时放行后方所有设备 |
| 路径映射 | 媒体服务器 `/media/vane` 对应 Vane `/media` |
| 客户端播放入口 | `http://NAS_IP:10033` |

Emby 可与 Jellyfin 只读挂载同一目录。在「NAS 地址」分别添加两个取源地址。若共用播放端口，在控制台分别填写两个播放域名（不含协议和路径），用 Caddy 或 Nginx 指向同一 10033 端口。无域名时分配不同监听端口。公网反代只转发播放端口，保留原始 Host。不要公开管理口或 /p/。路径映射可留空。独立媒体监听端口随路由更新，Docker 端口映射和防火墙需另行配置。基础播放、管理、解析和指标监听地址变更须重启。后续按[首部影片](guide.md#从空项目到第一部影片)操作。

### 可选的收件箱整理写入

手动策略和固定收件箱共用此开关。升级手动整理和回收站功能前，请先停写并备份现有开发库和数据目录。源码仓库 `docs/database.md` 中的开发库升级条件不适用于 v0.6.0 旧库。

只需要预演时保持默认关闭即可。需要移动或改名时，先核对收件箱、归档目录和预演结果，再在控制台完成授权（无需修改环境变量或重启容器）：

1. 进入「整理」，检查已有自动归档规则；如果只想手动确认整理，请先保持各规则的「自动归档」关闭。
2. 进入「设置 → 安全与密码」，点击「开启全局整理写入」并二次确认。需要暂停时随时点击「关闭全局整理写入」即可即时生效。
3. 开启或重新开放全局写入后，检查每个自动收件箱的目标及入库去向，点击「核对存量并启用」。现有顶层项目保留原位，后续新增作品收到事件并连续两次检查稳定后才自动移动和改名。

## 其他模板

源码仓库根目录的 `docker-compose.yml` 提供面向开发与安全加固场景的源码模板，配套[环境变量示例](../.env.example)：使用独立的 `migrate` 初始化容器与 `vane_runtime` 受限运行角色分离、固定 `VANE_ADMIN_TOKEN` 令牌认证、`10033` 播放端口，以及默认仅绑定宿主机回环 `127.0.0.1:10032`（可通过 `VANE_ADMIN_BIND_ADDR` 显式放开至私网网卡）。配置优先级为命令行、`VANE_*` 环境、TOML、默认值。源码用 `docker compose up -d --build`，镜像包用 `docker compose pull` 和 `docker compose up -d --no-build`。独立迁移服务场景下的整理覆盖示例见[整理候选覆盖](examples/inbox-organizer-release.compose.yml)和[授权写入覆盖](examples/inbox-organizer-write-window.compose.yml)。

## 备份前提

下列命令针对 NAS 单文件模板，需 Python 3.9+、Docker Compose、[backup.py](../deploy/backup.py) 及 [backup_data.py](../deploy/backup_data.py)。在「设置 → 运维工具 → 运维与备份参考」可下载离线步骤，网页不会操作 Docker。使用其他模板时须按实际服务和身份调整，单独迁移模式升级也要同步更新 `migrate`。

format 3 要求原版本、精确迁移历史、同一快照的 `vane.dump` 与凭据审计引用、完整独立的静止 `data/` 及 `manifest.json`。禁止只复制密钥。保留日志、未决副本与空目录。拒绝软硬链接、特殊文件、超过 16384 项或 64 层的目录树。媒体单独快照。

首次启动时，core/all 自动在数据目录生成 32 字节的 `master.key`，后续启动和恢复必须使用与数据库配对的原文件。已绑定数据库缺少文件时，服务停止启动。备份脚本从完整快照读取该文件，清单固定为 `key_mode=file`，演练只读挂载快照。请限制备份访问权限，拿到整套备份的人也能读取其中的凭据。

源码开发版已移除 `VANE_MASTER_KEY`、TOML 的 `master_key`、启动参数 `--master-key` 和备份参数 `--key-mode`。旧环境密钥或口令实例请保留原版本、原配置和密钥材料，使用匹配的旧版工具恢复。没有自动转换流程。使用新版本重新部署时，另建空库和独立数据目录，重新授权。Web 管理密码仍单独保存哈希。

## 停服备份

备份工具按完整迁移版本集合校验数据库。升级到手动整理版之前，保留旧版的 `deploy/backup.py`、`deploy/backup_data.py` 和旧镜像，使用它们备份并演练旧库。升级后换用与新库配套的工具及镜像，再次备份和演练。回退需要旧版成套备份。

在项目目录确认当前项目名和配置，保留原 Compose、环境、应用镜像及数据库版本。停止其他写入者。保持 PostgreSQL 在线，停止应用，单独为媒体目录创建一致快照。备份目录须在挂载之外并限制访问。下列命令逐条执行，失败立即停止，每次使用全新快照目录。

```sh
umask 077
image=$(docker compose images -q vane)
docker compose stop vane
mkdir ./vane-data-snapshot
docker compose cp vane:/data/. ./vane-data-snapshot
```

默认部署使用独立的 `postgres` 服务。若自定义服务名为 `db-custom`，在下方 `create` 命令加 `--pg-service db-custom`，同时将应用连接地址中的数据库主机改为实际服务名。应用服务改名时也要替换示例中的 `vane`。外部库在下列 `create` 后加 `--external`，工具通过模板里的临时 pgtools 客户端连接原库，使用同一导出快照读取清单并执行 pg_dump。两种模式都用临时 PostgreSQL 18 演练。

```sh
bundle=$(python3 deploy/backup.py create ./backups --data-snapshot ./vane-data-snapshot)
python3 deploy/backup.py drill "$bundle" --image "$image"
```

私密保存 format 3 备份、媒体快照及镜像 ID。备份含主密钥和已有的管理密码哈希，不包含网盘源文件。首次成功启动后即可演练空库备份。出现 `master key check failed` 时停止恢复，核对数据库、数据卷和密钥来源，勿删除密钥或校验记录。仅备份时可用 `docker compose start vane` 重启原项目。

## 升级

仅限发布说明明确支持的版本。完成备份和演练后，将 `vane` 改为目标镜像摘要，保留项目名、环境、卷和 PostgreSQL 版本。执行 `docker compose config --quiet`、`docker compose pull vane`、`docker compose up -d --wait vane`。核对版本、登录、媒体目录。失败时保留现场，不要让旧应用连接已迁移的库。

## 隔离恢复

停服前可在「设置 → 运维工具 → 运维与备份参考 → 隔离恢复」下载离线步骤。默认库和外部库的还原命令只执行对应的一条。

使用可信的配套备份和原版本镜像，先运行上述 drill。实际恢复须新建独立项目、网络、空库和卷。保持原实例和新项目业务停服，核对数据库目标，尤其不能让外部模板指向原库。还原媒体副本和 `./data` 内容，保留文件权限和相对路径，确保与目标 `PUID`/`PGID` 匹配。不要将原库、原媒体挂载或原数据目录交给恢复副本。

默认部署只启动新项目的 postgres，待其健康后执行下列还原命令。外部模式跳过启动数据库，第一行改用 `docker compose run --rm --no-deps -T pgtools pg_restore --single-transaction --no-owner --no-acl < "$bundle/vane.dump"`。所有命令均在新项目目录执行，先将 `bundle` 设为备份包的绝对路径。

```sh
docker compose exec -T postgres pg_restore --single-transaction --no-owner --no-acl -U vane -d vane < "$bundle/vane.dump"
docker compose run --rm --no-deps vane migrate
docker compose run --rm --no-deps vane verify-restore
docker compose run --rm --no-deps vane prepare-recovery
```

确认维护暂停已启用后再启动隔离副本，核验原密码、绑定及真实文件。按[恢复顺序](#恢复顺序)决定何时重新开放后台调度。数据库回退无法撤销网盘操作。

## 恢复顺序

换盘、更换挂载身份或还原备份前，先停全部 core/all 并核对备份与原文件。执行上面的 `prepare-recovery` 后再启动服务（进入 `recovery` 保护模式）。日常仅需临时停启后台调度时，可在控制台「设置 → 运维工具 → 运维与备份参考 → 维护模式开关」在线切换暂停与继续（`maintenance` 模式，不改动本地目录 `(dev, ino)` 绑定、缺失宽限或子树核验）。

手工还原不会自动启用保护。启动前必须执行上面的 `prepare-recovery`（使用独占维护锁）。

1. 启动匹配版本 core。管理台首页显示备份恢复暂停保护，可只读巡检、取消旧任务、调整配置、重新授权、改密或签发/吊销 API 密钥，所有后台扫描、预热与清理保持暂停（普通 `resume` 无法跳过该保护）。
2. 核对网盘账号授权、媒体服务器连接与本地挂载目录（确认无错误卷或空挂载）。
3. 确认无误后在控制台点击「确认恢复后台调度」（固定令牌部署或签发 `admin` API 密钥后的密码模式部署也可用 `vane admin recovery admit`）。服务端会原子重新绑定本地目录 `(dev, ino)`、清空派生的缺失计数并重置未归档子树核验状态，随后恢复后台调度（返回 HTTP 204，不修改整理写开关）。

[管理命令](guide.md#管理-cli) · [恢复保护](features.md#恢复保护)

恢复后重启 all 或 core，核对全局来源、媒体服务器与播放路由。独立 proxy 命令及节点控制接口已下线。

## 发布与核对

向 GHCR 推送单架构镜像时，遇到临时网络错误、短暂的服务端故障、限流或 `unknown blob`，工作流会沿用本次运行中该架构的暂存标签，依次等待 1、2、4 秒，最多重试 3 次。鉴权拒绝、镜像身份或摘要错误直接终止发布。重试仅覆盖暂存镜像的推送。已有正式标签仅在清单与两份已测试镜像完全匹配时复用，禁止覆盖。

维护者通过仓库 Actions 的 Images 工作流在目标提交触发候选发布（`publish=true`）。核对两种架构、发布结果与 `image.json` 中的清单摘要。公开可拉取需从未登录 GHCR 的环境验证。候选不等同于版本标签。使用同一次运行的 `vane-deploy-*` 产物，保留整个目录及镜像。

```sh
sha256sum -c SHA256SUMS
tar -xzf vane-deploy.tar.gz
cd vane-deploy
```

核对 `RELEASE.json` 的版本、revision 和镜像摘要。部署后用 `docker compose exec vane vane version` 和 `docker compose ps -a` 检查。镜像包包含模板、运维脚本和离线手册，启动前仍需准备对应容器镜像。

若镜像标签创建后打包失败，使用同一提交、原先通过验证的两份镜像产物和空输出目录重跑发布作业。已有标签只读复核，linux/amd64 与 linux/arm64 各自摘要均匹配才继续生成部署包。平台错配、摘要不同或无法确认标签状态时停止。该流程不覆盖已有镜像标签，也不替换已存在的 GitHub Release 附件。
