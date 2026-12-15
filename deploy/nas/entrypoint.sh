#!/bin/bash
set -euo pipefail

random_secret() {
    od -An -N32 -tx1 /dev/urandom | tr -d ' \n'
}

# Only the managed one-shot job can read the database owner's password.
if [[ ${1:-} == nas-migrate ]]; then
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
fi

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
