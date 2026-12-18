#!/bin/bash
set -euo pipefail

random_secret() {
    od -An -N32 -tx1 /dev/urandom | tr -d ' \n'
}

# Keep the owner password confined to a short-lived child. Never export
# it to the long-lived server or pass it on the command line.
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

# Older pinned templates still use the standalone command.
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
    set -- all
fi
if [[ $EUID == 0 && ${VANE_NAS:-} == 1 ]]; then
    exec setpriv --reuid=vane --regid=vane --clear-groups vane "$@"
fi
exec vane "$@"
