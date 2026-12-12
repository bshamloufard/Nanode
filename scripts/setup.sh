#!/usr/bin/env bash
# The one command to run Nanode on this computer.
#
#   scripts/setup.sh [--port N]   No .env: check what the build and the stack
#                                 need, install the harness's packages, then
#                                 run the whole system on fakes
#                                 (scripts/dev-up.sh). Ctrl-C stops it.
#   scripts/setup.sh --fake       The same, even when a .env exists.
#   scripts/setup.sh env          Print the shell settings for the stack that
#                                 is up: eval "$(scripts/setup.sh env)".
#   scripts/setup.sh [--start]    With a .env: check it with
#                                 `nanode-control --check-config` and say
#                                 what is missing; --start then starts the
#                                 control plane against the real services.
#
# It installs nothing system-wide: for each missing program it says how to
# install it. It never prints or writes a secret.
#
# .env is read, never run as shell. Each line is blank, a comment (its
# first character other than a space is #) or NAME=value: NAME is
# letters, digits and _, not starting with a digit, with nothing before it
# (no `export`) and nothing around the =. The value is either written as
# it is, with no space, tab, quote or # in it, or wrapped in one pair of
# double or single quotes on that line, with no quote of the same kind
# inside. Nothing in a value is expanded or unescaped: $ stays $, and \n
# stays two characters (the control plane reads \n in its PEM keys as a
# newline). A value never spans lines; a carriage return at a line's end
# is ignored. The control plane gets exactly these values, and the same
# lines pasted into Railway's raw editor give the same ones (it removes
# one pair of quotes too). A line that is none of these stops the script,
# which names it by its number and the kind of thing wrong with it (such as
# "space around the =" or "unbalanced quotes"), never by its content.
#
# Environment:
#   NANODE_DEV_PORT     the fake stack's port (default 8080; --port wins)
#   NANODE_DEV_RUN, NANODE_DEV_DB
#                       where the fake stack keeps its files and its
#                       database's name (see scripts/dev-up.sh)
#   NANODE_CONTROL_BIN  the control plane binary for the .env path (default:
#                       target/debug/nanode-control, built here)
set -euo pipefail
cd "$(dirname "$0")/.."

PORT="${NANODE_DEV_PORT:-8080}"
RUN="${NANODE_DEV_RUN:-${TMPDIR:-/tmp}/nanode-dev}"
mode=auto
start=0
while [ $# -gt 0 ]; do
  case "$1" in
    env) mode=env ;;
    --fake) mode=fake ;;
    --start) start=1 ;;
    --port) PORT="${2:?--port needs a number}"; shift ;;
    --port=*) PORT="${1#--port=}" ;;
    -h | --help) awk 'NR > 1 && /^set -euo/ { exit } NR > 1' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown argument: $1 (see scripts/setup.sh --help)" >&2; exit 2 ;;
  esac
  shift
done
[[ "$PORT" =~ ^[0-9]+$ ]] || { echo "the port must be a number" >&2; exit 2; }

# ---- `env`: the settings of the fake stack that is up --------------------

# Whether the run directory is this user's own, and not a symbolic link:
# in a shared /tmp another user could have made it, and what `env` prints
# from it is run with eval.
own_run_dir() {
  [ ! -L "$RUN" ] && [ -d "$RUN" ] && [ -O "$RUN" ]
}

# The process of the fake stack that is up in $RUN, if any.
stack_pid() {
  local pid
  own_run_dir || return 0
  pid="$(cat "$RUN/dev-up.pid" 2>/dev/null || true)"
  [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null && grep -q 'dev-up' "/proc/$pid/cmdline" 2>/dev/null && echo "$pid"
}

if [ "$mode" = env ]; then
  if { [ -e "$RUN" ] || [ -L "$RUN" ]; } && ! own_run_dir; then
    echo "refusing: the run directory $RUN is not a directory of this user's (another user," >&2
    echo "or a symbolic link, is in its place); nothing in it is printed" >&2
    exit 1
  fi
  if [ -n "$(stack_pid)" ] && [ -f "$RUN/env" ] && [ ! -L "$RUN/env" ] && [ -O "$RUN/env" ]; then
    cat "$RUN/env"
    exit 0
  fi
  echo "Nanode is not up (no stack in $RUN): start it with scripts/setup.sh" >&2
  exit 1
fi

# ---- Prerequisites ------------------------------------------------------

missing=0
need() { # need <what> <how to install>
  echo "missing: $1" >&2
  echo "  install: $2" >&2
  missing=1
}
have() { command -v "$1" >/dev/null 2>&1; }

check_common() {
  have git || need "git" "your distribution's git package (Debian/Ubuntu: sudo apt-get install git)"
  have curl || need "curl" "sudo apt-get install curl (or your distribution's curl package)"

  local want
  want="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)"
  if ! have cargo; then
    need "Rust $want (cargo)" "rustup from https://rustup.rs; it installs $want for this repository by itself"
  else
    local got
    got="$(rustc --version 2>/dev/null | awk '{print $2}' || true)"
    if [ "$got" != "$want" ]; then
      if have rustup; then
        need "Rust $want (this shell has ${got:-none})" "rustup toolchain install $want"
      else
        need "Rust $want (this shell has ${got:-none})" "rustup from https://rustup.rs (it reads rust-toolchain.toml)"
      fi
    fi
  fi
  have cc || need "a C compiler and linker (cc), for Rust's build" "sudo apt-get install build-essential"
}

check_fake_stack() {
  have openssl || need "openssl" "sudo apt-get install openssl"
  have python3 || need "python3 (the getting-started guide's video example serves a page with it)" "sudo apt-get install python3"

  local want_node got_node
  want_node="$(sed -n 's/.*"node": *">=\([0-9.]*\)".*/\1/p' harness/package.json)"
  if ! have node || ! have npm; then
    need "Node.js $want_node or newer, with npm (for the agent harness)" "https://nodejs.org/en/download (or your distribution's nodejs and npm packages, if new enough)"
  else
    got_node="$(node --version | sed 's/^v//')"
    if [ "$(printf '%s\n%s\n' "$want_node" "$got_node" | sort -V | head -1)" != "$want_node" ]; then
      need "Node.js $want_node or newer (this shell has $got_node)" "https://nodejs.org/en/download"
    fi
  fi

  have claude || need "Claude Code (claude), which threads on Anthropic's models run" \
    "(cd images/sandbox/claude-code && npm ci --ignore-scripts), then put the claude it installs (node_modules/@anthropic-ai/claude-code-linux-*/claude) on PATH"
  have psql || need "psql (the Postgres client)" "sudo apt-get install postgresql-client"
  if ! have pg_ctl && ! ls -d /usr/lib/postgresql/*/bin >/dev/null 2>&1; then
    need "the Postgres server (initdb, pg_ctl), for the development database" "sudo apt-get install postgresql"
  fi
  if [ "$(id -u)" = 0 ] && ! id postgres >/dev/null 2>&1; then
    need "a user named postgres (Postgres refuses to run as root)" "your distribution's postgresql package creates it"
  fi

  # The screen: optional. Without it the stack runs, but the agent has no
  # desktop, browser or recording.
  local screen_missing=() p
  for p in Xvfb openbox x11vnc xdotool xprop ffmpeg; do have "$p" || screen_missing+=("$p"); done
  [ -f /usr/share/novnc/vnc.html ] || [ -f /usr/share/webapps/novnc/vnc.html ] || [ -f /opt/novnc/vnc.html ] \
    || screen_missing+=("novnc")
  if [ -z "${NANODE_LOCAL_CHROMIUM_BIN:-}" ] && ! have chromium && ! have chromium-browser && ! have google-chrome; then
    screen_missing+=("a Chromium (chromium, chromium-browser or google-chrome on PATH, or NANODE_LOCAL_CHROMIUM_BIN)")
  fi
  if [ ${#screen_missing[@]} -gt 0 ]; then
    echo "optional, for the screen: missing ${screen_missing[*]}" >&2
    echo "  Without them the stack runs, but the agent has no desktop, browser or screen recording:" >&2
    echo "  the getting-started guide's video example and \`nanode live-view\` will not work." >&2
    echo "  install: sudo apt-get install xvfb openbox x11vnc xdotool x11-utils ffmpeg novnc chromium" >&2
  fi
}

# ---- With a .env: check it, and start the control plane only on --start --

# dotenv_read <file>: reads <file> as the comment at the top says, into
# DOTENV_NAMES and DOTENV_VALUES. Fails when a line is not NAME=value,
# naming each such line by its number and the kind of thing wrong with it,
# never by its content; DOTENV_BAD is how many there are.
# (scripts/install-cron.sh has a copy of this function, word for word.)
dotenv_read() {
  local line n=0 name value why
  local re_line='^([A-Za-z_][A-Za-z0-9_]*)=(.*)$'
  local re_double='^"([^"]*)"$'
  local re_single="^'([^']*)'\$"
  local re_quote="[\"']"
  local re_quote_first="^[\"']"
  local re_space_first='^[[:space:]]'
  local re_space_last='[[:space:]]$'
  local re_export='^export[[:space:]]'
  local re_space_or_hash='[[:space:]#]'
  DOTENV_NAMES=()
  DOTENV_VALUES=()
  DOTENV_BAD=0
  while IFS= read -r line || [ -n "$line" ]; do
    n=$((n + 1))
    line="${line%$'\r'}"
    [[ "$line" =~ ^[[:space:]]*(#.*)?$ ]] && continue
    why=""
    if ! [[ "$line" =~ $re_line ]]; then
      if [[ "$line" != *=* ]]; then
        why="no = in it"
      elif [[ "$line" =~ $re_export ]]; then
        why="export before the name"
      elif [[ "$line" =~ $re_space_first ]]; then
        why="space before the name"
      elif [[ "${line%%=*}" =~ $re_space_last ]]; then
        why="space around the ="
      else
        why="the name is not letters, digits and _, not starting with a digit"
      fi
    else
      name="${BASH_REMATCH[1]}"
      value="${BASH_REMATCH[2]}"
      if [[ "$value" =~ $re_double ]] || [[ "$value" =~ $re_single ]]; then
        value="${BASH_REMATCH[1]}"
      elif [[ "$value" =~ $re_space_first ]]; then
        why="space around the ="
      elif [[ "$value" =~ $re_quote_first ]]; then
        why="unbalanced quotes"
      elif [[ "$value" =~ $re_space_or_hash ]]; then
        why="a space, tab or # in a value without quotes"
      elif [[ "$value" =~ $re_quote ]]; then
        why="a quote inside a value without quotes"
      fi
    fi
    if [ -n "$why" ]; then
      echo "line $n of $1: $why" >&2
      DOTENV_BAD=$((DOTENV_BAD + 1))
      continue
    fi
    DOTENV_NAMES+=("$name")
    DOTENV_VALUES+=("$value")
  done <"$1"
  [ "$DOTENV_BAD" = 0 ]
}

# Exports what dotenv_read read.
dotenv_export() {
  local i
  for i in "${!DOTENV_NAMES[@]}"; do
    export "${DOTENV_NAMES[$i]}=${DOTENV_VALUES[$i]}"
  done
}

env_file_path() { [ "$mode" != fake ] && [ -f .env ]; }

# The NEEDS_FROM_OWNER.md item that supplies a variable.
owner_item() {
  case "$1" in
    DAYTONA_SNAPSHOTS) echo "3 (a VM snapshot in the Daytona account)" ;;
    DAYTONA_*) echo "1 (a Daytona account and API key)" ;;
    ANTHROPIC_*) echo "4 (an Anthropic API key)" ;;
    SUPABASE_SECRET_KEY) echo "17 (Supabase's secret key, for deleting sign-ins)" ;;
    DATABASE_*|SUPABASE_*|S3_*) echo "7 (a Supabase project)" ;;
    PORT|PUBLIC_BASE_URL) echo "8 (a Railway project for the control plane)" ;;
    APNS_*) echo "9 (an Apple push key)" ;;
    GITHUB_*) echo "12 (a GitHub App registered for Nanode)" ;;
    SECRETS_ENCRYPTION_KEY*) echo "13 (a key for encrypting your users' secrets)" ;;
    NANODE_ALLOWED_USERS) echo "16 (who may use your Nanode)" ;;
    DAEMON_TOKEN_SIGNING_KEY|PROXY_TOKEN_SIGNING_KEY|CRON_SHARED_SECRET)
      echo "none: make it yourself with openssl rand -base64 48" ;;
    *) echo "" ;;
  esac
}

check_env_file() {
  if ! git check-ignore -q .env; then
    echo "refusing to go on: git does not ignore .env, so a secret in it could be committed." >&2
    echo "Add the line .env to .gitignore first." >&2
    exit 1
  fi
  if git ls-files --error-unmatch .env >/dev/null 2>&1; then
    echo "refusing to go on: .env is tracked by git. Remove it from the index (git rm --cached .env)" >&2
    echo "and treat every secret it held as leaked." >&2
    exit 1
  fi
  if [ -n "$(find .env -perm /077 2>/dev/null)" ]; then
    echo "note: others on this computer can read .env; chmod 600 .env" >&2
  fi

  check_common
  [ "$missing" = 0 ] || { echo "Install what is missing above, then run scripts/setup.sh again." >&2; exit 1; }

  local bin="${NANODE_CONTROL_BIN:-}"
  if [ -z "$bin" ]; then
    if [ -x target/debug/nanode-control ]; then
      echo "Building the control plane if its source has changed..." >&2
    else
      echo "Building the control plane (the first build takes several minutes)..." >&2
    fi
    cargo build -q -p nanode-control --bin nanode-control
    bin=target/debug/nanode-control
  fi
  # A control plane without --check-config would ignore the flag and start,
  # applying the migrations to the database in .env.
  if ! grep -qa -- '--check-config' "$bin"; then
    echo "refusing to go on: $bin has no --check-config flag (it would start instead)." >&2
    exit 1
  fi

  # .env is read as the comment at the top says, and its values are given
  # to the check in a subshell, so nothing from it stays in this shell.
  echo "Checking .env with nanode-control --check-config:"
  if ! dotenv_read .env; then
    local which="those lines"
    [ "$DOTENV_BAD" = 1 ] && which="that line"
    echo "Fix $which of .env (the comment at the top of scripts/setup.sh says what a line may be)," >&2
    echo "then run scripts/setup.sh again." >&2
    exit 1
  fi
  local out status=0
  out="$(dotenv_export && "$bin" --check-config 2>&1)" || status=$?
  printf '%s\n' "$out" | sed 's/^/  /'

  # For every variable a line calls missing or malformed, the item of
  # NEEDS_FROM_OWNER.md that supplies it.
  local names name item items=""
  names="$(printf '%s\n' "$out" | grep -iE 'missing|malformed|invalid|not set|unset' \
    | grep -oE '\b[A-Z][A-Z0-9]*(_[A-Z0-9]+)+\b' | sort -u || true)"
  for name in $names; do
    item="$(owner_item "$name")"
    [ -n "$item" ] && items+="  $name: item $item"$'\n'
  done
  if [ -n "$items" ]; then
    echo
    echo "Where each missing or malformed value comes from (NEEDS_FROM_OWNER.md):"
    printf '%s' "$items"
  fi

  if [ "$status" != 0 ]; then
    echo
    echo "The control plane would not start with this .env. Fix what is listed above"
    echo "(.env.example says what each variable is), then run scripts/setup.sh again."
    exit 1
  fi

  echo
  echo "The control plane would start with this .env. Nothing has been applied yet."
  echo
  echo "Migrations: the control plane applies supabase/migrations/ to DATABASE_URL"
  echo "itself when it starts, and records them in the table _sqlx_migrations."
  echo "There is no separate migration command."
  echo
  echo "To start it here (it serves on PORT until Ctrl-C):"
  echo
  echo "  scripts/setup.sh --start"
  echo
  echo "which reads .env as the comment at the top of scripts/setup.sh says and runs"
  echo "$bin with those values."

  if [ "$start" = 1 ]; then
    echo
    echo "Starting the control plane."
    dotenv_export
    exec "$bin"
  fi
}

if env_file_path; then
  check_env_file
  exit 0
fi
if [ "$start" = 1 ]; then
  echo "--start needs a .env (copy .env.example to .env and fill it in)" >&2
  exit 2
fi

# ---- No .env: the whole system on fakes ---------------------------------

check_common
check_fake_stack
if [ "$missing" != 0 ]; then
  echo "Install what is missing above, then run scripts/setup.sh again." >&2
  exit 1
fi

pid="$(stack_pid || true)"
if [ -n "$pid" ]; then
  echo "Nanode is already up (process $pid). In another shell: eval \"\$(scripts/setup.sh env)\"" >&2
  echo "To stop it: Ctrl-C in its terminal, or kill $pid." >&2
  exit 1
fi

if [ ! -x harness/node_modules/.bin/pi ]; then
  echo "Installing the agent harness's packages (npm ci in harness/)..." >&2
  (cd harness && npm ci --ignore-scripts --no-audit --no-fund)
fi
echo "Building (the first build takes 10 to 30 minutes), then starting Nanode on fakes on port $PORT..." >&2
exec scripts/dev-up.sh "$PORT"
