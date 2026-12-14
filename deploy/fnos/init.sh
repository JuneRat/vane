#!/bin/sh
# Initialize a NEW deployment only. Never overwrite credentials or media.
set -eu

fail() {
    printf '%s\n' "$1" >&2
    exit 1
}

[ "$(uname -s)" = Linux ] && [ "$(uname -m)" = x86_64 ] ||
    fail '请在 Intel / AMD 64 位 Linux NAS 上运行。'
[ "$(id -u)" = 0 ] || fail '请使用 sudo sh init.sh 运行，以设置新媒体目录的权限。'
cd "$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"

[ ! -e .env ] && [ ! -L .env ] || fail '.env 已存在；初始化已停止，保留原凭据。'
[ ! -e media ] && [ ! -L media ] || fail 'media 已存在；初始化已停止，请使用全新的部署目录。'

case $# in
    0)
        printf 'NAS 的局域网 IPv4 地址：'
        IFS= read -r vane_nas_ip
        ;;
    1) vane_nas_ip=$1 ;;
    *) fail '用法：sudo sh init.sh [NAS_IP]' ;;
esac

case "$vane_nas_ip" in
    ''|*[!0-9.]*) fail 'NAS_IP 必须是四段 IPv4 地址。' ;;
esac
printf '%s\n' "$vane_nas_ip" | awk -F. '
    NF != 4 { exit 1 }
    { for (i = 1; i <= NF; i++) if ($i !~ /^[0-9]+$/ || ($i ~ /^0[0-9]/) || length($i) > 3 || $i > 255) exit 1 }
' || fail 'NAS_IP 必须是四段 IPv4 地址。'
case "$vane_nas_ip" in
    10.*|192.168.*|172.1[6-9].*|172.2[0-9].*|172.3[01].*) ;;
    *) fail '请填写 NAS 的私有局域网地址。' ;;
esac

umask 077
vane_project=$(od -An -N8 -tx1 /dev/urandom | tr -d ' \n')
[ "${#vane_project}" = 16 ] || fail '生成项目名失败。'
vane_pg_password=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
vane_runtime_password=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
vane_admin_token=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
[ "${#vane_pg_password}" = 64 ] && [ "${#vane_runtime_password}" = 64 ] && [ "${#vane_admin_token}" = 64 ] ||
    fail '生成随机凭据失败。'
vane_env_tmp=$(mktemp .env.init.XXXXXX)
trap 'rm -f "$vane_env_tmp"' EXIT
trap 'exit 1' HUP INT TERM
printf 'COMPOSE_PROJECT_NAME=vane-%s\n' "$vane_project" > "$vane_env_tmp"
printf 'NAS_IP=%s\nVANE_PG_PASSWORD=%s\nVANE_PG_RUNTIME_PASSWORD=%s\nVANE_ADMIN_TOKEN=%s\n' \
    "$vane_nas_ip" "$vane_pg_password" "$vane_runtime_password" "$vane_admin_token" >> "$vane_env_tmp"

# mkdir fails if a path already exists; ownership changes apply only to new paths.
mkdir -m 0755 media
mkdir -m 0755 media/Movies media/TV
chown 10001 media media/Movies media/TV
# A hard link publishes the completed file without replacing an existing .env.
ln "$vane_env_tmp" .env

printf '%s\n' '初始化完成：新凭据保存在权限 0600 的 .env 中。'
printf 'Emby 需加入的 Docker 网络为 vane-%s_edge\n' "$vane_project"
printf '%s\n' '接下来运行：sudo docker compose config --quiet'
if [ -f ../../images.tar ]; then
    printf '%s\n' '然后运行：sudo docker load -i ../../images.tar && sudo docker compose up -d --no-build --pull never'
elif [ -f ../../RELEASE.json ]; then
    printf '%s\n' '然后运行：sudo docker compose pull && sudo docker compose up -d --no-build'
else
    printf '%s\n' '然后运行：sudo docker compose up -d --build'
fi
printf '%s\n' '启动后在 Web 网盘账号 → 驱动配置中填写 115 App ID，再添加网盘账号。'
