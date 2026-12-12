#!/usr/bin/env bash
# A whole Nanode on this computer, for trying the `nanode` client by hand:
# the vendor fakes (the S3 bucket for capsules and Apple's push service
# among them), the dev Postgres, and a control plane whose sandboxes are
# local processes (no isolation). Every vendor is a fake. Local machines
# get a price, so `nanode usage` shows sandbox cost. The dev user's GitHub
# account is linked through the real linking flow against the fake GitHub,
# whose webhooks reach the control plane. Every key and secret is made at
# start. Ctrl-C (or SIGTERM) stops it all and removes what it made: the run
# directory and the database.
# Needs Postgres (see dev-db.sh), psql, curl, openssl and
# `npm ci --ignore-scripts` in harness/. scripts/setup.sh checks all that
# first and then runs this.
# Usage: [NANODE_MAX_SANDBOXES=n] scripts/dev-up.sh [port]
# Environment, for running a second stack beside the usual one:
#   NANODE_DEV_RUN  the run directory (default $TMPDIR/nanode-dev; at most 25
#                   characters: the daemons' sockets live under it). It is
#                   made afresh, readable by this user only; one that is a
#                   symbolic link or belongs to another user is refused.
#   NANODE_DEV_DB   the database's name in the dev Postgres (default nanode_dev)
set -euo pipefail

# A shell without job control starts `dev-up.sh &` with SIGINT ignored, and
# bash cannot trap a signal that was ignored when it started. Start again
# with SIGINT at its default, so Ctrl-C and `kill -INT` stop the stack.
sigint_ignored() {
  local mask
  mask="$(sed -n 's/^SigIgn:[[:space:]]*//p' "/proc/$$/status" 2>/dev/null)"
  [ -n "$mask" ] && (( (16#$mask >> 1) & 1 ))
}
if sigint_ignored && [ -z "${NANODE_DEV_REEXEC:-}" ]; then
  NANODE_DEV_REEXEC=1 exec env --default-signal=INT "$0" "$@"
fi

cd "$(dirname "$0")/.."

PORT="${1:-8080}"
EMAIL="dev@example.test"
PASSWORD="pw-dev"
RUN="${NANODE_DEV_RUN:-${TMPDIR:-/tmp}/nanode-dev}"
DB_NAME="${NANODE_DEV_DB:-nanode_dev}"
case "$RUN" in /?*/?*) ;; *) echo "NANODE_DEV_RUN must be an absolute path two levels deep or more" >&2; exit 2 ;; esac
# A daemon's socket is $RUN/sb/nanode-<thread>-<n>/var/lib/nanode/run/daemon.sock,
# and a socket's path may not be longer than 107 bytes.
if [ "${#RUN}" -gt 25 ]; then
  echo "the run directory $RUN is too long for the daemons' sockets (at most 25 characters):" >&2
  echo "set NANODE_DEV_RUN (or TMPDIR) to a shorter path, such as /tmp/nanode-dev" >&2
  exit 2
fi
[[ "$DB_NAME" =~ ^[a-z_][a-z0-9_]*$ ]] || { echo "NANODE_DEV_DB must be a plain lower-case name" >&2; exit 2; }
# The run directory holds the fakes' keys and the settings `setup.sh env`
# prints for eval: in a shared /tmp another user could have made it first.
# Nothing is read from it, deleted or written before this.
if [ -L "$RUN" ] || { [ -e "$RUN" ] && [ ! -O "$RUN" ]; }; then
  echo "the run directory $RUN is not a directory of this user's (another user, or a symbolic" >&2
  echo "link, is in its place): remove it, or set NANODE_DEV_RUN to a directory of your own" >&2
  exit 1
fi

# One stack per run directory: a second start would delete the first one's.
if [ -f "$RUN/dev-up.pid" ]; then
  other="$(cat "$RUN/dev-up.pid")"
  if kill -0 "$other" 2>/dev/null && grep -q 'dev-up' "/proc/$other/cmdline" 2>/dev/null; then
    echo "Nanode is already up (process $other, run directory $RUN):" >&2
    echo "use it (scripts/setup.sh env), or stop it with Ctrl-C in its terminal or kill $other." >&2
    exit 1
  fi
fi
if curl -s -o /dev/null "http://127.0.0.1:$PORT/"; then
  echo "something already listens on port $PORT; give another port" >&2
  exit 1
fi

[ -x harness/node_modules/.bin/pi ] || { echo "run: (cd harness && npm ci --ignore-scripts)" >&2; exit 1; }
cargo build -q -p nanode-fakes --bin nanode-fakes -p nanode-control --bin nanode-control \
  -p nanode-daemon --bin nanoded -p nanode-cli --bin nanode

# On exit: the services, then the sandboxes: each is a process group, and
# each of its daemons a session of its own that holds the agent, the
# desktop and the browser (meta.json lists them). Then the run directory
# and the database: nothing in them outlives the stack. Set before either
# is made, and it removes only what this run made.
pids=()
made_run=0
ADMIN_URL=""
stop() {
  set +e
  trap '' INT TERM
  [ ${#pids[@]} -gt 0 ] && kill "${pids[@]}" 2>/dev/null
  wait 2>/dev/null
  if [ "$made_run" = 1 ]; then
    for meta in "$RUN"/sb/*/meta.json; do
      for sid in $(grep -oE '"sid": *[0-9]+' "$meta" 2>/dev/null | grep -oE '[0-9]+$'); do
        pkill -KILL -s "$sid" 2>/dev/null
      done
      for pgid in $(grep -oE '"pgid": *[0-9]+' "$meta" 2>/dev/null | grep -oE '[0-9]+$'); do
        kill -KILL -- "-$pgid" 2>/dev/null
      done
    done
    stop_strays
  fi
  [ -n "$ADMIN_URL" ] && psql -q "$ADMIN_URL" -c "drop database if exists $DB_NAME with (force)" 2>/dev/null
  [ "$made_run" = 1 ] && rm -rf "$RUN"
  echo "Nanode stopped." >&2
  return 0
}
# What else is left of the sandboxes, with its process group: this user's
# processes whose HOME is a machine's home under $RUN/sb (the local
# provider gives every process of a machine that HOME, and it is
# inherited). Not by command line: an editor or a `tail` the user has open
# on a sandbox file has that path in its command line too.
stop_strays() {
  local p env pgid own
  own="$(ps -o pgid= -p $$ | tr -d ' ')"
  for p in /proc/[0-9]*; do
    p="${p#/proc/}"
    [ -O "/proc/$p" ] || continue
    env="$(tr '\0' '\n' 2>/dev/null <"/proc/$p/environ")" || continue
    case $'\n'"$env" in
      *$'\n'"HOME=$RUN/sb/"*)
        pgid="$(ps -o pgid= -p "$p" 2>/dev/null | tr -d ' ')"
        if [ -n "$pgid" ] && [ "$pgid" -gt 1 ] && [ "$pgid" != "$own" ]; then
          kill -- "-$pgid" 2>/dev/null
        else
          kill "$p" 2>/dev/null
        fi
        ;;
    esac
  done
}
trap stop EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Made afresh and private. Without -p, mkdir fails when something put a
# directory there since the check above.
rm -rf "$RUN"
mkdir -m 700 "$RUN" || { echo "could not make the run directory $RUN" >&2; exit 1; }
made_run=1
mkdir "$RUN/sb" "$RUN/bin"
echo $$ >"$RUN/dev-up.pid"

# A fresh database each time: the fakes make new users and keys each start.
ADMIN_URL="$(scripts/dev-db.sh start)"
DATABASE_URL="${ADMIN_URL%/*}/$DB_NAME"
export PGOPTIONS="-c client_min_messages=warning"
psql -q "$ADMIN_URL" -c "drop database if exists $DB_NAME with (force)" -c "create database $DB_NAME"
psql -q "$DATABASE_URL" -f supabase/local/auth.sql

# The fakes and the control plane (NANODE_BIND_ADDR below) listen on
# 127.0.0.1 only, so the fake sign-in (and its fixed password) and the
# unisolated sandboxes are reachable from this computer alone.
# The fake App sends browsers back to the control plane's linking page and
# posts its webhooks to it, signed with a secret the fakes make. Their
# output holds every key, so only this user may read it.
(umask 077 && : >"$RUN/fakes.env")
target/debug/nanode-fakes --host 127.0.0.1 --user "$EMAIL:$PASSWORD" --repo acme/web \
  --github-callback-url "http://127.0.0.1:$PORT/v1/github/callback" \
  --github-webhook-url "http://127.0.0.1:$PORT/v1/webhooks/github" >"$RUN/fakes.env" &
pids+=($!)
until grep -q '^NANODE_FAKES_INSTALLATIONS=' "$RUN/fakes.env" 2>/dev/null; do
  kill -0 "${pids[0]}" 2>/dev/null || { echo "the fakes did not start (their messages are above)" >&2; exit 1; }
  sleep 0.2
done
# Every NAME=value line: the S3_* settings of the fake bucket, the APNS_*
# settings of the fake push service, and the GitHub App's client secret and
# webhook secret included.
while IFS='=' read -r name value; do export "$name=$value"; done <"$RUN/fakes.env"
CRON_SHARED_SECRET="$(head -c 24 /dev/urandom | base64)"
(umask 077 && printf '%s\n' "$CRON_SHARED_SECRET" >"$RUN/cron-secret")
# $0.36 an hour for a local machine, running or paused, as the e2e tests use.
cat >"$RUN/rates.json" <<'EOF'
{ "providers": { "local": {
  "running": { "vcpu_hour": 0.36 }, "paused": { "disk_gib_hour": 0.36 },
  "sizes": { "local": { "vcpus": 1, "memory_gib": 1, "disk_gib": 1 } } } } }
EOF

# Threads on Anthropic's models run in Claude Code: the `claude` on PATH.
CLAUDE_BIN="$(command -v claude || true)"
[ -n "$CLAUDE_BIN" ] || echo "warning: no claude on PATH, so threads on Anthropic's models will not start" >&2

# Only the dev user may use this stack (NANODE_ALLOWED_USERS).
PORT="$PORT" NANODE_BIND_ADDR=127.0.0.1 PUBLIC_BASE_URL="http://127.0.0.1:$PORT" DATABASE_URL="$DATABASE_URL" \
  NANODE_ALLOWED_USERS="$EMAIL" \
  NANODE_SANDBOX_PROVIDER=local NANODE_ALLOW_INSECURE_LOCAL_PROVIDER=1 NANODE_SANDBOX_SIZE=local \
  NANODE_LOCAL_SANDBOX_ROOT="$RUN/sb" NANODE_LOCAL_DAEMON_BIN="$PWD/target/debug/nanoded" \
  NANODE_LOCAL_PI_BIN="$PWD/harness/node_modules/.bin/pi" NANODE_LOCAL_EXTENSION_DIR="$PWD/extensions/nanode" \
  NANODE_LOCAL_CLAUDE_BIN="$CLAUDE_BIN" \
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
# The operator holds no model key (decision 0033): the dev user connects
# the fake Anthropic's key as their own, as on the Models page.
access_token="$(sed -n 's/.*"access_token" *: *"\([^"]*\)".*/\1/p' "$NANODE_CONFIG_DIR/session.json")"
curl -sf -o /dev/null -X PUT -H "Authorization: Bearer $access_token" -H 'Content-Type: application/json' \
  --data-binary "{\"key\":\"$NANODE_FAKES_USER_ANTHROPIC_KEY\"}" "$NANODE_URL/v1/model-accounts/anthropic/api-key" ||
  { echo "connecting the dev user's Anthropic key failed" >&2; exit 1; }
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

# `nanode-dev-ci-fail <branch>` (in $RUN/bin): GitHub's signed webhook for
# a failed CI run on a branch of acme/web a thread pushed, at the commit it
# pushed, started by
# that push (`event` push, the head repository acme/web itself: a run from
# a fork or started by hand is ignored). The fake never ran that CI, so the
# trigger says the log could not be fetched.
cat >"$RUN/bin/nanode-dev-ci-fail" <<EOF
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
chmod 700 "$RUN/bin/nanode-dev-ci-fail"
ln -s bin/nanode-dev-ci-fail "$RUN/ci-fail" # its earlier name, which docs/ios-handoff.md uses

# What a second shell needs to use this stack (`scripts/setup.sh env`
# prints it): the client's settings, signed in as the dev user, and the
# client and the helpers above on PATH. The fake sign-in service's
# publishable key is in it, so only this user may read it.
(umask 077 && cat >"$RUN/env" <<EOF
export NANODE_URL=$NANODE_URL
export NANODE_CONFIG_DIR=$RUN/client
export SUPABASE_URL=$SUPABASE_URL
export SUPABASE_PUBLISHABLE_KEY=$SUPABASE_PUBLISHABLE_KEY
export PATH="$PWD/target/debug:$RUN/bin:\$PATH"
EOF
)

cat <<EOF

Nanode is up on $NANODE_URL (fake vendors; sandboxes are local processes
under $RUN/sb, with no isolation). Everything listens on 127.0.0.1 only;
anyone who can use this computer can use the stack, so keep it to yourself.
In another shell, from this directory:

  eval "\$(scripts/setup.sh env)"
  nanode run --repo acme/web 'Hello'

That sets NANODE_URL, NANODE_CONFIG_DIR (signed in as $EMAIL,
password $PASSWORD), SUPABASE_URL and SUPABASE_PUBLISHABLE_KEY, and puts
the client and nanode-dev-ci-fail on PATH. The fake model only acts on
scripted prompts: docs/getting-started.md has some to try, and
crates/nanode-fakes/src/anthropic.rs the script language.

Capsules go to the fake S3 at $S3_ENDPOINT. A thread sleeps after
idle_to_warm_secs (at least 60: nanode settings set idle_to_warm_secs 60)
and goes cold after warm_to_cold_secs (at least 3600). The reaper runs every
10 seconds by itself; to run it by hand:

  curl -X POST -H "Authorization: Bearer \$(cat $RUN/cron-secret)" $NANODE_URL/internal/cron/tick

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
the agent's commands run in; \`nanode term <thread>\` opens a terminal of
your own. Ctrl-] leaves it running; \`nanode term <thread> --terminal u1
--exec 'ls'\` types one line, prints until the output is quiet and leaves.
\`nanode files <thread> [path]\` and \`nanode diff <thread>\` read the
workspace of an active thread.

A secret: \`echo nanode-dummy-1 | nanode secrets set DEMO_KEY\`; a thread's
agent has \$DEMO_KEY when its machine next starts. Its events show
[redacted:DEMO_KEY]; terminals show the value (they are not scrubbed).

GitHub: $EMAIL is linked to the fake GitHub user acme (\`nanode github
repos\`). \`nanode github link\` links again: open its URL with the cookie
user_session=$GITHUB_SESSION (the fake's acme), and paste the link code
the last page shows. A CI failure: have a thread push a branch (for example
nanode/demo), then \`nanode-dev-ci-fail nanode/demo\` sends the signed
webhook of a failed run at the commit it pushed; the thread wakes (restored
if it was cold) with the failure as its input.

Ctrl-C stops everything.
EOF
wait
