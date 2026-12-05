# 预构建镜像部署

镜像仓库为 `ghcr.io/junerat/vane`，支持 `linux/amd64` 和 `linux/arm64`。是否已有可下载候选、具体 revision/digest 和通过范围，以 [候选验收记录](acceptance-0.4-candidate.md) 与对应成功的 **Images** 工作流为准。当前版本仍为 `0.4.0-dev`，镜像发布不代表正式 0.4 封板或真机兼容验收。

## 1. 获取匹配的安装包

在 GitHub 仓库 `JuneRat/vane` 的 Actions → Images 中，选择目标提交且全部通过的发布运行，下载 `vane-deploy-candidate-<完整 SHA>` artifact。GitHub 下载 Actions artifact 需要登录，保留期为 90 天，请另行保存用于恢复。版本 tag 发布的包同时附在对应 GitHub Release 中。

解压 artifact ZIP，得到 `vane-deploy.tar.gz`、`SHA256SUMS` 和 `image.json`。在 NAS 上：

```sh
sha256sum -c SHA256SUMS
tar -xzf vane-deploy.tar.gz
cd vane-deploy
cat RELEASE.json
```

`RELEASE.json` 记录版本、源码完整 SHA、双架构 manifest digest。包内通用 `docker-compose.yml` 和 `deploy/fnos/compose.yaml` 都已去掉 `build`，`vane` 与 `migrate` 固定同一个 digest；无需下载源码、Rust 或 Node。Docker 会按宿主架构选择对应镜像。飞牛模板仍明确固定 `linux/amd64`，不作为 ARM NAS 模板。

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

核对 `version` 与 `RELEASE.json` 的源码 SHA，检查管理台健康和既有任务。回退需要匹配的旧数据库备份、镜像、配置和密钥；不要让旧二进制直接连接已升级数据库，也不要执行 `down -v`。同一镜像也用于 `backup.py drill <备份目录> --image <RELEASE.json 中的 digest 引用>`，见 [备份恢复](database.md#61-compose-在线备份与隔离恢复演练)。

## 5. 发布规则与维护

- **手动验证**：在默认分支运行 Images，`publish=false` 是默认值。完整 CI 与两个原生架构构建/启动/受限账号/恢复演练通过后，只保留测试镜像 artifact，不推送 GHCR。
- **候选发布**：默认分支手动选择 `publish=true`。标签是 `candidate-<完整 SHA>`；版本仍可为 `0.4.0-dev`。候选不更新稳定标签。
- **版本发布**：推送 `vX.Y.Z` 或 `vX.Y.Z-rc.N`，必须与 `Cargo.toml` 的工作区版本完全一致；不接受 `dev` 标签或旧阶段标签。发布须通过相同门禁；不会写入 `latest`。
- **构建与推广**：两个原生 Linux runner 分别构建并验证二进制内嵌版本/revision，导出已测试镜像。发布任务加载这些 artifact，再创建双架构 manifest，并核对平台集合和两个子镜像 digest；不在发布步骤重建镜像。
- **权限**：验证 job 只有读取仓库权限；发布 job 具有 packages 写入权限和发布 GitHub Release 所需的 contents 写入权限。镜像用 OCI source/revision 标记关联源仓库。GHCR 包首次默认可能为私有，仓库维护者需在包设置确认 Public，匿名拉取成功才算公众获取验收通过。
- **标签保护**：脚本拒绝覆盖已有候选/版本标签，网络或认证失败不能被当成标签不存在。Actions 按 ref 串行；仓库维护者仍需避免从流水线外覆盖这些标签。安装包固定 digest，避免跟随标签漂移。
- **失败恢复**：若镜像已推送而安装包上传失败，不要覆盖标签重新发布。核对已有 manifest 和 revision，在对应源码 checkout 执行 `python3 deploy/release.py bundle <空输出目录> --image <已核验的 digest 引用> --revision <完整 SHA>` 恢复安装包。该命令只打包，不替代镜像验收；只有全部通过的运行及核实后的 digest 才能用于分发。

脚本和工作流见 [release.py](../deploy/release.py)、[Images](../.github/workflows/images.yml)。自动化与本地模拟不覆盖手机扫码、Intel NAS、真实客户端或公网跨出口播放；这些仍按候选验收表单独执行。
