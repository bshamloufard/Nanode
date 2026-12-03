#!/usr/bin/env bash
# Start (or stop) a throwaway local Postgres for development and tests.
# It listens on 127.0.0.1:${NANODE_DEV_PG_PORT:-54329} with trust auth and is
# never meant to hold real data. Usage: scripts/dev-db.sh [start|stop|status|url]
set -euo pipefail

PORT="${NANODE_DEV_PG_PORT:-54329}"
DATA="${NANODE_DEV_PG_DATA:-${TMPDIR:-/tmp}/nanode-dev-pg}"
URL="postgres://postgres@127.0.0.1:${PORT}/postgres"

bindir() {
  if command -v pg_ctl >/dev/null 2>&1; then dirname "$(command -v pg_ctl)"; return; fi
  ls -d /usr/lib/postgresql/*/bin 2>/dev/null | sort -V | tail -1
}
BIN="$(bindir)"
[ -n "$BIN" ] || { echo "Postgres server binaries not found (install postgresql)" >&2; exit 1; }

# Postgres refuses to run as root; drop to the postgres user when we are root.
run() {
  if [ "$(id -u)" = "0" ]; then runuser -u postgres -- "$@"; else "$@"; fi
}

case "${1:-start}" in
  start)
    if [ ! -s "$DATA/PG_VERSION" ]; then
      mkdir -p "$DATA"
      [ "$(id -u)" = "0" ] && chown postgres "$DATA"
      run "$BIN/initdb" -D "$DATA" -U postgres -A trust -E UTF8 >/dev/null
    fi
    if ! run "$BIN/pg_ctl" -D "$DATA" status >/dev/null 2>&1; then
      run "$BIN/pg_ctl" -D "$DATA" -w -l "$DATA/server.log" \
        -o "-p $PORT -c listen_addresses=127.0.0.1 -c unix_socket_directories='' -c fsync=off -c max_connections=300" start >/dev/null
    fi
    echo "$URL"
    ;;
  stop)   run "$BIN/pg_ctl" -D "$DATA" -m fast stop ;;
  status) run "$BIN/pg_ctl" -D "$DATA" status ;;
  url)    echo "$URL" ;;
  *) echo "usage: $0 [start|stop|status|url]" >&2; exit 2 ;;
esac
