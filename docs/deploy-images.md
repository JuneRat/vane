# Docker 公开镜像发布与 NAS 试用

> 本文安装与升级步骤适用于 0.4 系列。当前开发版使用[独立数据库基线](database.md)，不支持在 0.4 库上原地升级。开发实例的[本地切换记录](validation/current-architecture-migration-2026-12-12.md)仅适用于该次交付。

本文部署基线为 2026-12-07 记录的公开候选 `v0.4.0-rc.8`，源码 `d8da57abd8431a0388d97f3453557622f3af5299`。该批次的 Images `47765429427` 全部门禁及后续纯测试修正 CI `47769134702` 通过，已发布 `linux/amd64`、`linux/arm64` 双架构镜像与部署包；匿名完整镜像层下载、空 Docker 凭据拉取及两平台版本启动均通过。固定引用为 `ghcr.io/junerat/vane@sha256:5269df733c35a68c92084eae5a3993b512971fb0bb08d76c5e206efbf9c5a949`，详细证据见 [RC8 发布记录](history/releases/release-0.4.0-rc.8.md)。后续设计与未发布增量见[项目状态](status.md)。

本机已完成 RC8 升级并保持整理写入关闭；NAS 真机试用及正式 0.4 封板仍待完成。本文使用 GHCR；未配置 Docker Hub，NAS 拉取公开镜像时不需要 Docker Hub 账号。

## 0. 维护者：发布公开候选镜像

### 0.1 触发候选发布

仓库为 `https://github.com/JuneRat/vane`，默认分支 `main`。GitHub → 仓库 → **Actions → Images → Run workflow**，分支选 `main`，勾选 `publish` 后运行。只运行 CI 或保持 `publish=false` 都不会推送镜像。此操作不建立正式 `v0.4.0` tag。

也可以在已登录 GitHub CLI 的电脑执行：

```sh
gh workflow list --repo JuneRat/vane
gh workflow run images.yml --repo JuneRat/vane --ref main -f publish=true
gh run list --repo JuneRat/vane --workflow images.yml --limit 5
```

找到刚触发的运行 ID，查看其所有检查与两个架构的构建；`publish` 成功后才算镜像上传完成。下载同一运行的部署 artifact：

```sh
# 替换为刚触发的实际运行 ID。
RUN_ID='替换为运行ID'
gh run watch "$RUN_ID" --repo JuneRat/vane --exit-status
gh run download "$RUN_ID" --repo JuneRat/vane \
  --pattern 'vane-deploy-*' --dir ./vane-release-download
```

如果 `Images` 未出现或命令返回 workflow 404：确认默认分支是 `main`，且仓库内存在 `.github/workflows/images.yml`，刷新 Actions 并检查是否有工作流语法错误。本仓库已加入发布文件变更的 `main` push 验证触发，用于显式激活/校验工作流；该自动验证不会发布镜像。不要为激活工作流随意建立正式版本 tag。

成功运行的摘要和 `image.json` 提供真实的 `candidate-<完整 SHA>` 标签和 `ghcr.io/junerat/vane@sha256:...` 引用。后续全部使用该引用，不使用不存在的 `latest`。

### 0.2 首次将 GHCR 包设为 Public

首次推送后，在 GitHub 个人主页 **JuneRat → Packages → vane → Package settings**，在 **Danger Zone → Change visibility** 中选择 **Public** 并按页面确认。代码仓库公开不会自动把 GHCR 包变成公开；此项是包管理员的首次设置。工作流使用内置 `GITHUB_TOKEN` 上传，无需把个人 Token 放入仓库、Compose 或 NAS。

在一台没有登录 GHCR 的 Docker 主机上，以 `image.json` 中的实际引用验证匿名访问：

```sh
IMAGE='ghcr.io/junerat/vane@sha256:替换为实际的64位digest'
docker buildx imagetools inspect "$IMAGE"
docker pull "$IMAGE"
docker run --rm --network none "$IMAGE" version
```

清单应有且仅有 `linux/amd64` 和 `linux/arm64` 两个平台；`version` 必须与包内 `RELEASE.json` 的版本和 revision 一致。只有在未登录 GHCR 的主机上拉取成功，才能确认普通 NAS 用户可公开拉取。已登录账户的拉取成功不能作为匿名访问证据。

GitHub 操作依据：[手动运行工作流](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow)、[包权限与可见性](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility)。

## 1. 获取匹配的安装包

RC8 可从 [GitHub Release](https://github.com/JuneRat/vane/releases/tag/v0.4.0-rc.8) 直接下载三份部署资产。其他手动候选可在 GitHub 仓库 `JuneRat/vane` 的 Actions → Images 中，选择目标提交且全部通过的发布运行，下载 `vane-deploy-candidate-<完整 SHA>` artifact。GitHub 下载 Actions artifact 需要登录，保留期为 90 天，请另行保存用于恢复。版本 tag 发布的包同时附在对应 GitHub Release 中。

从 Release 下载上述三份文件，或解压 Actions artifact ZIP 得到它们。在 NAS 上：

使用 `gh run download` 时 ZIP 已自动解压；进入下载目录中实际包含 `vane-deploy.tar.gz` 的目录，后续命令相同。

```sh
sha256sum -c SHA256SUMS
tar -xzf vane-deploy.tar.gz
cd vane-deploy
cat RELEASE.json
```

`RELEASE.json` 记录版本、源码完整 SHA、双架构 manifest digest。包内通用 `docker-compose.yml` 和 `deploy/fnos/compose.yaml` 都已去掉 `build`，`vane` 与 `migrate` 默认使用同一个 digest，保留 `VANE_IMAGE` 显式覆盖入口；两个服务必须使用相同镜像身份，无需下载源码、Rust 或 Node。Docker 会按宿主架构选择对应镜像。飞牛模板仍明确固定 `linux/amd64`，不作为 ARM NAS 模板。

包内文档的源码相对链接供仓库阅读；查看实现时请打开对应 revision 的 GitHub 源码。包内没有 `crates/` 或 `web/`。

## 2. 飞牛 Intel NAS 全新部署

使用包内模板将 Vane、PostgreSQL 18 和 Emby 4.9.5.0 共置：

```sh
cd deploy/fnos
sudo sh ./init.sh
sudo docker compose config --quiet
sudo docker compose pull
sudo docker compose up -d --no-build
sudo docker compose ps -a
```

初始化只对全新目录运行一次，生成维护密码、运行密码、管理员令牌和 UID 10001 的媒体目录。已有 `.env` 或媒体目录会拒绝初始化。`migrate` 成功退出 0 后 Vane 才会启动。面板/播放/Emby 地址和后续设置见 [飞牛部署指南第 3–5 节](deploy-fnos.md#3-设置全新-emby)。两份凭据可以用当前默认的联合扫码入口获取；真实手机串联验收状态见 [双凭据授权](open115-single-scan-auth.md)。

首次建议使用全新部署目录和新 Emby，不接管已有媒体目录。在 NAS 本地终端读取管理员令牌并登录，令牌只用于你自己的面板，不发送到聊天或问题单：

```sh
sudo sed -n 's/^VANE_ADMIN_TOKEN=//p' .env
sudo docker compose exec vane vane version
sudo docker compose exec vane vane healthcheck
```

| 入口 | 地址 |
| --- | --- |
| Vane 管理台 | `http://NAS_IP:19799` |
| Emby 首次设置 | `http://NAS_IP:8096` |
| 播放器连接 Vane | `http://NAS_IP:8097` |

初始化会把入口绑定到你输入的 NAS 局域网地址；`19798` 与 PostgreSQL 不发布到宿主。若 NAS 已有应用占用 8096/8097/19799，请在启动前核对映射，勿停止无关服务来腾出端口。

## 3. 通用 Linux NAS 全新部署

在包的根目录复制 `.env.example` 为 `.env`，设为权限 0600。分别用 `openssl rand -hex 32` 生成三份独立值，替换维护密码、运行密码和管理员令牌。设置实际媒体目录、媒体服务器可达的 `VANE_INTERNAL_BASE` 和私网 resolver 监听地址；为 Vane 的 UID 10001 准备可写的专用输出目录，再执行：

```sh
docker compose config --quiet
docker compose pull
docker compose up -d --no-build
docker compose ps -a
```

通用模板不包含媒体服务器。媒体服务器需共享同一媒体目录并能够访问内部 resolver；管理端口默认仅宿主 `127.0.0.1:19799`，远程管理可用 SSH 转发。不要直接输出完整 `docker compose config` 到工单或日志，其中包含展开后的凭据。

启动后在管理台「全局设置」保存已获批的 115 App ID，添加账号、媒体服务器和任务，先扫描小目录。镜像发布降低构建门槛，不改变 App ID 要求和权限模型。

## 4. 升级现有部署

1. 在原部署目录先用原版本 `deploy/backup.py create <私有备份目录>` 备份，保管 `.env`、主密钥、媒体目录及 Emby 配置。按 [升级约束](upgrade-0.4.md) 核对原数据库状态。
2. 把新包解压到独立暂存目录。核对 `RELEASE.json`，备份原 Compose，再将对应的新 Compose 和运维脚本复制到**原部署位置**。不要把新目录名当作 Compose 项目名启动；通用部署继续使用原 `COMPOSE_PROJECT_NAME` / `-p`，飞牛保持 `vane-fnos`。保持原密码、密钥、媒体挂载和命名卷，保留必要的配置定制。旧覆盖文件中的 `image`、`build`、`platform` 也须核对，避免盖掉新包。
3. 如从旧单数据库身份部署升级，在原 `.env` 增加独立 `VANE_PG_RUNTIME_PASSWORD`，保留旧 `VANE_PG_PASSWORD`。镜像包无需 `VANE_BUILD_REVISION`。如果之前设置过 `VANE_IMAGE`，它会覆盖包内 digest；升级时删除旧覆盖值或明确改为新包中的 digest。
4. 在原部署目录执行：

```sh
docker compose config --quiet
docker compose pull vane migrate
docker compose stop vane
docker compose run --rm migrate
# 只有上一条成功后才执行以下启动命令。
docker compose up -d --no-build vane
docker compose exec vane vane version
docker compose ps -a
```

核对 `version` 与 `RELEASE.json` 的源码 SHA，检查管理台健康和既有任务。回退需要匹配的旧数据库备份、镜像、配置和密钥；不要让旧二进制直接连接已升级数据库，也不要执行 `down -v`。同一镜像也用于 `backup.py drill <备份目录> --image <RELEASE.json 中的 digest 引用>`，见 [备份恢复](reference/database-baseline.md#61-compose-在线备份与隔离恢复演练)。

## 5. 发布规则与维护

- **发布文件自动验证**：`main` 上修改 Images 工作流、发布脚本或 Dockerfile 时自动运行验证，`publish` job 跳过，不自动推送候选。
- **手动验证**：在默认分支运行 Images，`publish=false` 是默认值。完整 CI 与两个原生架构构建/启动/受限账号/恢复演练通过后，只保留测试镜像 artifact，不推送 GHCR。
- **候选发布**：默认分支手动选择 `publish=true`。标签是 `candidate-<完整 SHA>`；版本仍可为 `0.4.0-dev`。候选不更新稳定标签。
- **版本发布**：推送 `vX.Y.Z` 或 `vX.Y.Z-rc.N`，必须与 `Cargo.toml` 的工作区版本完全一致；不接受 `dev` 标签或旧阶段标签。发布须通过相同门禁；不会写入 `latest`。
- **构建与推广**：两个原生 Linux runner 分别构建并验证二进制内嵌版本/revision，导出已测试镜像。发布任务加载这些 artifact，再创建双架构 manifest，并核对平台集合和两个子镜像 digest；不在发布步骤重建镜像。
- **权限**：验证 job 只有读取仓库权限；发布 job 具有 packages 写入权限和发布 GitHub Release 所需的 contents 写入权限。镜像用 OCI source/revision 标记关联源仓库。GHCR 包首次默认可能为私有，仓库维护者需在包设置确认 Public，匿名拉取成功才算公众获取验收通过。
- **标签保护**：脚本拒绝覆盖已有候选/版本标签，网络或认证失败不能被当成标签不存在。Actions 按 ref 串行；仓库维护者仍需避免从流水线外覆盖这些标签。安装包固定 digest，避免跟随标签漂移。
- **失败恢复**：若镜像已推送而安装包上传失败，不要覆盖标签重新发布。核对已有 manifest 和 revision，在对应源码 checkout 执行 `python3 deploy/release.py bundle <空输出目录> --image <已核验的 digest 引用> --revision <完整 SHA>` 恢复安装包。该命令只打包，不替代镜像验收；只有全部通过的运行及核实后的 digest 才能用于分发。

脚本和工作流见 [release.py](../deploy/release.py)、[Images](../.github/workflows/images.yml)。自动化与本地模拟不覆盖手机扫码、Intel NAS、真实客户端或公网跨出口播放；这些仍按候选验收表单独执行。

## 6. NAS 首次试用顺序与问题定位

1. 在 Emby 完成初始化，电影库指向 `/media/Movies`，电视剧库指向 `/media/TV`，关闭向媒体目录写 NFO/图片；生成给 Vane 使用的 Emby API Key。
2. Vane「全局设置」保存有效的 115 App ID，添加账号并完成扫码。两项授权分别核对结果；部分授权失败按提示重试。
3. 添加 Emby，容器内上游填 `http://emby:8096`，监听端口 `8097`，两侧路径映射都填 `/media`，测试连接后读取媒体库。已有其他 Emby 部署须使用它的实际可达地址和映射。
4. 建立任务并绑定相应媒体库，首次只选一个可控的小目录做手动扫描；确认受管 `.strm` 和元数据出现，检查任务记录及 Emby 刷库。
5. 客户端手动连接 `http://NAS_IP:8097`，检查播放、拖动、音轨、字幕和转码回源；记录播放器/媒体服务器具体版本。302 成功不等于客户端访问 115 CDN 成功。
6. 在测试目录新增或改名一个样本，观察事件 → 入库 → 刷库 → 播放；再重启 Vane 检查恢复。需要暂停试用时使用 `docker compose stop`，保留卷和目录。
7. 用第 4 节备份命令生成备份，再执行一次隔离 `drill`。完成后将通过/未通过项填入 [客户端验收表](client-acceptance.md)，未实测保持待测。

| 现象 | 先检查 |
| --- | --- |
| `ghcr.io` 返回 denied / unauthorized | 包是否 Public、引用和大小写是否准确；目标为 `ghcr.io/junerat/vane` |
| manifest unknown / not found | 发布 job 是否成功、是否用了真实标签/digest；没有 `latest` 标签 |
| no matching manifest | `uname -m` 与镜像平台；ARM NAS 使用通用模板，不使用固定 amd64 的飞牛模板 |
| Vane 没启动，migrate 非 0 | `docker compose logs --tail=100 migrate postgres`；保留旧维护密码，为运行账号设置独立密码 |
| 管理台打不开 | `docker compose ps -a`、NAS IP、端口冲突；通用模板的管理入口仅回环 |
| 输出目录无权限 | 专用目录是否允许 UID 10001 写入、两侧挂载路径是否一致 |
| 8097 返回无路由 | 先保存媒体服务器的监听端口配置，再测试客户端入口 |
| 302 后黑屏或 403 | 查看播放诊断、UA 与公网出口；记录实际客户端访问结果 |

排错时可提供镜像引用、`version` 输出、NAS/Docker/媒体端/客户端版本、失败步骤和经过检查的脱敏日志。不要提供 `.env`、主密钥、Token、Cookie、API Key、完整直链或完整展开后的 Compose 配置。
