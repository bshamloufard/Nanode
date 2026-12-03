#!/usr/bin/env bash
# A whole Nanode on this computer, for trying the `nanode` client by hand:
# the vendor fakes (the S3 bucket for capsules and Apple's push service
# among them), the dev Postgres, and a control plane whose sandboxes are
# local processes (no isolation). Every vendor is a fake. Local machines
# get a price, so `nanode usage` shows sandbox cost. The dev user's GitHub
# account is linked through the real linking flow against the fake GitHub,
# whose webhooks reach the control plane. Every key and secret is made at
# start. Ctrl-C stops it all.
# Needs Postgres (see dev-db.sh), psql, curl, openssl and
# `npm ci --ignore-scripts` in harness/.
# Usage: [NANODE_MAX_SANDBOXES=n] scripts/dev-up.sh [port]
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

# The fake App sends browsers back to the control plane's linking page and
# posts its webhooks to it, signed with a secret the fakes make. Their
# output holds every key, so only this user may read it.
(umask 077 && : >"$RUN/fakes.env")
target/debug/nanode-fakes --user "$EMAIL:$PASSWORD" --repo acme/web \
  --github-callback-url "http://127.0.0.1:$PORT/v1/github/callback" \
  --github-webhook-url "http://127.0.0.1:$PORT/v1/webhooks/github" >"$RUN/fakes.env" &
pids+=($!)
until grep -q '^NANODE_FAKES_INSTALLATIONS=' "$RUN/fakes.env" 2>/dev/null; do sleep 0.2; done
# Every NAME=value line: the S3_* settings of the fake bucket, the APNS_*
# settings of the fake push service, and the GitHub App's client secret and
# webhook secret included.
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
  SECRETS_ENCRYPTION_KEY="$(head -c 32 /dev/urandom | base64)" \
  CRON_SHARED_SECRET="$CRON_SHARED_SECRET" \
  NO_PROXY="127.0.0.1,localhost" RUST_BACKTRACE=0 \
  target/debug/nanode-control &
pids+=($!)
until curl -sf "http://127.0.0.1:$PORT/healthz" >/dev/null; do
  kill -0 "${pids[1]}" 2>/dev/null || { echo "the control plane did not start" >&2; exit 1; }
  sleep 0.2
done

# The control plane does not create Supabase's users: the dev user's row,
# as Supabase would hold it.
USER_ID="${NANODE_FAKES_USERS#*:}"
psql -q "$DATABASE_URL" -c "insert into auth.users (id, email) values ('$USER_ID', '$EMAIL') on conflict do nothing"

# Sign the dev user in, and link their GitHub account through the real
# flow: `nanode github link` prints the URLs; a browser signed in as the
# fake's GitHub user acme (admin of acme/web) opens the install page and is
# sent back to the linking page, which shows a link code; the client reads
# the code and finishes the link.
export NANODE_URL="http://127.0.0.1:$PORT" NANODE_CONFIG_DIR="$RUN/client"
nanode() { target/debug/nanode "$@"; }
nanode login --email "$EMAIL" --password "$PASSWORD" >/dev/null
GITHUB_SESSION="${NANODE_FAKES_GITHUB_USERS##*:}"
coproc LINK { nanode github link --json; }
link_pid=$LINK_PID
read -r urls <&"${LINK[0]}"
install_url="$(printf '%s' "$urls" | sed -n 's/.*"url":"\([^"]*\)".*/\1/p')"
callback="$(curl -s -o /dev/null -w '%{redirect_url}' -H "Cookie: user_session=$GITHUB_SESSION" "$install_url")"
link_code="$(curl -s "$callback" | sed -n 's/.*<code id="link-code">\([A-Za-z0-9_-]*\)<\/code>.*/\1/p')"
printf '%s\n' "$link_code" >&"${LINK[1]}"
wait "$link_pid" || { echo "linking the dev user's GitHub account failed" >&2; exit 1; }
nanode github repos | grep -q 'acme/web' || { echo "acme/web is not linked" >&2; exit 1; }

# `$RUN/ci-fail <branch>`: GitHub's signed webhook for a failed CI run on a
# branch of acme/web a thread pushed, at the commit it pushed, started by
# that push (`event` push, the head repository acme/web itself: a run from
# a fork or started by hand is ignored). The fake never ran that CI, so the
# trigger says the log could not be fetched.
cat >"$RUN/ci-fail" <<EOF
#!/usr/bin/env bash
set -euo pipefail
branch="\${1:?usage: \$0 <branch>}"
secret="\$(sed -n 's/^GITHUB_WEBHOOK_SECRET=//p' "$RUN/fakes.env")"
installation="\$(sed -n 's/^NANODE_FAKES_INSTALLATIONS=acme://p' "$RUN/fakes.env")"
repo_id="\$(sed -n 's/^NANODE_FAKES_REPOS=.*acme\/web:\([0-9]*\).*/\1/p' "$RUN/fakes.env")"
sha="\$(psql -tA "$DATABASE_URL" -v branch="\$branch" <<'SQL'
select head_sha from thread_watches where repo_full_name = 'acme/web' and branch = :'branch' limit 1
SQL
)"
[ -n "\$sha" ] || { echo "no thread pushed \$branch" >&2; exit 1; }
run=\$((RANDOM * 32768 + RANDOM))
body="\$(printf '{"action":"completed","installation":{"id":%s},"repository":{"id":%s,"full_name":"acme/web"},"workflow_run":{"id":%s,"run_attempt":1,"name":"CI","event":"push","head_repository":{"id":%s,"full_name":"acme/web"},"head_branch":"%s","head_sha":"%s","conclusion":"failure","html_url":"https://github.example/acme/web/actions/runs/%s"}}' "\$installation" "\$repo_id" "\$run" "\$repo_id" "\$branch" "\$sha" "\$run")"
signature="\$(printf '%s' "\$body" | openssl dgst -sha256 -hmac "\$secret" | sed 's/^.* //')"
curl -s -w ' %{http_code}\n' -H 'Content-Type: application/json' -H 'X-GitHub-Event: workflow_run' \\
  -H "X-GitHub-Delivery: dev-\$run" -H "X-Hub-Signature-256: sha256=\$signature" \\
  --data-binary "\$body" "$NANODE_URL/v1/webhooks/github"
EOF
chmod 700 "$RUN/ci-fail"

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

A terminal: \`nanode term <thread> --terminal agent\` attaches to the shell
the agent's commands run in (you see them as they run, and what you type
there the agent's next command sees); \`nanode term <thread>\` opens a
terminal of your own. Ctrl-] leaves it running; \`nanode term <thread>
--terminal u1\` attaches again, and \`nanode term <thread> --terminal u1
--exec 'ls'\` types one line, prints until the output is quiet and leaves.
\`nanode files <thread> [path]\` and \`nanode diff <thread>\` read the
workspace of an active thread.

A secret: \`echo sk-ant-fake-123 | nanode secrets set DEMO_KEY\`, then a
thread's agent has \$DEMO_KEY when its machine next starts (a terminal opened
from now on has it at once). The fake model runs what a script in the
prompt says:

  target/debug/nanode run --repo acme/web "\$(printf 'Show it.\n[[nanode-fake-script\n1:\nbash: echo \$DEMO_KEY\n]]\n')"

The thread's events show [redacted:DEMO_KEY]; the agent terminal shows the
value itself (terminals are not scrubbed). \`nanode secrets\` lists the
names.

GitHub: $EMAIL is linked to the fake GitHub user acme (\`nanode github
repos\`). \`nanode github link\` links again: open its URL with the cookie
user_session=$GITHUB_SESSION (the fake's acme), and paste the link code
the last page shows. A CI failure: have a thread push a branch (for example
nanode/demo), then

  $RUN/ci-fail nanode/demo

sends the signed webhook of a failed run at the commit it pushed; the thread
wakes (restored if it was cold) with the failure as its input. The fake model
answers only scripts, so the agent says it has none.
Ctrl-C stops everything.
EOF
wait
