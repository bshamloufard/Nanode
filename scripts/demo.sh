#!/usr/bin/env bash
# The product flow end to end on the fake stack, with the `nanode` client
# standing in for the phone, printed as a readable transcript: sign-in and
# GitHub, a secret, a thread that opens a pull request, the shared
# terminal, sleep, a failing CI run that wakes the thread and gets a fix,
# a video of a change, and what it all cost. It starts its own stack
# (scripts/setup.sh), apart from any other on this computer, and stops it
# at the end, or when it is stopped itself (Ctrl-C, SIGTERM or SIGHUP),
# removing its files either way. Terminal escape sequences are removed
# from what it shows, and credentials in URLs are replaced by <credential>.
#
# Usage: scripts/demo.sh > transcript.txt
#        scripts/demo.sh --help
# Environment: NANODE_DEV_PORT (default: the first free port from 8200),
#   NANODE_DEMO_VIDEO_OUT (a path to copy the agent's video to).
set -euo pipefail
cd "$(dirname "$0")/.."

if [ $# -gt 0 ]; then
  case "$1" in
    -h | --help) awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown argument: $1 (scripts/demo.sh takes none; see scripts/demo.sh --help)" >&2; exit 2 ;;
  esac
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/nanode-demo.XXXXXX")"
# The stack's run directory is short: the daemons' sockets live under it.
NANODE_DEV_RUN="$(mktemp -d /tmp/nd.XXXXXX)"
export NANODE_DEV_RUN NANODE_DEV_DB="nanode_demo_$$"
if [ -z "${NANODE_DEV_PORT:-}" ]; then
  for p in $(seq 8200 8249); do
    curl -s -o /dev/null --max-time 1 "http://127.0.0.1:$p/" || { NANODE_DEV_PORT=$p; break; }
  done
fi
export NANODE_DEV_PORT

# ---- Showing things -----------------------------------------------------

clean() {
  sed -E 's/\x1b\][^\x07]*\x07//g; s/\x1b\[[0-9;?]*[ -\/]*[@-~]//g; s/\x1b[()][0-9A-Za-z]//g; s/\x1b[=>]//g; s/\r//g' \
    | sed -E 's#(https?://[^ ]*/)[0-9a-f]{32,}/[0-9a-f]{32,}/#\1<credential>/#; s#([?&](path|token)=)[^& ]*#\1<credential>#g' \
    | cut -c1-200
}
say() { printf '\n### %s\n\n' "$*"; }
# show <command line>: print it, run it, print its output.
show() {
  printf '$ %s\n' "$1"
  eval "$1" 2>&1 | clean
  printf '\n'
}
# wait_for <what> <seconds> <condition>
wait_for() {
  local what="$1" limit="$2" cond="$3" start=$SECONDS
  printf '(waiting until %s)\n' "$what"
  until eval "$cond" >/dev/null 2>&1; do
    (( SECONDS - start < limit )) || { echo "demo: gave up waiting until $what" >&2; exit 1; }
    sleep 2
  done
  printf '(%d s later)\n\n' "$((SECONDS - start))"
}
thread_id() { nanode threads | grep -w "$1" | grep -oE '[0-9a-f-]{36}' | head -1; }

# ---- The stack ----------------------------------------------------------

stop() {
  trap '' INT TERM HUP
  if [ -n "${group:-}" ] && kill -0 -- "-$group" 2>/dev/null; then
    kill -INT -- "-$group" 2>/dev/null || true
    for _ in $(seq 1 60); do kill -0 -- "-$group" 2>/dev/null || break; sleep 1; done
    kill -TERM -- "-$group" 2>/dev/null || true
  fi
  rm -rf "$WORK" "$NANODE_DEV_RUN"
}
trap stop EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

cat <<EOF
Nanode demo on the fake stack: the nanode command-line client stands in for
the phone. Every vendor is a fake (model, GitHub, Supabase, storage, push);
the fake model follows the script in each prompt. Sandboxes are local
processes. Nothing here touched a real service. The secret is a dummy.
Commit $(git rev-parse --short HEAD), $(date -u +%Y-%m-%d).
EOF
if [ "$(id -u)" = 0 ]; then
  echo "Run as root, so the agent's processes run as root too (the warning event"
  echo "below); in the sandbox image they run as the unprivileged user agent."
fi

say "Start everything (scripts/setup.sh)"
echo "(building and starting; the stack's own log is not shown)"
setsid scripts/setup.sh >"$WORK/stack.log" 2>&1 </dev/null &
group=$!
start=$SECONDS
until scripts/setup.sh env >/dev/null 2>&1; do
  kill -0 "$group" 2>/dev/null || { echo "demo: the stack did not start:" >&2; tail -30 "$WORK/stack.log" >&2; exit 1; }
  (( SECONDS - start < 3600 )) || { echo "demo: the stack took over an hour to start" >&2; exit 1; }
  sleep 2
done
eval "$(scripts/setup.sh env)"
echo "(up after $((SECONDS - start)) s)"

say "Signed in; the GitHub account was linked at start through the linking page"
show 'nanode whoami'
show 'nanode github repos'

say "A secret for the agents (a dummy value)"
show 'echo nanode-dummy-demo-key-0001 | nanode secrets set DEMO_KEY'
show 'nanode secrets'

say "A thread: the agent commits on a branch, pushes it and opens a pull request"
PR_PROMPT='Add a feature on a branch and open a pull request.

[[nanode-fake-script
1:
bash: git checkout -q -b nanode/demo && echo feature > feature.txt && git add feature.txt && git commit -qm "Add the feature" && git push -q origin nanode/demo
2:
tool: open_pull_request {"title": "Add the feature", "body": "Adds feature.txt."}
3:
bash: echo "the key is $DEMO_KEY"
4:
say: Opened the pull request.
5:
say: CI failed; fixing it.
bash: echo fixed >> feature.txt && git commit -qam "Fix the test" && git push -q origin nanode/demo
6:
say: Pushed the fix.
]]'
show 'nanode run --repo acme/web --title pr-demo "$PR_PROMPT"'
T="$(thread_id pr-demo)"
show 'nanode artifacts $T'
show 'nanode diff $T'

say "The shared terminal: the agent's shell (not scrubbed: it is your own screen), then one of your own"
show "nanode term \$T --terminal agent --exec 'echo \"typed by you: \${DEMO_KEY:0:12}...\"'"
show "nanode term \$T --exec 'git log --oneline | cat'"

say "Sleep: a thread idle for a minute is paused (warm)"
show 'nanode settings set idle_to_warm_secs 60'
wait_for "the thread is warm" 300 'nanode threads | grep -w pr-demo | grep -q warm'
show 'nanode threads'

say "A failing CI run on the pushed commit (GitHub's signed webhook) wakes the thread, which pushes a fix"
show 'nanode-dev-ci-fail nanode/demo'
wait_for "the agent has pushed the fix" 300 "nanode events \$T | grep -q '^agent: Pushed the fix'"
show 'nanode events $T | tail -14'
show "nanode term \$T --exec 'git log --oneline origin/nanode/demo | cat'"

say "A video: the agent records its screen while it changes a page"
VIDEO_PROMPT='Make the status page say the change is done, and send me a video of it.

[[nanode-fake-script
1:
bash: echo "<body style=background:#c01010><h1>Before the change</h1>" > status.html
| nohup python3 -m http.server 8518 --bind 127.0.0.1 > /dev/null 2>&1 &
| echo $! > .server.pid && sleep 1
2:
tool: record_screen {"action": "start"}
3:
tool: browser_open {"url": "http://127.0.0.1:8518/status.html"}
4:
bash: sleep 1 && sed -i "s/#c01010/#10a010/; s/Before/After/" status.html
5:
tool: browser_open {"url": "http://127.0.0.1:8518/status.html"}
6:
bash: sleep 1
7:
tool: record_screen {"action": "stop", "title": "The status page after the change"}
8:
bash: kill $(cat .server.pid) && rm .server.pid
9:
say: The page says the change is done; the video shows it.
]]'
show 'nanode run --repo acme/web --title video-demo "$VIDEO_PROMPT"'
V="$(thread_id video-demo)"
show 'nanode artifacts $V'
show "nanode artifact \$V \$(nanode artifacts \$V | grep -w video | cut -d' ' -f1) -o $WORK/change.mp4"
show "ffprobe -v error -show_entries stream=codec_name,width,height,duration -of compact $WORK/change.mp4"
show 'nanode live-view $V'
if [ -n "${NANODE_DEMO_VIDEO_OUT:-}" ]; then cp "$WORK/change.mp4" "$NANODE_DEMO_VIDEO_OUT"; fi

say "What it cost (fake prices: the model's from its price table, a local machine at \$0.36 an hour), and a monthly budget of \$50"
show 'nanode usage'
show 'nanode settings set monthly_budget_usd_micros 50000000'
show 'nanode settings get monthly_budget_usd_micros'

say "Stop everything (Ctrl-C, here SIGINT to the stack's process group)"
kill -INT -- "-$group"
for _ in $(seq 1 60); do kill -0 -- "-$group" 2>/dev/null || break; sleep 1; done
if kill -0 -- "-$group" 2>/dev/null; then echo "demo: the stack did not stop" >&2; exit 1; fi
group=
tail -1 "$WORK/stack.log" | clean
