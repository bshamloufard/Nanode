#!/usr/bin/env bash
# Checks what the development scripts promise about the files and
# processes around them: scripts/dev-up.sh (its run directory, the wait for
# the fakes, what it stops and when), scripts/setup.sh (`env`, and how it
# reads .env), scripts/install-cron.sh (--env-file), scripts/demo.sh (its
# arguments, and what a signal stops), scripts/check-readme.sh (what it
# removes) and scripts/daytona-snapshot.sh (what it refuses, sends and
# prints). Each runs in a copy of the repository under a temporary
# directory, with stand-ins for cargo, psql, curl, the dev database, the
# fakes, the stack and Daytona's API, so nothing here builds, starts a
# database, reaches a vendor or touches this checkout. At the end it checks
# that the versions several files name agree. Takes a few seconds.
#
# Usage: scripts/test-scripts.sh   exits non-zero when a check fails
# The checks that need a directory owned by another user run only as root
# and say "skipped" otherwise.
set -uo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
# Short: dev-up.sh refuses a run directory longer than 25 characters.
TMP="$(mktemp -d /tmp/nts.XXXXXX)"
TMP="$(cd "$TMP" && pwd -P)"
passes=0
fails=0
leftover=()
# Directories made outside $TMP (demo.sh's run directory is under /tmp).
leftover_dirs=()
cleanup() {
  local p
  for p in "${leftover[@]}"; do kill "$p" 2>/dev/null; done
  for p in "${leftover_dirs[@]}"; do rm -rf "$p"; done
  # A directory the root-only checks gave to another user.
  chmod -R u+rwX "$TMP" 2>/dev/null
  rm -rf "$TMP"
}
trap cleanup EXIT

ok() { echo "ok   $1"; passes=$((passes + 1)); }
bad() { echo "FAIL $1"; fails=$((fails + 1)); }
# check <what> <command...>: passes when the command succeeds.
check() {
  local what="$1"
  shift
  if "$@"; then ok "$what"; else bad "$what"; fi
}
has() { grep -qF -- "$2" "$1"; }
lacks() { ! grep -qF -- "$2" "$1"; }
is_root() { [ "$(id -u)" = 0 ]; }
# Running: a process that has ended but that nothing has reaped yet (its
# parent is gone and init is slow to) is not.
alive() {
  local state
  state="$(ps -o stat= -p "$1" 2>/dev/null)" || return 1
  [ -n "$state" ] && [ "${state#Z}" = "$state" ]
}
dead() { ! alive "$1"; }
# copy_script <directory> <name>: puts scripts/<name> and what the scripts
# share (scripts/lib) into a stand-in repository.
copy_script() {
  mkdir -p "$1/scripts"
  cp -R "$REPO/scripts/lib" "$1/scripts/"
  cp "$REPO/scripts/$2" "$1/scripts/$2"
}

# ---- dev-up.sh -------------------------------------------------------

# devtree <dir>: dev-up.sh with stand-ins. The fakes' stand-in records the
# run directory's mode, then does what STUB_FAKES says and exits 1, as
# fakes that fail at start do; with STUB_DB_FAIL the dev database fails to
# start.
devtree() {
  local d="$1"
  mkdir -p "$d/scripts" "$d/harness/node_modules/.bin" "$d/supabase/local" "$d/target/debug" "$d/stubs" "$d/log"
  copy_script "$d" dev-up.sh
  : >"$d/supabase/local/auth.sql"
  printf '#!/bin/sh\nexit 0\n' >"$d/harness/node_modules/.bin/pi"
  printf '#!/bin/sh\nexit 0\n' >"$d/stubs/cargo"
  printf '#!/bin/sh\nexit 7\n' >"$d/stubs/curl"
  printf '#!/bin/sh\necho "$*" >>"$STUB_LOG/psql"\n' >"$d/stubs/psql"
  cat >"$d/scripts/dev-db.sh" <<'EOF'
#!/bin/sh
[ -n "${STUB_DB_FAIL:-}" ] && { echo "stand-in: the database did not start" >&2; exit 1; }
echo postgres://stub@127.0.0.1:1/postgres
EOF
  cat >"$d/target/debug/nanode-fakes" <<'EOF'
#!/usr/bin/env bash
stat -c %a "$NANODE_DEV_RUN" >"$STUB_LOG/mode"
if [ "${STUB_FAKES:-}" = stray ]; then
  # A sandbox's process (its HOME is the machine's), and the user's own
  # tail on a sandbox file.
  mkdir -p "$NANODE_DEV_RUN/sb/m/home"
  : >"$NANODE_DEV_RUN/sb/m/file"
  HOME="$NANODE_DEV_RUN/sb/m/home" setsid sleep 300 </dev/null >/dev/null 2>&1 &
  echo $! >"$STUB_LOG/stray.pid"
  setsid tail -f "$NANODE_DEV_RUN/sb/m/file" </dev/null >/dev/null 2>&1 &
  echo $! >"$STUB_LOG/tail.pid"
  sleep 0.3
fi
exit 1
EOF
  chmod 755 "$d/scripts/dev-up.sh" "$d/scripts/dev-db.sh" "$d/harness/node_modules/.bin/pi" \
    "$d/stubs/"* "$d/target/debug/nanode-fakes"
}

# devup <dir> <run directory> [VAR=value...]: runs the copy; its output in
# <dir>/out, its exit status in $status. 124 means it hung.
devup() {
  local d="$1" run="$2"
  shift 2
  status=0
  (cd "$d" && env "$@" STUB_LOG="$d/log" NANODE_DEV_RUN="$run" NANODE_DEV_DB=nanode_stub \
    PATH="$d/stubs:$PATH" timeout 30 bash scripts/dev-up.sh 18089) >"$d/out" 2>&1 </dev/null || status=$?
}
failed_quickly() { [ "$status" != 0 ] && [ "$status" != 124 ]; }

echo "== dev-up.sh"

# A run directory that belongs to someone else is refused before anything.
if is_root; then
  d="$TMP/d1"
  devtree "$d"
  mkdir "$TMP/r1"
  : >"$TMP/r1/theirs"
  chown -R 65534:65534 "$TMP/r1"
  devup "$d" "$TMP/r1"
  check "another user's run directory is refused" failed_quickly
  check "  and said why" has "$d/out" "NANODE_DEV_RUN"
  check "  and left as it was" test -e "$TMP/r1/theirs" -a "$(stat -c %u "$TMP/r1")" = 65534
  check "  before the database" test ! -e "$d/log/psql"
else
  echo "skipped: another user's run directory (needs root)"
fi

# A run directory that is a symbolic link is refused, and what it points
# to is left alone.
d="$TMP/d2"
devtree "$d"
mkdir "$TMP/elsewhere"
: >"$TMP/elsewhere/keep"
ln -s "$TMP/elsewhere" "$TMP/r2"
devup "$d" "$TMP/r2"
check "a symbolic link as the run directory is refused" failed_quickly
check "  and what it points to is kept" test -e "$TMP/elsewhere/keep" -a -L "$TMP/r2"
check "  before the database" test ! -e "$d/log/psql"

# An existing run directory of this user's (as check-readme.sh and demo.sh
# make with mktemp) is made afresh, private; fakes that die stop the wait;
# the stop removes the run directory and drops the database.
d="$TMP/d3"
devtree "$d"
mkdir -m 755 "$TMP/r3"
: >"$TMP/r3/old"
devup "$d" "$TMP/r3"
check "fakes that die at start end the wait (no hang)" failed_quickly
check "  and it says so" has "$d/out" "the fakes"
check "the run directory is made afresh with mode 700" test "$(cat "$d/log/mode" 2>/dev/null)" = 700
check "the stop removes the run directory" test ! -e "$TMP/r3"
check "the stop drops the database" has "$d/log/psql" "drop database if exists nanode_stub"

# A dev database that fails to start: the run directory is still removed.
d="$TMP/d4"
devtree "$d"
devup "$d" "$TMP/r4" STUB_DB_FAIL=1
check "a database that fails to start stops it" failed_quickly
check "  and the run directory is removed" test ! -e "$TMP/r4"

# The stop ends the sandboxes' processes, not the user's tail on a sandbox
# file.
d="$TMP/d5"
devtree "$d"
devup "$d" "$TMP/r5" STUB_FAKES=stray
stray="$(cat "$d/log/stray.pid" 2>/dev/null)"
tailp="$(cat "$d/log/tail.pid" 2>/dev/null)"
[ -n "$stray" ] && leftover+=("$stray")
[ -n "$tailp" ] && leftover+=("$tailp")
check "the stand-in started its processes" test -n "$stray" -a -n "$tailp"
sleep 0.3
check "the stop ends a sandbox's process" dead "$stray"
check "the stop leaves the user's tail on a sandbox file" alive "$tailp"

# ---- setup.sh env -----------------------------------------------------

echo "== setup.sh env"

# An imposter of the stack's process: its command line holds "dev-up".
bash -c 'exec -a dev-up-imposter sleep 300' </dev/null >/dev/null 2>&1 &
imposter=$!
leftover+=("$imposter")

# runtree <run directory>: a stack's files, as dev-up.sh leaves them.
runtree() {
  mkdir -p "$1"
  echo "$imposter" >"$1/dev-up.pid"
  echo "export NANODE_URL=http://127.0.0.1:18089 # from $2" >"$1/env"
}
d="$TMP/s1"
mkdir -p "$d/scripts"
copy_script "$d" setup.sh
setup_env() {
  status=0
  (cd "$d" && NANODE_DEV_RUN="$1" timeout 30 bash scripts/setup.sh env) >"$d/out" 2>&1 </dev/null || status=$?
}

runtree "$TMP/e1" "mine"
chmod 700 "$TMP/e1"
setup_env "$TMP/e1"
check "env prints the settings of this user's stack" has "$d/out" "from mine"

if is_root; then
  runtree "$TMP/e2" "theirs"
  chown -R 65534:65534 "$TMP/e2"
  setup_env "$TMP/e2"
  check "env refuses another user's run directory" failed_quickly
  check "  and prints nothing from it" lacks "$d/out" "from theirs"
else
  echo "skipped: env with another user's run directory (needs root)"
fi

runtree "$TMP/e3" "linked"
ln -s "$TMP/e3" "$TMP/e4"
setup_env "$TMP/e4"
check "env refuses a run directory that is a symbolic link" failed_quickly
check "  and prints nothing from it" lacks "$d/out" "from linked"

# ---- setup.sh and .env ------------------------------------------------

echo "== setup.sh and .env"

# A repository of its own, where git ignores .env, with stand-ins for the
# toolchain and a control plane that prints what it was given.
d="$TMP/s2"
mkdir -p "$d/scripts" "$d/stubs"
copy_script "$d" setup.sh
cp "$REPO/rust-toolchain.toml" "$d/"
echo .env >"$d/.gitignore"
git -C "$d" init -q
channel="$(sed -n 's/^channel *= *"\(.*\)"/\1/p' "$REPO/rust-toolchain.toml")"
printf '#!/bin/sh\nexit 0\n' >"$d/stubs/cargo"
printf '#!/bin/sh\necho "rustc %s (stand-in)"\n' "$channel" >"$d/stubs/rustc"
printf '#!/bin/sh\nexit 0\n' >"$d/stubs/cc"
printf '#!/bin/sh\nexit 0\n' >"$d/stubs/curl"
cat >"$d/control" <<'EOF'
#!/usr/bin/env bash
# A stand-in for nanode-control --check-config: prints what it was given.
for name in PLAIN EMPTY DOUBLE SINGLE DOLLAR PEM CMD SPACED; do
  printf '%s=[%s]\n' "$name" "${!name-unset}"
done
echo "service (required): missing NANODE_ALLOWED_USERS."
echo "account deletion (optional): missing SUPABASE_SECRET_KEY."
echo "sign-in (required): missing SUPABASE_URL."
echo "stand-in: checked"
EOF
chmod 755 "$d/stubs/"* "$d/control"
setup_dotenv() {
  status=0
  (cd "$d" && NANODE_CONTROL_BIN="$d/control" PATH="$d/stubs:$PATH" timeout 30 bash scripts/setup.sh) \
    >"$d/out" 2>&1 </dev/null || status=$?
}

cat >"$d/.env" <<EOF
# A comment, and a blank line.

PLAIN=nanode-dummy-plain
EMPTY=
DOUBLE="nanode-dummy with spaces"
SINGLE='nanode-dummy \$HOME \`id\`'
DOLLAR=nanode-dummy-\$HOME
PEM=-----BEGIN-----\\nnanode-dummy\\n-----END-----
CMD=\$(touch\${IFS}$d/ran)
EOF
chmod 600 "$d/.env"
setup_dotenv
check "a well-formed .env reaches the control plane" has "$d/out" "stand-in: checked"
check "  a plain value as written" has "$d/out" "PLAIN=[nanode-dummy-plain]"
check "  an empty value as empty" has "$d/out" "EMPTY=[]"
check "  a double-quoted value without its quotes" has "$d/out" "DOUBLE=[nanode-dummy with spaces]"
check "  a single-quoted value without its quotes" has "$d/out" "SINGLE=[nanode-dummy \$HOME \`id\`]"
check "  \$ not expanded" has "$d/out" "DOLLAR=[nanode-dummy-\$HOME]"
check "  \\n kept as written" has "$d/out" 'PEM=[-----BEGIN-----\nnanode-dummy\n-----END-----]'
check "  \$(...) not run" test ! -e "$d/ran"
check "  and kept as written" has "$d/out" "CMD=[\$(touch\${IFS}$d/ran)]"
check "the allowed users are item 16" has "$d/out" "NANODE_ALLOWED_USERS: item 16 (who may use your Nanode)"
check "Supabase's secret key is item 17" has "$d/out" "SUPABASE_SECRET_KEY: item 17 (Supabase's secret key, for deleting sign-ins)"
check "  the other Supabase settings item 7" has "$d/out" "SUPABASE_URL: item 7 (a Supabase project)"

cat >"$d/.env" <<EOF
PLAIN=nanode-dummy-plain
SPACED=nanode-dummy-shown nanode-dummy-hidden
DOUBLE="nanode-dummy-open
nanode-dummy-second-line"
export SINGLE=nanode-dummy-exported
lower-case=nanode-dummy-name
PEM='nanode-dummy-mixed"
CMD=\$(touch\${IFS}$d/ran)
EOF
setup_dotenv
check "a malformed .env stops it" failed_quickly
check "  before the control plane runs" lacks "$d/out" "stand-in: checked"
for n in 2 3 4 5 6 7; do
  check "  line $n is named" has "$d/out" "line $n "
done
check "  line 1 and 8 are not" bash -c "! grep -qE 'line (1|8) ' '$d/out'"
check "  no value is printed" lacks "$d/out" "nanode-dummy"
check "  nothing is run" test ! -e "$d/ran"
# Each with what kind of thing is wrong, which shows nothing of the line.
check "  line 2: a space in a value without quotes" has "$d/out" "line 2 of .env: a space, tab or # in a value without quotes"
check "  line 3: a quote not closed" has "$d/out" "line 3 of .env: unbalanced quotes"
check "  line 4: no =" has "$d/out" "line 4 of .env: no = in it"
check "  line 5: export" has "$d/out" "line 5 of .env: export before the name"
check "  line 6: the name" has "$d/out" "line 6 of .env: the name is not letters, digits and _"
check "  line 7: quotes of two kinds" has "$d/out" "line 7 of .env: unbalanced quotes"
check "  several lines are those lines" has "$d/out" "Fix those lines of .env"

printf 'PLAIN = nanode-dummy-spaced\n' >"$d/.env"
setup_dotenv
check "a space around = is named as such" has "$d/out" "line 1 of .env: space around the ="
check "  one line is that line" has "$d/out" "Fix that line of .env"
check "  no value is printed" lacks "$d/out" "nanode-dummy"

# The build: said to take minutes only when there is no control plane
# binary yet. The cargo stand-in "builds" it by copying the stand-in.
printf '#!/bin/sh\nmkdir -p target/debug && cp "%s/control" target/debug/nanode-control\n' "$d" >"$d/stubs/cargo"
echo "# Answers --check-config." >>"$d/control"
echo "PLAIN=nanode-dummy-plain" >"$d/.env"
setup_build() {
  status=0
  (cd "$d" && PATH="$d/stubs:$PATH" timeout 30 bash scripts/setup.sh) >"$d/out" 2>&1 </dev/null || status=$?
}
setup_build
check "the first build reaches the control plane" has "$d/out" "stand-in: checked"
check "  and says it takes minutes" has "$d/out" "the first build takes several minutes"
setup_build
check "a later check reaches the control plane" has "$d/out" "stand-in: checked"
check "  and does not say the build takes minutes" lacks "$d/out" "several minutes"

# ---- install-cron.sh --env-file ---------------------------------------

echo "== install-cron.sh --env-file"

# A psql 16 stand-in: the extensions are there, and what each run of it
# is given (arguments and standard input) goes to a log.
d="$TMP/i1"
mkdir -p "$d/scripts/cron" "$d/stubs"
copy_script "$d" install-cron.sh
: >"$d/scripts/cron/install.sql"
cat >"$d/stubs/psql" <<EOF
#!/bin/sh
case "\$*" in *--version*) echo "psql (PostgreSQL) 16.4"; exit 0 ;; esac
echo "psql \$*" >>"$d/log"
cat >>"$d/log"
EOF
chmod 755 "$d/stubs/psql"
install_cron() {
  status=0
  rm -f "$d/log"
  (cd "$d" && env -i PATH="$d/stubs:$PATH" "$@" timeout 30 bash scripts/install-cron.sh --env-file .env) \
    >"$d/out" 2>&1 </dev/null || status=$?
}
cat >"$d/.env" <<EOF
# As for the control plane.
DATABASE_URL=postgres://nanode-dummy@127.0.0.1:1/postgres
PUBLIC_BASE_URL=https://nanode.example.test/
CRON_SHARED_SECRET='nanode-dummy-cron-secret-of-32-bytes-or-more'
CMD=\$(touch\${IFS}$d/ran)
EOF
install_cron
check "--env-file reads the three settings from it" test "$status" = 0
check "  the database's" has "$d/log" "psql -X -q -v ON_ERROR_STOP=1 --no-align --tuples-only postgres://nanode-dummy@127.0.0.1:1/postgres"
check "  the address's, without its trailing slash" has "$d/log" "\\set nanode_url 'https://nanode.example.test'"
check "  the secret's, without its quotes" has "$d/log" "\\set nanode_secret 'nanode-dummy-cron-secret-of-32-bytes-or-more'"
check "  nothing in it is run" test ! -e "$d/ran"
check "  and the secret is not printed" lacks "$d/out" "nanode-dummy-cron"
install_cron PUBLIC_BASE_URL=https://other.example.test
check "  its values replace the environment's" has "$d/log" "\\set nanode_url 'https://nanode.example.test'"

printf 'DATABASE_URL=postgres://nanode-dummy@127.0.0.1:1/postgres\nPUBLIC_BASE_URL = nanode-dummy-spaced\n' >"$d/.env"
install_cron
check "a malformed --env-file stops it" failed_quickly
check "  naming the line and what is wrong" has "$d/out" "line 2 of .env: space around the ="
check "  before psql runs" test ! -e "$d/log"
check "  and no value is printed" lacks "$d/out" "nanode-dummy"
# A psql that cannot run (here its interpreter is missing; "Text file busy"
# is another way) is named, not a silent exit.
cp "$d/stubs/psql" "$d/psql.good"
printf '#!/nonexistent/nanode-interpreter\n' >"$d/stubs/psql"
printf 'DATABASE_URL=postgres://nanode-dummy@127.0.0.1:1/postgres\n' >"$d/.env"
install_cron
check "a psql that cannot run stops it" failed_quickly
check "  saying why" has "$d/out" "psql 16 or newer is needed"
# The words are the shell's and differ between builds ("cannot execute:
# required file not found", "bad interpreter: No such file or directory");
# each names the program.
check "  in the shell's words" has "$d/out" "$d/stubs/psql: "
mv "$d/psql.good" "$d/stubs/psql"
# One reader: both take it from scripts/lib/dotenv.sh, and nothing else
# defines one.
check "install-cron.sh reads a file as setup.sh does" \
  test "$(grep -lE '^dotenv_read\(\)' "$REPO"/scripts/*.sh "$REPO"/scripts/lib/*.sh)" = "$REPO/scripts/lib/dotenv.sh" \
  -a "$(grep -lE '^\. .*scripts/lib/dotenv\.sh"?$' "$REPO"/scripts/*.sh | wc -l)" -eq 2

# ---- demo.sh ------------------------------------------------------------

echo "== demo.sh"

# A stand-in for the stack demo.sh starts: it records its run directory
# and its process, then runs until it is stopped; `env` never finds it up,
# so demo.sh waits for it.
d="$TMP/m1"
mkdir -p "$d/scripts" "$d/tmp"
copy_script "$d" demo.sh
cat >"$d/scripts/setup.sh" <<EOF
#!/usr/bin/env bash
[ "\${1:-}" = env ] && exit 1
echo "\$NANODE_DEV_RUN" >"$d/run"
echo \$\$ >"$d/stack.pid"
exec env --default-signal=INT sleep 300
EOF
chmod 755 "$d/scripts/setup.sh"
demo() {
  status=0
  (cd "$d" && TMPDIR="$d/tmp" NANODE_DEV_PORT=18291 timeout 10 bash scripts/demo.sh "$@") >"$d/out" 2>&1 </dev/null || status=$?
}
# Whatever a failing check below leaves running is stopped at the end.
note_stack() {
  local p r
  p="$(cat "$d/stack.pid" 2>/dev/null)"
  r="$(cat "$d/run" 2>/dev/null)"
  [ -n "$p" ] && leftover+=("$p")
  [ -n "$r" ] && leftover_dirs+=("$r")
}

demo --help
note_stack
check "demo.sh --help exits at once" test "$status" = 0
check "  saying it starts and stops a stack of its own" has "$d/out" "starts its own stack"
check "  without starting one" test ! -e "$d/stack.pid"
demo --colour
note_stack
check "demo.sh with an unknown argument stops" failed_quickly
check "  and says so" has "$d/out" "unknown argument: --colour"
check "  without starting a stack" test ! -e "$d/stack.pid"

for sig in TERM HUP; do
  rm -f "$d/stack.pid" "$d/run"
  (cd "$d" && TMPDIR="$d/tmp" NANODE_DEV_PORT=18291 exec bash scripts/demo.sh) >"$d/out" 2>&1 </dev/null &
  demo_pid=$!
  leftover+=("$demo_pid")
  for _ in $(seq 1 50); do [ -s "$d/stack.pid" ] && [ -s "$d/run" ] && break; sleep 0.2; done
  note_stack
  stack="$(cat "$d/stack.pid" 2>/dev/null)"
  run="$(cat "$d/run" 2>/dev/null)"
  check "demo.sh started its stack (before SIG$sig)" test -n "$stack" -a -n "$run"
  kill -"$sig" "$demo_pid"
  for _ in $(seq 1 50); do alive "$demo_pid" || break; sleep 0.2; done
  check "SIG$sig ends demo.sh" dead "$demo_pid"
  check "  and its stack" dead "${stack:-0}"
  check "  and removes its run directory" test -n "$run" -a ! -e "${run:-/nonexistent}"
  check "  and its own directory" test -z "$(ls -A "$d/tmp")"
done

# ---- check-readme.sh --------------------------------------------------

echo "== check-readme.sh"

# A repository whose README has one checked block. The block writes a file
# it names, and starts a stand-in for a developer who creates files of
# their own in the repository meanwhile, with awkward names.
d="$TMP/c1"
mkdir -p "$d/scripts"
copy_script "$d" check-readme.sh
cat >"$d/README.md" <<'EOF'
# A repository

## Try it

<!-- check-readme
expect: made
-->
```sh
echo made > made.out && echo made
bash "$DEVELOPER"
```

## After
EOF
: >"$d/a"
: >"$d/b"
git -C "$d" init -q
git -C "$d" add README.md a b scripts
git -C "$d" -c user.name=test -c user.email=test@example.invalid commit -q -m start
: >"$d/untracked-before"
cat >"$d/developer.sh" <<EOF
: >"$d/notes.txt"
: >"$d/a b"
: >"$d/*"
EOF
status=0
(cd "$d" && DEVELOPER="$d/developer.sh" NANODE_DEV_PORT=18090 timeout 60 bash scripts/check-readme.sh README.md) \
  >"$d/out" 2>&1 </dev/null || status=$?
check "check-readme passes" test "$status" = 0
check "it removes the file its block named" test ! -e "$d/made.out"
for f in "notes.txt" "a b" "*" "a" "b" "README.md" "untracked-before" "developer.sh"; do
  check "it keeps $f" test -e "$d/$f"
done

# ---- daytona-snapshot.sh ----------------------------------------------

echo "== daytona-snapshot.sh"

# A stand-in for Daytona's snapshot routes on loopback. It logs each
# request (method, path, whether the Authorization header carried the key,
# the body) to $d/requests. A created snapshot goes pending, building, then
# active, or build_failed when its image's tag is "broken"; a POST for an
# image tagged "refused" is answered 400. The curl stand-in logs its
# arguments, then runs the real curl.
d="$TMP/s1"
mkdir -p "$d/scripts" "$d/stubs"
copy_script "$d" daytona-snapshot.sh
printf '#!/bin/sh\necho "$*" >>"%s/curl-args"\nexec %s "$@"\n' "$d" "$(command -v curl)" >"$d/stubs/curl"
chmod 755 "$d/stubs/curl"
cat >"$d/daytona.py" <<'EOF'
import http.server, json, sys
log, port = sys.argv[1], int(sys.argv[2])
snaps = {}
STEPS = ["pending", "building", "active"]
class H(http.server.BaseHTTPRequestHandler):
    def reply(self, code, body, ctype="application/json"):
        data = (json.dumps(body) if ctype == "application/json" else body).encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    def note(self, body=""):
        auth = "auth-ok" if self.headers.get("Authorization") == "Bearer nanode-dummy-daytona-key" else "auth-bad"
        with open(log, "a") as f:
            f.write(f"{self.command} {self.path} {auth} {body}\n")
    def do_GET(self):
        self.note()
        parts = self.path.split("/")
        if len(parts) == 5 and parts[4] == "build-logs":
            return self.reply(200, "stub log: pulling image\nstub log: manifest unknown\n", "text/plain")
        s = snaps.get(parts[-1])
        if s is None:
            return self.reply(404, {"message": "not found"})
        s["polls"] += 1
        if s["polls"] < len(STEPS):
            s["state"] = STEPS[s["polls"] - 1]
        elif s["imageName"].endswith(":broken"):
            s["state"], s["errorReason"] = "build_failed", "stub: the image could not be pulled"
        else:
            s["state"] = "active"
        self.reply(200, {k: v for k, v in s.items() if k != "polls"})
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0))).decode()
        self.note(body)
        req = json.loads(body)
        if req["imageName"].endswith(":refused"):
            return self.reply(400, {"message": "stub: imageName refused"})
        s = dict(req, id="snap-" + req["name"], state="pending", polls=0, mem=req["memory"], size=1.5, regionIds=[req.get("regionId", "us")])
        snaps[req["name"]] = s
        self.reply(201, {k: v for k, v in s.items() if k != "polls"})
    def log_message(self, *a):
        pass
http.server.HTTPServer(("127.0.0.1", port), H).serve_forever()
EOF
dport="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
python3 "$d/daytona.py" "$d/requests" "$dport" &
leftover+=("$!")
for _ in $(seq 50); do curl -s --noproxy "*" -o /dev/null "http://127.0.0.1:$dport/api/snapshots/x" && break; sleep 0.1; done
# snap [VAR=value...] -- <arguments>: runs the copy with only the variables
# given (no proxy), the key set unless DAYTONA_API_KEY= is given.
snap() {
  local vars=()
  while [ "$1" != -- ]; do vars+=("$1"); shift; done
  shift
  status=0
  : >"$d/requests"
  : >"$d/curl-args"
  (cd "$d" && env -i PATH="$d/stubs:$PATH" DAYTONA_API_KEY=nanode-dummy-daytona-key \
    DAYTONA_API_URL="http://127.0.0.1:$dport/api" DAYTONA_SNAPSHOT_POLL_SECS=0.1 "${vars[@]}" \
    timeout 30 bash scripts/daytona-snapshot.sh "$@") >"$d/out" 2>&1 </dev/null || status=$?
}
no_request() { [ ! -s "$d/requests" ]; }

for t in latest lts stable; do
  snap -- "ghcr.io/o/nanode-sandbox:$t"
  check "the tag $t is refused" failed_quickly
  check "  saying Daytona does not accept it" has "$d/out" "Daytona does not accept the tag \"$t\""
  check "  before any request" no_request
done
snap -- ghcr.io/o/nanode-sandbox
check "an image with no tag or digest is refused" failed_quickly
check "  saying so" has "$d/out" "has no tag and no digest"
check "  before any request" no_request
snap -- localhost:5000/nanode-sandbox
check "a registry's port is not taken for a tag" has "$d/out" "has no tag and no digest"
snap DAYTONA_API_KEY= -- ghcr.io/o/nanode-sandbox:abc
check "no key: refused" failed_quickly
check "  saying which variable" has "$d/out" "DAYTONA_API_KEY is not set"
check "  before any request" no_request
snap --
check "no image: the usage, exit 2" test "$status" = 2
check "  naming the arguments" has "$d/out" "<image-ref> [name]"

sha=0123456789abcdef0123456789abcdef01234567
snap DAYTONA_TARGET=eu -- "ghcr.io/o/nanode-sandbox:$sha"
check "a good image: the snapshot is made and waited for" test "$status" = 0
check "  named after the sha's first 12" has "$d/requests" "GET /api/snapshots/nanode-vm-0123456789ab "
check "  of class linux-vm, Nanode's medium size, in the target region" has "$d/requests" \
  "POST /api/snapshots auth-ok {\"name\":\"nanode-vm-0123456789ab\",\"imageName\":\"ghcr.io/o/nanode-sandbox:$sha\",\"sandboxClass\":\"linux-vm\",\"cpu\":2,\"memory\":4,\"disk\":8,\"regionId\":\"eu\"}"
check "  every request carries the key" lacks "$d/requests" "auth-bad"
check "  it prints the DAYTONA_SNAPSHOTS value" has "$d/out" 'DAYTONA_SNAPSHOTS={"default":{"medium":"nanode-vm-0123456789ab"}}'
check "  and the region" has "$d/out" "DAYTONA_TARGET=eu"
check "  the key is not printed" lacks "$d/out" "nanode-dummy-daytona-key"
check "  nor on curl's command line" lacks "$d/curl-args" "nanode-dummy-daytona-key"
snap -- "ghcr.io/o/nanode-sandbox:$sha"
check "run again: the existing snapshot is used" test "$status" = 0
check "  without a second create" lacks "$d/requests" "POST"
snap -- "ghcr.io/o/other:$sha"
check "the name taken by another image: refused" failed_quickly
check "  saying so" has "$d/out" "already exists, made from ghcr.io/o/nanode-sandbox:$sha"

snap -- "ghcr.io/o/nanode-sandbox@sha256:$sha$sha"x nanode-vm-digest
check "a malformed digest is refused" has "$d/out" "is not sha256:<64 hex digits>"
digest="sha256:$(printf '%064d' 7)"
snap -- "ghcr.io/o/nanode-sandbox@$digest" nanode-vm-digest
check "an image by digest, with a name given, is made" test "$status" = 0
check "  under that name, with no region when none is set" has "$d/requests" \
  "\"name\":\"nanode-vm-digest\",\"imageName\":\"ghcr.io/o/nanode-sandbox@$digest\",\"sandboxClass\":\"linux-vm\",\"cpu\":2,\"memory\":4,\"disk\":8}"

check "  the default class is not printed as a setting" lacks "$d/out" "DAYTONA_SANDBOX_CLASS="

# Decision 0021: a container snapshot, by the same setting the control
# plane reads.
snap DAYTONA_SANDBOX_CLASS=container -- "ghcr.io/o/nanode-sandbox:$sha"
check "DAYTONA_SANDBOX_CLASS=container: the snapshot is made and waited for" test "$status" = 0
check "  named nanode-ctr- after the sha's first 12" has "$d/requests" "GET /api/snapshots/nanode-ctr-0123456789ab "
check "  of class container, Nanode's medium size" has "$d/requests" \
  "POST /api/snapshots auth-ok {\"name\":\"nanode-ctr-0123456789ab\",\"imageName\":\"ghcr.io/o/nanode-sandbox:$sha\",\"sandboxClass\":\"container\",\"cpu\":2,\"memory\":4,\"disk\":8}"
check "  it prints the DAYTONA_SNAPSHOTS value" has "$d/out" 'DAYTONA_SNAPSHOTS={"default":{"medium":"nanode-ctr-0123456789ab"}}'
check "  and the class to set" has "$d/out" "DAYTONA_SANDBOX_CLASS=container"
check "  the key is not printed" lacks "$d/out" "nanode-dummy-daytona-key"
snap DAYTONA_SANDBOX_CLASS=container -- "ghcr.io/o/nanode-sandbox@$digest" nanode-vm-digest
check "an existing snapshot of the other class: refused" failed_quickly
check "  naming both classes" has "$d/out" "of class linux-vm, not container"
check "  without a create" lacks "$d/requests" "POST"
check "  without the DAYTONA_SNAPSHOTS line" lacks "$d/out" "DAYTONA_SNAPSHOTS="
snap DAYTONA_SANDBOX_CLASS=vm -- "ghcr.io/o/nanode-sandbox:$sha"
check "another class: refused" failed_quickly
check "  naming the two it takes" has "$d/out" "DAYTONA_SANDBOX_CLASS must be linux-vm or container"
check "  before any request" no_request

snap -- ghcr.io/o/nanode-sandbox:broken
check "a failed build: it stops non-zero" failed_quickly
check "  printing the state" has "$d/out" "ended in state build_failed"
check "  the reason" has "$d/out" "reason: stub: the image could not be pulled"
check "  and the build logs" has "$d/out" "stub log: manifest unknown"
check "  read by the snapshot's id" has "$d/requests" "GET /api/snapshots/snap-nanode-vm-broken/build-logs"
check "  without the DAYTONA_SNAPSHOTS line" lacks "$d/out" "DAYTONA_SNAPSHOTS="
check "  or the key" lacks "$d/out" "nanode-dummy-daytona-key"
snap -- ghcr.io/o/nanode-sandbox:refused
check "a refused create: it stops non-zero" failed_quickly
check "  with Daytona's answer" has "$d/out" "HTTP 400"
check "  and its message" has "$d/out" "stub: imageName refused"

# ---- versions several files name ---------------------------------------

# Each of these is written in more than one place because no file can read
# another there; what is wrong is one of them moved without the rest.

rust="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$REPO/rust-toolchain.toml")"
check "rust-toolchain.toml names a full version" grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$' <<<"$rust"
check "  Cargo.toml's rust-version is its minor" has "$REPO/Cargo.toml" "rust-version = \"${rust%.*}\""
# only <expected> <extended regex of the whole line, one group> <file>...:
# every file has such a line and the group is the expected text in each.
only() {
  local expected="$1" line="$2" file found
  shift 2
  [ -n "$expected" ] || return 1
  for file in "$@"; do
    found="$(sed -nE "s#$line#\\1#p" "$REPO/$file" | sort -u)"
    [ "$found" = "$expected" ] || { echo "     $file: '$found', not '$expected'"; return 1; }
  done
}
check "  CI installs it" only "$rust" '^ *toolchain: (.*)$' .github/workflows/ci.yml
check "  the images build with it" only "${rust%.*}" '^FROM rust:([0-9]+\.[0-9]+)(\.[0-9]+)?-.*$' \
  images/control/Dockerfile images/sandbox/Dockerfile images/dev/Dockerfile
node="$(sed -n 's/^ARG NODE_VERSION=//p' "$REPO/images/sandbox/Dockerfile")"
check "the dev image has the sandbox's Node" only "$node" '^ARG NODE_VERSION=(.*)$' images/dev/Dockerfile
check "  and CI its major version" only "${node%%.*}" '^ *node-version: (.*)$' .github/workflows/ci.yml
# The sandbox image is built again only for the paths its workflow lists.
# daemon_crates <crate>: it and every crate of ours it is built from.
daemon_crates() {
  local crate="$1" next
  echo "$crate"
  for next in $(sed -nE '/^\[dev-dependencies\]/,/^\[/d; s/^(nanode-[a-z]+)(\.workspace)? *=.*/\1/p' \
    "$REPO/crates/$crate/Cargo.toml"); do
    daemon_crates "$next"
  done
}
for crate in $(daemon_crates nanode-daemon | sort -u); do
  check "the sandbox image is built again when $crate changes" \
    has "$REPO/.github/workflows/sandbox-image.yml" "- crates/$crate/**"
done

echo
echo "$passes passed, $fails failed"
[ "$fails" = 0 ]
