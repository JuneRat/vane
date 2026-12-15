#!/bin/bash
set -euo pipefail
if [[ ${1:-} != nas ]]; then
    exec vane "$@"
fi
if [[ -n ${VANE_SETUP_CODE:-} ]]; then
    (( ${#VANE_SETUP_CODE} >= 16 )) || { echo "初始化码至少 16 位" >&2; exit 1; }
    export VANE_ADMIN_TOKEN="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
else
    : "${VANE_ADMIN_TOKEN:?请设置初始化码}"
fi
[[ $EUID == 0 ]] || { echo "NAS 初始化需要模板指定的用户" >&2; exit 1; }

for dir in /media/Movies /media/TV; do
    if [[ ! -e $dir && ! -L $dir ]]; then
        mkdir -m 0755 "$dir"
        chown -h vane:vane "$dir"
    fi
    if [[ -L $dir || ! -d $dir ]] || ! gosu vane test -w "$dir" || ! gosu vane test -x "$dir"; then
        echo "请检查 $dir 是否为 UID 10001 可写的真实目录" >&2
        exit 1
    fi
done

# The private volume stores PostgreSQL only. Local maintenance uses peer
# authentication, the application uses loopback SCRAM with a fresh password.
pg=(gosu postgres env -u VANE_ADMIN_TOKEN -u VANE_SETUP_CODE)
if [[ ! -s $PGDATA/PG_VERSION ]]; then
    install -d -m 0700 -o postgres -g postgres "$PGDATA"
    "${pg[@]}" initdb --auth-local=peer --auth-host=scram-sha-256 --encoding=UTF8
fi
db=
app=
shutdown() {
    trap - EXIT TERM INT
    if [[ -n $app ]]; then
        kill -TERM "$app" 2>/dev/null || true
        wait "$app" || true
    fi
    if [[ -n $db ]]; then
        kill -INT "$db" 2>/dev/null || true
        wait "$db" || true
    fi
}
trap shutdown EXIT
trap 'exit 0' TERM INT
"${pg[@]}" postgres -c listen_addresses=127.0.0.1 -c unix_socket_directories=/var/run/postgresql &
db=$!
for i in {1..60}; do
    kill -0 "$db"
    if "${pg[@]}" pg_isready -q -U postgres; then break; fi
    sleep 1
done
"${pg[@]}" pg_isready -q -U postgres
if [[ $("${pg[@]}" psql -XAt -v ON_ERROR_STOP=1 -c "SELECT 1 FROM pg_database WHERE datname='vane'") != 1 ]]; then
    "${pg[@]}" createdb vane
fi
password=$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')
VANE_DATABASE_URL='postgres://postgres@localhost/vane?host=/var/run/postgresql' \
    VANE_PG_RUNTIME_PASSWORD="$password" "${pg[@]}" vane migrate
export VANE_DATABASE_URL=postgres://vane_runtime@127.0.0.1/vane PGPASSWORD="$password"
export VANE_INTERNAL_BASE=http://vane:19798 VANE_PROXY_LISTEN=0.0.0.0:19797
export VANE_RESOLVER_LISTEN=0.0.0.0:19798 VANE_ADMIN_LISTEN=0.0.0.0:19799
gosu vane vane all &
app=$!
wait -n "$db" "$app"
exit 1
