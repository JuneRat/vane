#!/bin/bash
set -euo pipefail

random_secret() {
    od -An -N32 -tx1 /dev/urandom | tr -d ' \n'
}

random_setup_code() {
    od -An -N12 -tx1 /dev/urandom | tr -d ' \n'
}

# ---------------------------------------------------------------------------
# Legacy compatibility for pinned beta3/beta4 NAS templates (`nas-start` / `nas-migrate` / `nas`).
# ---------------------------------------------------------------------------
managed_migration() (
    unset VANE_SETUP_CODE
    umask 077
    PGPASSWORD=$(< /run/vane-init/password)
    file=/run/vane-runtime/password
    if [[ ! -e $file ]]; then
        random_secret > "$file.tmp"
        mv "$file.tmp" "$file"
    fi
    VANE_PG_RUNTIME_PASSWORD=$(< "$file")
    [[ ${#VANE_PG_RUNTIME_PASSWORD} == 64 && ${#PGPASSWORD} == 64 ]]
    export PGPASSWORD VANE_PG_RUNTIME_PASSWORD
    exec setpriv --reuid=vane --regid=vane --clear-groups vane migrate
)

external_migration() (
    unset VANE_SETUP_CODE
    VANE_DATABASE_URL=${VANE_PG_OWNER_URL:?}
    PGPASSWORD=$(< /run/secrets/pg-owner)
    [[ -n $PGPASSWORD && -n ${VANE_PG_EXISTING_ROLE:-} ]]
    export VANE_DATABASE_URL PGPASSWORD
    exec setpriv --reuid=vane --regid=vane --clear-groups vane migrate
)

if [[ ${1:-} == nas-migrate && -z ${VANE_NAS_MIGRATION:-} ]]; then
    managed_migration
    exit 0
fi

if [[ ${1:-} == nas-start || ${1:-} == nas-migrate ]]; then
    [[ ${VANE_NAS:-} == 1 && $EUID == 0 ]] || exit 1
    if [[ $1 == nas-start ]]; then
        (( ${#VANE_SETUP_CODE} >= 16 )) || { echo "初始化码至少 16 位" >&2; exit 1; }
    fi
    case ${VANE_NAS_MIGRATION:-} in
        managed) owner=/run/vane-init/password ;;
        external) owner=/run/secrets/pg-owner ;;
        *) echo "未知数据库迁移模式" >&2; exit 1 ;;
    esac
    if [[ ! -s $owner ]] || ! setpriv --reuid=vane --regid=vane --clear-groups test ! -r "$owner"; then
        echo "数据库维护口令缺失或运行用户可读，请检查挂载权限" >&2
        exit 1
    fi
    if [[ $VANE_NAS_MIGRATION == managed ]]; then
        VANE_DATABASE_URL=postgres://vane@postgres:5432/vane managed_migration
    else
        external_migration
    fi
    if [[ $1 == nas-migrate ]]; then exit 0; fi
    set -- nas
fi
unset VANE_PG_OWNER_URL VANE_PG_EXISTING_ROLE VANE_NAS_MIGRATION

if [[ -n ${VANE_PG_PASSWORD_FILE:-} ]]; then
    PGPASSWORD=$(< "$VANE_PG_PASSWORD_FILE")
    [[ ${#PGPASSWORD} == 64 ]]
    export PGPASSWORD
fi
if [[ ${1:-} == nas ]]; then
    (( ${#VANE_SETUP_CODE} >= 16 )) || { echo "初始化码至少 16 位" >&2; exit 1; }
    VANE_ADMIN_TOKEN=$(random_secret)
    export VANE_ADMIN_TOKEN
    for dir in /media/Movies /media/TV; do
        if [[ ! -e $dir && ! -L $dir ]]; then
            mkdir -m 0755 "$dir"
            chown -h vane:vane "$dir"
        fi
        if [[ -L $dir || ! -d $dir ]] || ! setpriv --reuid=vane --regid=vane --clear-groups \
            bash -ec 'test -w "$1" && test -x "$1"' bash "$dir"; then
            echo "请检查 $dir 是否为 UID 10001 可写的真实目录" >&2
            exit 1
        fi
    done
    exec setpriv --reuid=vane --regid=vane --clear-groups vane all
fi

# ---------------------------------------------------------------------------
# Standard container entrypoint: PUID/PGID/UMASK, auto-migrate, zero-env setup.
# ---------------------------------------------------------------------------
PUID=${PUID:-1000}
PGID=${PGID:-1000}
UMASK=${UMASK:-022}

[[ $PUID =~ ^[0-9]+$ ]] || { echo "PUID 必须为非负整数" >&2; exit 1; }
[[ $PGID =~ ^[0-9]+$ ]] || { echo "PGID 必须为非负整数" >&2; exit 1; }
[[ $UMASK =~ ^[0-7]{3,4}$ ]] || { echo "UMASK 必须为 3-4 位八进制数（如 022）" >&2; exit 1; }
umask "$UMASK"

# Treat empty Compose passthrough (`VANE_SETUP_CODE: ${VANE_SETUP_CODE:-}`) as unset.
if [[ -z ${VANE_SETUP_CODE:-} ]]; then
    unset VANE_SETUP_CODE
fi

run_as_user() {
    if [[ $EUID == 0 ]]; then
        setpriv --reuid="$PUID" --regid="$PGID" --clear-groups "$@"
    else
        "$@"
    fi
}

exec_as_user() {
    if [[ $EUID == 0 ]]; then
        exec setpriv --reuid="$PUID" --regid="$PGID" --clear-groups "$@"
    else
        exec "$@"
    fi
}

cmd=${1:-all}
case "$cmd" in
    all|core|-*)
        DATA_DIR=${VANE_DATA_DIR:-/data}
        if [[ $EUID == 0 ]]; then
            mkdir -p "$DATA_DIR"
            chown -R "$PUID:$PGID" "$DATA_DIR"
        fi
        # Initialize default Movies/TV directories only when /media is a completely empty mount.
        if [[ -d /media && ! -L /media ]] && [[ -z $(ls -A /media 2>/dev/null || true) ]]; then
            if [[ $EUID == 0 ]]; then
                chown "$PUID:$PGID" /media 2>/dev/null || true
            fi
            run_as_user mkdir -p /media/Movies /media/TV 2>/dev/null || true
        fi

        if [[ -n ${VANE_DATABASE_URL:-} && ${VANE_SKIP_MIGRATE:-0} != 1 ]]; then
            (
                unset VANE_SETUP_CODE
                run_as_user vane migrate
            )
        fi

        if [[ -z ${VANE_ADMIN_TOKEN:-} ]]; then
            VANE_ADMIN_TOKEN=$(random_secret)
            export VANE_ADMIN_TOKEN
            if [[ ! -e "$DATA_DIR/admin.phc" ]]; then
                if [[ -z ${VANE_SETUP_CODE:-} ]]; then
                    VANE_SETUP_CODE=$(random_setup_code)
                    export VANE_SETUP_CODE
                    cat <<EOF
================================================================
Vane 首次启动 — 请在 Web 管理界面设置管理密码
一次性初始化码 (VANE_SETUP_CODE): ${VANE_SETUP_CODE}
管理界面地址: http://<你的NAS-IP>:10032
(设置完成后初始化码自动失效，之后使用管理密码登录)
================================================================
EOF
                elif (( ${#VANE_SETUP_CODE} < 16 )); then
                    echo "VANE_SETUP_CODE 初始化码至少 16 位" >&2
                    exit 1
                fi
            fi
        elif [[ -n ${VANE_SETUP_CODE:-} && ! -e "$DATA_DIR/admin.phc" ]]; then
            if (( ${#VANE_SETUP_CODE} < 16 )); then
                echo "VANE_SETUP_CODE 初始化码至少 16 位" >&2
                exit 1
            fi
        fi

        exec_as_user vane "$@"
        ;;
    *)
        exec_as_user vane "$@"
        ;;
esac
