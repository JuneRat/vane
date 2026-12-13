# 飞牛 Intel NAS + 全新 Emby 部署

> 本文安装与升级步骤适用于 0.4 系列。当前开发版使用[独立数据库基线](database.md)，不支持在 0.4 库上原地升级。开发实例的[本地切换记录](validation/current-architecture-migration-2026-12-12.md)仅适用于该次交付。

本方案目标为 `linux/amd64`，Emby 使用仓库已实测的 `4.9.5.0`。优先使用 [预构建镜像安装包](deploy-images.md#2-飞牛-intel-nas-全新部署)，无需在 NAS 编译；本页第 1–2 节保留源码构建路径，第 3–5 节的服务配置两者通用。尚未在你的 NAS 上启动服务，验证边界见 [候选验收](history/acceptance/acceptance-0.4-candidate.md)。

## 1. 准备

- 在飞牛中启用 Docker 和 SSH。SSH 登录后执行 `sudo docker compose version`，确认 Compose 可用。
- 准备 NAS 的固定局域网 IPv4 地址，以及已审核通过的 **115 OpenAPI App ID**。可以沿用之前的 App ID；无需 AppSecret。默认联合扫码获取两份独立凭据，旧分步授权入口仍保留；真实手机串联仍待验收。
- 在存储空间中新建专用目录，把完整源码包上传并解压。保留 `Dockerfile`、`crates/`、`web/`、`deploy/` 等目录结构。实际路径以飞牛文件管理器显示的路径为准。
- NAS 需要能访问镜像仓库、Rust 和 npm 依赖源。首次构建会下载依赖并编译程序；这里提供的是源码部署包。

源码结构：

```text
vane-fnos/
├── Dockerfile
├── Cargo.toml
├── crates/
├── web/
├── docs/deploy-fnos.md
└── deploy/fnos/
    ├── compose.yaml
    ├── init.sh
    ├── .env.example
    ├── .env                 # 初始化后生成，包含新凭据
    └── media/               # 初始化后生成，Vane 专用输出目录
        ├── Movies/
        └── TV/
```

## 2. 初始化并启动

SSH 登录 NAS，进入解压目录下的 `deploy/fnos`。下面第一行路径换成你的实际路径；后续命令均在该目录执行。

```sh
cd /你的实际路径/vane-fnos/deploy/fnos
sudo sh ./init.sh
sudo docker compose config --quiet
sudo docker compose up -d --build
sudo docker compose ps
```

初始化只询问 NAS IP，生成独立的数据库维护密码、运行密码和管理员令牌，并建立新的媒体目录。它只接受全新目录：已有 `.env` 或 `media` 时会停止，保留原数据。Vane 以 UID `10001` 写入媒体目录；初始化将新目录设为该用户所有、权限 `0755`。Emby 以只读方式共享同一目录，读取 Vane 写入的 `.strm`、NFO、字幕和图片。

`VANE_PG_PASSWORD` 只交给 PostgreSQL 和一次性迁移服务；Vane 常驻服务使用 `vane_runtime` 与独立 `VANE_PG_RUNTIME_PASSWORD`。两份密码均通过原值环境字段传递，不拼入 URI；手工密码含 `$`、`#` 或空格时在 `.env` 用单引号保护。初始化密码和运行密码必须不同。旧部署按第 6 节新增运行密码后迁移，保留旧密码、数据卷与主密钥，不重新运行 init.sh。

启动后先在管理台「核心配置 → 全局设置」填写并保存 115 App ID，再添加网盘账号；App ID 不通过初始化参数、环境变量或 TOML 提供。

启动成功后，应看到三个服务运行，其中 `postgres`、`vane` 健康检查通过；`docker compose ps -a` 另显示 `migrate` 成功退出（0）。迁移失败会阻止 Vane 启动。构建失败先查看具体下载或编译错误；运行失败可执行：

```sh
sudo docker compose logs --tail=100 vane migrate postgres emby
```

此处管理员令牌是 NAS 初始化时新生成的值。在 NAS 终端查看后用于面板登录：

```sh
sudo sed -n 's/^VANE_ADMIN_TOKEN=//p' .env
```

| 用途 | 浏览器 / 客户端地址 |
| --- | --- |
| Vane 管理面板 | `http://NAS_IP:19799` |
| Emby 首次设置和管理 | `http://NAS_IP:8096` |
| 日常播放入口 | `http://NAS_IP:8097` |

`NAS_IP` 替换为刚才填写的地址。此配置将以上端口绑定到该局域网地址。PostgreSQL 和内部解析端口 `19798` 只供容器网络访问。`19799` 用于管理，不应直接暴露到公网。

## 3. 设置全新 Emby

1. 打开 `http://NAS_IP:8096` 完成向导，创建 Emby 管理员。
2. 添加电影库，目录填写 **`/media/Movies`**；需要剧集时添加电视剧库，目录填写 **`/media/TV`**。
3. 共享媒体目录由 Vane 管理，Emby 中关闭向媒体文件夹写入 NFO、图片等选项；Emby 自己的配置和缓存保存在独立的 `/config` 卷。
4. 在 Emby 管理后台的 API Key 页面创建给 Vane 使用的密钥，留作下一步填写。

本配置用于先跑通入库和直链播放；未映射 Intel 核显设备。需要硬件转码时，再根据 NAS 的 `/dev/dri`、设备组权限与 Emby 授权情况配置。

## 4. 设置 Vane

打开 `http://NAS_IP:19799`，用 `.env` 中的 `VANE_ADMIN_TOKEN` 登录。

**网盘账号**：添加 115 账号，按默认联合授权向导扫码，核对 OpenAPI 和事件同步两项状态。部分完成时按页面提示重试；需要分步授权时使用旧入口，两个入口必须使用同一 115 账号。详见 [一次扫码双凭据](open115-single-scan-auth.md)。

**媒体服务器**：添加 Emby，并填写：

| 字段 | 值 |
| --- | --- |
| 服务类型 | `EMBY` |
| 上游地址 | `http://emby:8096` |
| API Key | 上一步生成的 Emby 密钥 |
| 路由 Host | 留空 |
| 监听端口 | 填写 `8097`（路由 Host 留空时必须显式填写） |
| 内部解析 Host / 来源 CIDR | 留空，使用此单实例部署的默认共享模式 |
| 路径映射 · 容器路径 | `/media` |
| 路径映射 · Vane 路径 | `/media` |

保存后点击“测试连接”和“读取媒体库”。容器间地址按表填写；`localhost` 指向各自容器，不能用于访问另一个服务。Compose 已固定 `VANE_INTERNAL_BASE=http://vane:19798`，生成的 `.strm` 由 Emby 在同一网络内解析。

**同步任务**：创建电影任务，用目录选择器选择 115 上的电影目录，本地目录填写 `/media/Movies`。保存后，在“媒体库绑定”中选择刚添加的 Emby 及其电影库并保存。电视剧另建任务，使用 `/media/TV` 和对应电视剧库。

**首次入库**：任务页点击“手动扫描目录”，先选一个体积小的测试子目录。`/` 在这里明确代表该任务配置的远端根目录；确认范围后再执行。等入库完成及 Emby 刷库后，检查是否能看到影片。

之后自动同步依靠事件；需要补充近期新增时可配置时间增量。**全量扫描只在你手动指定目录时执行**，Cookie 过期、漏记、限流或重启均不触发全量。事件待核对、删除或历史覆盖缺口，需要手动选择相关目录核对。详见 [事件同步行为与限制](open115-events.md#5-已接入的行为与限制)。

## 5. 实际试用

1. 客户端手动填写 `http://NAS_IP:8097`，使用 Emby 用户登录；自动发现可能直连 `8096`，测试时以手动地址为准。
2. 在 Vane “部署自检”中选择任务和媒体服务器，检查目录写入、媒体库、样本定位等项目。
3. 播放一个样本。需要验证 302 时，在部署自检中展开播放验证，填写实际代理地址和能访问该样本的 **Emby 用户令牌**；这里不能用 Vane 管理员令牌代替。自检从 Vane 发起，播放设备仍需实际确认 CDN 可达。
4. 在 115 中新增或改名一个测试文件，观察事件队列和运行记录；随后确认本地目录和 Emby 更新。事件按分钟轮询，并有聚合等待及配额限制。

若 `8097` 刚启动时返回未找到路由，先完成媒体服务器配置；若影片播放失败，先检查任务与媒体库绑定、两侧 `/media` 路径及自检结果。

## 6. 持久化、备份与更新

Compose 项目名固定为 `vane-fnos`。三个命名卷分别保存 PostgreSQL、Vane 的加密主密钥、Emby 配置；`deploy/fnos/media` 保存 Vane 生成的媒体文件。

如 NAS 有 Python 3，在同一个 `deploy/fnos` 目录使用现有备份工具，路径换成自己的私有备份目录：

```sh
sudo python3 ../backup.py create /你的备份路径/vane
```

该工具一起备份 Vane 数据库与自动生成的主密钥；此外保管好 `.env`、`compose.yaml`、媒体目录，并单独备份 Emby 配置卷。恢复约束和隔离演练见 [数据库备份说明](reference/database-baseline.md#61-compose-在线备份与隔离恢复演练)。

更新前备份，更新源码时保留现有 `.env` 和 `media`，继续使用原来的部署目录和项目名。首次升级到分离数据库身份的版本，在 `.env` 新增 `VANE_PG_RUNTIME_PASSWORD`，填写新生成的 64 位随机十六进制值（可用 `openssl rand -hex 32`），保持文件权限 0600；不要改动已有 `VANE_PG_PASSWORD`。后续升级保留两份密码。然后：

```sh
sudo docker compose config --quiet
sudo docker compose build vane
sudo docker compose stop vane
sudo docker compose run --rm migrate
sudo docker compose up -d vane
sudo docker compose ps
```

确认 migrate 成功后再继续启动。运行角色若已有额外权限或所有权，命令会拒绝并保留原角色，须核查来源；不要通过撤销旧维护账号权限解决。备份/恢复继续使用 postgres 内的维护身份，恢复后用匹配镜像执行 migrate，再启动运行服务。回退时保留原卷和新角色，使用匹配版本的数据库、镜像与配置；旧源码归档的部署模板仍按其原身份连接。初始化脚本只运行一次。停服务可用 `sudo docker compose stop`；不要用 `down -v`，它会删除持久化卷。

## 7. 使用已构建的候选镜像

当前 GHCR 候选和免源码包使用 [镜像部署与升级流程](deploy-images.md)。以下仅保留旧 tar 导入路径，不能用于判断当前版本的发布状态。

本节 `43a622f` 是历史候选，须使用包内匹配的源码/Compose，不能与当前增加 migrate 服务的模板混用。新候选必须包含 `vane migrate`，覆盖文件须将 `vane` 和 `migrate` 都设为同一镜像标签/平台，并按第 6 节顺序执行维护命令。

NAS 无须安装 Rust、Node 或编译工具链。可在其他机器构建 `linux/amd64` 镜像，再把镜像归档、匹配的源码归档、`candidate.compose.yaml` 和 `SHA256SUMS` 一起传到 NAS。源码归档供部署模板和备份脚本使用；本流程不在 NAS 编译。本节历史候选的版本、SHA 与验证边界见[原候选验收记录](history/acceptance/acceptance-0.4-candidate.md)；后续发布与未完成验证见[项目状态](status.md)。

在归档所在目录校验并导入（替换为包内实际文件名）：

```sh
sha256sum -c SHA256SUMS
sudo docker load -i vane-0.4.0-dev-43a622f-linux-amd64.tar.gz
sudo docker image inspect vane:candidate-43a622f-amd64 --format '{{.Os}}/{{.Architecture}}'
sudo docker run --rm --network none vane:candidate-43a622f-amd64 version
```

全新部署：解压源码到空目录，按前文执行一次 `init.sh`；把包内 `candidate.compose.yaml` 复制到 `deploy/fnos/`。已有部署：先按 [升级说明](upgrade-0.4.md) 备份，在原部署目录增加该文件，保留原项目名、配置、密钥、媒体目录和卷。

在 `deploy/fnos/` 中执行：

```sh
sudo docker compose -f compose.yaml -f candidate.compose.yaml config --quiet
sudo docker compose -f compose.yaml -f candidate.compose.yaml up -d --no-build --pull never vane
sudo docker compose -f compose.yaml -f candidate.compose.yaml ps
```

`candidate.compose.yaml` 只覆盖 Vane 镜像标签和平台。`--no-build` 保证使用导入镜像，`--pull never` 避免拉取同名镜像替换候选；之后操作也须携带两个 `-f`。全新部署还需先执行 `sudo docker compose -f compose.yaml -f candidate.compose.yaml pull postgres emby` 获取依赖镜像，启动时去掉最后的 `vane`，使 Emby 一起启动。上述包只包含 Vane，PostgreSQL 和 Emby 需要 NAS 能访问镜像仓库或另行导入。
