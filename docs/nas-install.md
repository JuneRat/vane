# NAS 全新安装

使用离线部署包时，从包内 README 进入。包内模板位于 `deploy/nas/`，镜像摘要以包内 `RELEASE.json` 为准。

## 单文件 Compose

<!-- repository-install -->
Beta 4 候选版 `4692419` 全新部署。请使用新的 Compose 项目名、空媒体目录和空库，保留已有实例和卷。Beta 3 及更早的模板不适用。以下两份模板已固定[候选镜像摘要](validation/nas-postgres.md#nas-候选-4692419)，无需本地构建。自行构建时在仓库根目录运行 `docker build -t vane:nas-local .`，使用 [源码目录](../deploy/nas) 下对应的未固定摘要模板。

旧候选 `4692419` 有单独的 `migrate` 服务，成功退出后启动应用。源码模板与新版镜像配套使用，不能只替换旧模板的启动命令。

<!-- /repository-install -->

1. 在 NAS 的新项目目录选择一份模板作为 `compose.yaml`。[默认模板](../deploy/nas/beta4/compose.yaml) 自动启动独立的 PostgreSQL 18，数据库仅接入项目内部网络。复用现有实例请按[外部库配置](#使用已有-postgresql)操作。源码模板由 `vane` 在每次启动时检查并应用待执行的迁移。默认只有 `postgres` 和 `vane` 两个容器，已有数据库时只启动 `vane`。迁移失败时不会开放业务端口。
2. 在项目环境变量中设置 `VANE_SETUP_CODE`，用密码管理器生成至少 16 位随机字母数字串。默认绑定所有 IPv4 接口，仅用于可信局域网。可用 `VANE_BIND_ADDR` 限定私网网卡，限制 19798 和 19799 的访问来源。
3. 点击部署或运行 `docker compose up -d`。等服务健康后访问 `http://NAS_IP:19799`，首次输入初始化码并设置独立的管理密码（至少 12 个字符）。以后使用密码登录，重复提交初始化码无法重置密码。若启动失败先查看 vane 日志。不要反复初始化或删除卷。
4. 首次入库前打开「系统设置 → NAS 地址」。通过局域网 IP 访问时会预填地址，确认后保存。通过域名访问时手动填写 NAS 私有 IPv4。此项决定 STRM 解析地址，不改变 Docker 端口绑定。

部署前确认 NAS 的 19797、19798 和 19799 端口空闲。若 19798 已被占用，请先确认占用服务。如使用 `39798:19798`，请在「系统设置 → NAS 地址」把 STRM 解析端口同步改为 39798，确认媒体服务器能访问后再入库。已发布的 `ba808dd` 候选镜像固定使用 19798，没有此输入框。

### 使用已有 PostgreSQL

选择 [compose.external.yaml](../deploy/nas/beta4/compose.external.yaml) 并在空目录中命名为 `compose.yaml`。常驻服务只有 Vane。数据库需从容器网络可达，容器内的 localhost 指向容器自身。

源码外部库模板要求 Compose 支持从环境变量生成 `secrets` 并以仅 root 可读的权限挂载。若 NAS 面板不支持，请使用默认模板或支持该功能的 Docker Compose。

在 PostgreSQL 18 上准备专用空库和两个不同的登录角色。库所有者执行建表与授权，受限角色只运行应用。使用独立密码，角色名和库名建议使用小写字母、数字及下划线。运行角色不可拥有对象、继承其他角色或具备管理与建表权限。具体检查见[数据库身份](database.md#部署与数据库身份)。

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
| `PG_PERMISSION`、`PG_ROLE`、`PG_ROLE_MISSING` | 核对库所有者的建表授权能力及[受限角色要求](database.md#部署与数据库身份)，外部角色需提前建好 |
| `PG_HISTORY`、`PG_KEY` | 停止部署，核对版本和[成套备份](nas-maintenance.md)，保留现有卷和迁移历史 |

运行中数据库中断时，`/healthz` 在两秒查询超时内返回 503。数据库可用后连接池自动重连。等待健康检查恢复为 200，再确认登录和业务读写。

### 可选的收件箱整理写入

只需要预演时保留默认配置。需要移动或改名时，先核对收件箱、归档目录和预演结果，再按以下步骤授权。

1. 在 NAS 项目环境变量或 `.env` 中加入 `VANE_ORGANIZER_WRITE_ENABLED=true`，默认关闭。若模板没有引用该变量（例如 `ba808dd` 发布包），请在 `services.vane.environment` 下与 `TZ` 同级添加 `VANE_ORGANIZER_WRITE_ENABLED: "true"`。保留项目名和卷，运行 `docker compose up -d` 重建服务。
2. 进入「收件箱整理」，检查已有自动归档规则，再确认「开启全局整理写入」。已授权的自动规则可能开始移动和改名。只做手动整理时，保持各规则的自动归档关闭。

收件箱分别显示部署许可、全局写入和实际状态。恢复部署许可前先检查全局写入是否仍开启，避免自动规则恢复执行。要暂停写入，先关闭全局整理写入。撤销部署许可时移除上述配置并重建服务。

### NAS 地址设置

本地源码版在编辑期间检测到地址版本已变化时保留草稿并阻止覆盖，点击「放弃草稿并使用最新地址」后可按最新配置编辑。

管理员通过 `GET /api/v1/settings/nas` 读取 ip、resolver_port、version、当前 base、严格隔离状态 strict、播放监听端口 proxy_port 和受管视频数 managed_videos。PUT 提交 ip、resolver_port（1 到 65535，省略时沿用当前值，首次默认 19798）和所读 version（首次为 null），变更 IP 或端口且有受管视频时需额外确认并提交 confirmed_videos，数量或版本冲突返回 409。设置持久化到 application_settings，覆盖启动解析地址，通过路由快照更新同步和播放。未设置时沿用启动配置，单文件模板默认为容器内地址 `http://vane:19798`。跨网络部署务必先保存 NAS IP。

新生成的 STRM 使用 `http://所填IP:所填解析端口`。旧地址作为历史别名保留，最多 32 项。保存不会改写已有文件，也不会自动修改媒体服务器的隔离规则。换 IP 后请核对内部解析 Host 和历史文件的实际可达性。

首次扫描有记录后，首页可按对应媒体库查看刷新状态并进入已绑定服务器的播放自检。默认端口直连时可复制播放入口。使用域名或自定义播放映射时请核对实际客户端地址。入库记录无法证明客户端已播放。

### 接入已有 Jellyfin

保留 Jellyfin 的网络和端口。将新项目的 `./media` 只读挂载到 Jellyfin 的 `/media/vane`，将 Movies 和 TV 子目录加入对应媒体库。已有映射可复用。确保 Jellyfin 能访问设置页的解析地址（默认 `http://NAS_IP:19798`）。在 Vane「连接管理 → 媒体服务器」配置以下内容，NAS_IP 替换成实际地址。

| 项目 | 示例 |
| --- | --- |
| 上游地址 | Jellyfin 原入口，如 `http://NAS_IP:8097` |
| 监听端口 | `19797`（与 NAS 播放端口相同） |
| 内部解析 Host | NAS 的 IP，不含协议和端口，仅限单个媒体服务器使用该 Host |
| 路径映射 | 媒体服务器 `/media/vane` 对应 Vane `/media` |
| 客户端播放入口 | `http://NAS_IP:19797` |

测试连接后，进入「同步目录 → 新建同步目录」，选择网盘来源，在「浏览本地目录」中选择 `Movies` 或 `TV`，绑定 Jellyfin 后，从首页打开「检查目录与连接」并运行自检。确认挂载可读写，再扫描一个小目录。首播与转码分别按[首播记录](playback-diagnostics.md#首播记录)核验。不同服务器需要隔离时，按[多目标 STRM 输出](library-materialization.md#多目标-strm-输出)分别挂载授权目录。

### 持久化与权限

两份模板都使用 `nas` 命令。启动脚本只创建缺失的 Movies 和 TV 子目录，检查 UID 10001 可写，拒绝符号链接，再降权运行应用。保留 `data` 卷（主密钥和管理密码哈希）与 `./media` 挂载。

默认部署另外保留 `pgdata`、`init-password` 和 `runtime-password` 三个卷。维护口令和运行口令分别自动生成，Vane 服务仅挂载后者。外部模式由数据库管理员保管账号。不要使用 `down -v`。详见[备份与恢复](nas-maintenance.md)。

---

## 原有 deploy/fnos 模板

以下步骤只适用于目录中有 init.sh 的旧版部署包或源码模板。单文件安装到此结束。

适用于 Intel / AMD 64 位 Linux NAS、Docker Compose v2 及以上、已有桥接网络的 Emby 容器。安装包只启动 Vane、一次性建库服务和 PostgreSQL 18。旧实例的配置、账号、密钥、数据库和媒体文件不导入。

## 旧模板初始化一次

选择空的专用目录，解压后进入 `deploy/fnos`。确认局域网地址固定，8097 和 19799 空闲，管理端口只允许可信设备访问。不要设置外部 `COMPOSE_PROJECT_NAME` 或用 `-p` 覆盖项目名。将示例 IP 换成 NAS 的私有 IPv4 地址。

```sh
sudo sh init.sh 192.168.1.10
sudo docker compose config --quiet
```

脚本生成独立的项目名、数据库双账号口令和管理令牌，保存在权限 0600 的 `.env`。另建 UID 10001 可写的 `media/Movies` 和 `media/TV`。遇到已有 `.env` 或 `media` 会停止。保留脚本输出的网络名。不要把完整配置或令牌发到聊天和日志里。

## 旧模板启动

按交付形式选择一行，在同一目录执行。

| 交付形式 | 命令 |
| --- | --- |
| 本地镜像包，根目录有 images.tar | `sudo docker load -i ../../images.tar && sudo docker compose up -d --no-build --pull never` |
| 仓库发布的镜像包 | `sudo docker compose pull && sudo docker compose up -d --no-build` |
| 完整源码 | `sudo docker compose up -d --build` |

用 `sudo docker compose ps -a` 检查。首次启动会创建项目专属的 pgdata 和 vane-data 卷。postgres 健康后，migrate 在空库创建当前表结构和受限账号，退出码应为 0，随后 vane 启动。用 `sudo docker compose exec vane vane healthcheck` 检查服务。失败时先检查端口、磁盘和目录权限，保留现场。

## 接入现有 Emby

1. 在 Emby 自己的 Compose 中保留原有网络和挂载，追加下面的网络及只读挂载。替换示例路径和网络名，网络名也可以用 `sudo grep '^COMPOSE_PROJECT_NAME=' .env` 查到项目名后追加 `_edge`。按原有部署方式应用 Emby 配置。仅加入 edge 网络，数据库和解析端口无需映射到宿主机。

```yaml
services:
  emby:
    volumes:
      - /实际安装路径/deploy/fnos/media:/media/vane:ro
    networks:
      - default
      - vane_edge
networks:
  vane_edge:
    external: true
    name: vane-示例项目编号_edge
```

2. 将 `/media/vane/Movies` 或 `/media/vane/TV` 加入对应 Emby 媒体库。Emby 必须能解析 STRM 里的 `http://vane:19798`。若 Emby 使用 host 网络，先单独规划解析地址与访问控制，以上桥接配置不适用。
3. 在可信局域网访问 `http://NAS_IP:19799`，使用本机 .env 内的 VANE_ADMIN_TOKEN 登录。在「连接管理 → 驱动配置」填写 115 App ID，扫码添加账号。在「连接管理 → 媒体服务器」添加上游，如 `http://emby:8096`，测试连接并读取媒体库。
4. 选一个小目录创建同步任务，输出到 `/media/Movies`，路径映射为 Vane 的 `/media` 对应 Emby 的 `/media/vane`。先手动入库，核对文件和媒体库发现，再从客户端经 `http://NAS_IP:8097` 检查直放和转码回源。初期保持整理写入和自动清理关闭。

日常重启用 `sudo docker compose restart`，无需重新初始化。保管好 .env、两个命名卷与 media 目录。停用时先停止 Vane，注意 Emby 依赖共享网络。不要使用 `down -v`，它会删除数据库和密钥卷。
