#!/usr/bin/env bash
# Runs the commands of the "Try it" section of docs/getting-started.md (or
# the Markdown file given as the argument), as written, and checks what each
# block prints. The commands and the expected results come from the guide
# itself: every ```sh block in that section must follow an HTML
# comment (invisible when the Markdown is rendered) of this form:
#
#   <!-- check-readme
#   expect: text the block's output must contain (one or more lines)
#   timeout: seconds (default 120)
#   background: yes    the block keeps running (it starts the stack)
#   ready: a command that succeeds once a background block is ready
#   -->
#
# Blocks run in order in one bash process, so a variable set in one block is
# there in the next, as in the reader's terminal. A block fails when any of
# its commands fails, when it runs past its timeout, or when its output
# (terminal escape sequences removed) lacks an expected line. The check fails
# on the first failing block, and when the section has no blocks or a block
# with no comment.
#
# At the end it stops the stack with SIGINT, as Ctrl-C would, and checks it
# went. It removes the files the guide's commands left in the repository:
# a new untracked file is removed only when a block names it (as
# `-o change.mp4` does); anything else made meanwhile is kept.
#
# Usage: scripts/check-readme.sh [file.md]
# Environment: NANODE_DEV_PORT (default: the first free port from 8150),
#   CHECK_README_KEEP=1 keeps its work directory.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"
DOC="${1:-docs/getting-started.md}"
[ -f "$DOC" ] || { echo "check-readme: no $DOC" >&2; exit 1; }

WORK="$(mktemp -d "${TMPDIR:-/tmp}/check-readme.XXXXXX")"
# The stack's own run directory and database, apart from any other stack on
# this computer. The path is short: the daemons' sockets live under it.
NANODE_DEV_RUN="$(mktemp -d /tmp/nk.XXXXXX)"
export NANODE_DEV_RUN
trap 'rm -rf "$WORK" "$NANODE_DEV_RUN"' EXIT
export NANODE_DEV_DB="nanode_check_$$"
if [ -z "${NANODE_DEV_PORT:-}" ]; then
  for p in $(seq 8150 8199); do
    curl -s -o /dev/null --max-time 1 "http://127.0.0.1:$p/" || { NANODE_DEV_PORT=$p; break; }
  done
fi
export NANODE_DEV_PORT

# ---- Extract the blocks -------------------------------------------------

# Writes $WORK/block-N.sh and $WORK/block-N.meta for each block of the
# section whose heading starts "## Try it"; prints the number of blocks, or
# an error naming the line of a block that has no comment.
awk -v dir="$WORK" '
  /^## / { insec = ($0 ~ /^## Try it/) ; next }
  !insec { next }
  incomment {
    if ($0 ~ /^-->/) { incomment = 0; pending = 1; close(meta); next }
    print > meta; next
  }
  /^<!-- check-readme/ { incomment = 1; meta = dir "/block-" (n + 1) ".meta"; printf "" > meta; next }
  infence {
    if ($0 ~ /^```/) { infence = 0; close(file); next }
    print > file; next
  }
  /^```(sh|bash|shell)/ {
    if (!pending) { printf "line %d: a shell block with no check-readme comment before it\n", NR > "/dev/stderr"; bad = 1 }
    n++; file = dir "/block-" n ".sh"; printf "" > file
    pending = 0; infence = 1; next
  }
  /^```/ { other = !other; next }
  END { if (bad) exit 1; print n + 0 }
' "$DOC" >"$WORK/count" || { echo "check-readme: $DOC has a shell block without a check comment" >&2; exit 1; }
N="$(cat "$WORK/count")"
if [ "$N" = 0 ]; then
  echo "check-readme: $DOC has no checked blocks in a \"## Try it\" section" >&2
  exit 1
fi

meta() { # meta <n> <key>: the values of key in block n's comment, one per line
  sed -n "s/^$2: *//p" "$WORK/block-$1.meta"
}

# ---- Generate the runner ------------------------------------------------

# One bash process runs every block with `source`, so variables carry over.
# The ERR trap counts failed commands without leaving the shell.
R="$WORK/runner.sh"
{
  echo 'set -E -o pipefail'
  echo '__fails=0'
  echo 'trap '\''echo "check-readme: command failed (exit $?): $BASH_COMMAND"; __fails=$((__fails + 1))'\'' ERR'
  echo 'strip() { sed -E '\''s/\x1b\][^\x07]*\x07//g; s/\x1b\[[0-9;?]*[ -\/]*[@-~]//g; s/\x1b[()][0-9A-Za-z]//g; s/\x1b[=>]//g; s/\r//g'\''; }'
  for i in $(seq 1 "$N"); do
    timeout="$(meta "$i" timeout | head -1)"
    timeout="${timeout:-120}"
    first="$(grep -m1 -v '^[[:space:]]*\(#.*\)\{0,1\}$' "$WORK/block-$i.sh" || true)"
    printf 'echo; echo "== block %d: %s"\n' "$i" "$(printf '%s' "$first" | cut -c1-70 | sed 's/[\\"$`]/\\&/g')"
    printf '__fails=0\n'
    printf '( sleep %s; echo "check-readme: block %d took longer than %s s"; kill -TERM $$ ) & __watch=$!\n' "$timeout" "$i" "$timeout"
    if [ "$(meta "$i" background | head -1)" = yes ]; then
      ready="$(meta "$i" ready | head -1)"
      [ -n "$ready" ] || { echo "check-readme: block $i is in the background but names no ready command" >&2; exit 1; }
      # A process group of its own, so that the end can send it SIGINT as
      # Ctrl-C sends one to a terminal's foreground group.
      printf 'setsid bash -c '\''source "$1"'\'' bash "%s/block-%d.sh" > "%s/out-%d" 2>&1 < /dev/null &\n' "$WORK" "$i" "$WORK" "$i"
      printf 'echo $! > "%s/background.pid"\n' "$WORK"
      printf 'until { %s; } > /dev/null 2>&1; do\n' "$ready"
      printf '  kill -0 $(cat "%s/background.pid") 2>/dev/null || { echo "check-readme: block %d stopped:"; strip < "%s/out-%d" | tail -30; exit 1; }\n' "$WORK" "$i" "$WORK" "$i"
      printf '  sleep 2\ndone\n'
    else
      printf '{ source "%s/block-%d.sh"; } > "%s/out-%d" 2>&1 < /dev/null\n' "$WORK" "$i" "$WORK" "$i"
    fi
    printf 'kill $__watch 2>/dev/null || true; wait $__watch 2>/dev/null || true\n'
    printf 'strip < "%s/out-%d" | tee "%s/clean-%d" | cut -c1-160 | sed "s/^/   | /"\n' "$WORK" "$i" "$WORK" "$i"
    printf '[ "$__fails" = 0 ] || { echo "FAIL block %d: a command failed"; exit 1; }\n' "$i"
    while IFS= read -r want; do
      [ -n "$want" ] || continue
      q="$(printf '%s' "$want" | sed "s/'/'\\\\''/g")"
      printf "grep -qF -- '%s' \"%s/clean-%d\" || { echo \"FAIL block %d: no line with: %s\"; exit 1; }\n" \
        "$q" "$WORK" "$i" "$i" "$(printf '%s' "$want" | sed 's/[\\"$`]/\\&/g')"
    done < <(meta "$i" expect)
    printf 'echo "ok   block %d"\n' "$i"
  done
  echo 'echo; echo "all blocks passed"'
} >"$R"

# ---- Run ----------------------------------------------------------------

# The untracked files in the repository before the run, and every word the
# guide's blocks hold: at the end, only a new file that a block names (as
# `-o change.mp4` does) is removed. A file someone else makes meanwhile is
# kept. Names are read NUL-separated, never split or globbed.
declare -A before=() named=()
while IFS= read -r -d '' f; do before["$f"]=1; done < <(git ls-files -z --others --exclude-standard)
while IFS= read -r -d '' word; do
  [ -n "$word" ] && named["$word"]=1
done < <(cat "$WORK"/block-*.sh | tr -s ' \t\n;&|<>()"`'"'" '\000')

# Stop the stack (SIGINT to its process group, as Ctrl-C) and whatever else
# the runner started.
stop_all() {
  local group
  group="$(cat "$WORK/background.pid" 2>/dev/null || true)"
  if [ -n "$group" ] && kill -0 -- "-$group" 2>/dev/null; then
    kill -INT -- "-$group" 2>/dev/null || true
    for _ in $(seq 1 60); do kill -0 -- "-$group" 2>/dev/null || break; sleep 1; done
    if kill -0 -- "-$group" 2>/dev/null; then
      echo "check-readme: the stack did not stop on SIGINT within 60 s" >&2
      kill -TERM -- "-$group" 2>/dev/null || true
      sleep 5
      stopped_cleanly=0
    fi
  fi
  [ -n "${runner_pid:-}" ] && kill -TERM -- "-$runner_pid" 2>/dev/null || true
}
cleanup() {
  stop_all
  # Files the guide's commands left in the repository: new, and named by
  # a block.
  local f
  while IFS= read -r -d '' f; do
    [ -z "${before[$f]+x}" ] && [ -n "${named[$f]+x}" ] || continue
    echo "check-readme: removing $f, left by the guide's commands"
    rm -f -- "$ROOT/$f"
  done < <(cd "$ROOT" && git ls-files -z --others --exclude-standard)
  rm -rf "$NANODE_DEV_RUN"
  if [ "${CHECK_README_KEEP:-}" = 1 ]; then echo "check-readme: kept $WORK"; else rm -rf "$WORK"; fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM

echo "check-readme: $N blocks from $DOC; the stack on port $NANODE_DEV_PORT, run directory $NANODE_DEV_RUN"
stopped_cleanly=1
status=0
setsid bash "$R" &
runner_pid=$!
wait "$runner_pid" || status=$?

stack_pid="$(cat "$WORK/background.pid" 2>/dev/null || true)"
stop_all
if [ -n "$stack_pid" ]; then
  if [ "$stopped_cleanly" = 1 ] && [ ! -e "$NANODE_DEV_RUN" ]; then
    echo "ok   the stack stopped on SIGINT and removed its run directory"
  else
    echo "FAIL the stack did not stop cleanly on SIGINT"
    status=1
  fi
fi
[ "$status" = 0 ] && echo "check-readme: passed" || echo "check-readme: FAILED"
exit "$status"
