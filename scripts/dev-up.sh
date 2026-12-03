#!/usr/bin/env bash
# A whole Nanode on this computer, for trying the `nanode` client by hand:
# the vendor fakes (the S3 bucket for capsules and Apple's push service
# among them), the dev Postgres, and a control plane whose sandboxes are
# local processes (no isolation). Every vendor is a fake. Local machines
# get a price, so `nanode usage` shows sandbox cost. Ctrl-C stops it all.
# Needs Postgres (see dev-db.sh), psql, curl and `npm ci --ignore-scripts`
# in harness/. Usage: [NANODE_MAX_SANDBOXES=n] scripts/dev-up.sh [port]
set -euo pipefail
cd "$(dirname "$0")/.."

PORT="${1:-8080}"
EMAIL="dev@example.test"
PASSWORD="pw-dev"
RUN="${TMPDIR:-/tmp}/nanode-dev"
DB_NAME="nanode_dev"

[ -x harness/node_modules/.bin/pi ] || { echo "run: (cd harness && npm ci --ignore-scripts)" >&2; exit 1; }
cargo build -q -p nanode-fakes --bin nanode-fakes -p nanode-control --bin nanode-control \
  -p nanode-daemon --bin nanoded -p nanode-cli --bin nanode
rm -rf "$RUN" && mkdir -p "$RUN/sb"

# A fresh database each time: the fakes make new users and keys each start.
ADMIN_URL="$(scripts/dev-db.sh start)"
DATABASE_URL="${ADMIN_URL%/*}/$DB_NAME"
export PGOPTIONS="-c client_min_messages=warning"
psql -q "$ADMIN_URL" -c "drop database if exists $DB_NAME with (force)" -c "create database $DB_NAME"
psql -q "$DATABASE_URL" -f supabase/local/auth.sql

# On exit: the services, then the sandboxes: each is a process group, and
# each of its daemons a session of its own that holds the agent, the
# desktop and the browser (meta.json lists them).
pids=()
stop() {
  kill "${pids[@]}" 2>/dev/null; wait 2>/dev/null
  for meta in "$RUN"/sb/*/meta.json; do
    for sid in $(grep -oE '"sid": *[0-9]+' "$meta" 2>/dev/null | grep -oE '[0-9]+$'); do
      pkill -KILL -s "$sid" 2>/dev/null
    done
    for pgid in $(grep -oE '"pgid": *[0-9]+' "$meta" 2>/dev/null | grep -oE '[0-9]+$'); do
      kill -KILL -- "-$pgid" 2>/dev/null
    done
  done
  for p in $(pgrep -f "$RUN/sb/"); do kill -- "-$(ps -o pgid= "$p" | tr -d ' ')" 2>/dev/null; done
  return 0
}
trap stop EXIT
trap 'exit 130' INT TERM

target/debug/nanode-fakes --user "$EMAIL:$PASSWORD" --repo acme/web >"$RUN/fakes.env" &
pids+=($!)
until grep -q '^NANODE_FAKES_INSTALLATIONS=' "$RUN/fakes.env" 2>/dev/null; do sleep 0.2; done
# Every NAME=value line: the S3_* settings of the fake bucket and the
# APNS_* settings of the fake push service included, so the control plane
# pushes to the fake.
while IFS='=' read -r name value; do export "$name=$value"; done <"$RUN/fakes.env"
CRON_SHARED_SECRET="$(head -c 24 /dev/urandom | base64)"
# $0.36 an hour for a local machine, running or paused, as the e2e tests use.
cat >"$RUN/rates.json" <<'EOF'
{ "providers": { "local": {
  "running": { "vcpu_hour": 0.36 }, "paused": { "disk_gib_hour": 0.36 },
  "sizes": { "local": { "vcpus": 1, "memory_gib": 1, "disk_gib": 1 } } } } }
EOF

PORT="$PORT" PUBLIC_BASE_URL="http://127.0.0.1:$PORT" DATABASE_URL="$DATABASE_URL" \
  NANODE_SANDBOX_PROVIDER=local NANODE_ALLOW_INSECURE_LOCAL_PROVIDER=1 NANODE_SANDBOX_SIZE=local \
  NANODE_LOCAL_SANDBOX_ROOT="$RUN/sb" NANODE_LOCAL_DAEMON_BIN="$PWD/target/debug/nanoded" \
  NANODE_LOCAL_PI_BIN="$PWD/harness/node_modules/.bin/pi" NANODE_LOCAL_EXTENSION_DIR="$PWD/extensions/nanode" \
  NANODE_RATES_FILE="$RUN/rates.json" NANODE_MAX_SANDBOXES="${NANODE_MAX_SANDBOXES:-0}" \
  DAEMON_TOKEN_SIGNING_KEY="$(head -c 32 /dev/urandom | base64)" \
  PROXY_TOKEN_SIGNING_KEY="$(head -c 32 /dev/urandom | base64)" \
  CRON_SHARED_SECRET="$CRON_SHARED_SECRET" \
  NO_PROXY="127.0.0.1,localhost" RUST_BACKTRACE=0 \
  target/debug/nanode-control &
pids+=($!)
until curl -sf "http://127.0.0.1:$PORT/healthz" >/dev/null; do
  kill -0 "${pids[1]}" 2>/dev/null || { echo "the control plane did not start" >&2; exit 1; }
  sleep 0.2
done

# The control plane does not create Supabase's users; link the dev user to
# the fake App's installation on acme.
USER_ID="${NANODE_FAKES_USERS#*:}"
INSTALLATION_ID="${NANODE_FAKES_INSTALLATIONS#*:}"
psql -q "$DATABASE_URL" -c "insert into auth.users (id, email) values ('$USER_ID', '$EMAIL') on conflict do nothing" \
  -c "insert into public.github_installations (installation_id, user_id, account_login)
      values ($INSTALLATION_ID, '$USER_ID', 'acme') on conflict do nothing"

cat <<EOF

Nanode is up (fake vendors; sandboxes are local processes under $RUN/sb).
In another shell:

  export NANODE_URL=http://127.0.0.1:$PORT
  export SUPABASE_URL=$SUPABASE_URL
  export SUPABASE_PUBLISHABLE_KEY=$SUPABASE_PUBLISHABLE_KEY
  export NANODE_CONFIG_DIR=$RUN/client
  target/debug/nanode login --email $EMAIL --password $PASSWORD
  target/debug/nanode run --repo acme/web 'Hello'

The fake model only acts on scripted prompts (crates/nanode-fakes/src/anthropic.rs).

Capsules go to the fake S3 at $S3_ENDPOINT. A thread sleeps after
idle_to_warm_secs (at least 60: nanode settings set idle_to_warm_secs 60)
and goes cold after warm_to_cold_secs (at least 3600). To run the reaper by
hand:

  curl -X POST -H "Authorization: Bearer $CRON_SHARED_SECRET" http://127.0.0.1:$PORT/internal/cron/tick

At most max_active_threads threads run at once (nanode settings set
max_active_threads 2); the rest wait, and \`nanode threads\` shows them as
waiting. \`nanode usage\` shows the account by thread (--from, --to: a date
or an RFC 3339 time) and \`nanode usage --thread <id>\` one thread.

Pushes go to the fake APNs at $APNS_BASE_URL (sandbox devices:
$APNS_SANDBOX_BASE_URL). A device is pushed to once it is registered
with PUT /v1/devices/<device id> and the body
{"apns_token": "<hex>", "environment": "production" or "sandbox",
"bundle_id": "$NANODE_FAKES_APNS_TOPIC"}.

The screen needs Xvfb, openbox, x11vnc, noVNC, xdotool, xprop, ffmpeg and a
Chromium on this computer (NANODE_LOCAL_CHROMIUM_BIN names one that is
not on PATH). \`nanode live-view <thread>\` prints a URL that shows the
thread's desktop in a browser, \`nanode control <thread> user\` lets
you type into it, and \`nanode artifacts <thread>\` lists what the agent
published; \`nanode artifact <thread> <id>\` downloads one.
Ctrl-C stops everything.
EOF
wait
