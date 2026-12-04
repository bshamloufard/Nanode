#!/usr/bin/env bash
# Build the control plane's image and check it: it runs as a user that is
# not root, `--check-config` runs in it and names what an empty environment
# lacks, the service starts on the development database and answers
# /healthz, and the image holds no .env, no source and no build tools.
# Usage: scripts/build-control-image.sh [tag]       (default nanode-control:dev)
# Environment:
#   NANODE_BUILD_CA_BUNDLE  a CA bundle for builds behind a TLS-inspecting proxy
#   NANODE_BUILD_NETWORK    passed to `docker build --network` (for example `host`)
#   CARGO_BUILD_JOBS        how many jobs the build may use
# Needs Docker, psql, curl and openssl, and the development Postgres
# (scripts/dev-db.sh starts it if it is not running).
set -euo pipefail
cd "$(dirname "$0")/.."

TAG="${1:-nanode-control:dev}"
DOCKERFILE=images/control/Dockerfile

# The bases, pinned by digest in the Dockerfile; where the registry can be
# reached, say whether each tag still points there.
echo "bases:"
grep -E '^FROM ' "$DOCKERFILE" | awk '{print $2}' | while read -r ref; do
  name="${ref%@*}" pinned="${ref#*@}"
  now="$(timeout 60 docker buildx imagetools inspect "$name" 2>/dev/null | awk '/^Digest:/ {print $2; exit}' || true)"
  if [ -z "$now" ]; then
    echo "  $name @ $pinned (the registry could not be asked for the tag's digest now)"
  elif [ "$now" = "$pinned" ]; then
    echo "  $name @ $pinned (the tag's digest today)"
  else
    echo "  $name @ $pinned (the tag now points at $now; the pin is kept)"
  fi
done

args=(-f "$DOCKERFILE" -t "$TAG")
[ -n "${NANODE_BUILD_NETWORK:-}" ] && args+=(--network "$NANODE_BUILD_NETWORK")
# The Dockerfile uses no mounts (Railway's builder refuses them), so a CA
# bundle reaches the build stage as a file in the build context, there only
# while the image builds.
EXTRA_CA=images/control/extra-ca.crt
if [ -n "${NANODE_BUILD_CA_BUNDLE:-}" ]; then
  cp -- "$NANODE_BUILD_CA_BUNDLE" "$EXTRA_CA"
  trap 'rm -f "$EXTRA_CA"' EXIT
fi
for v in HTTP_PROXY HTTPS_PROXY NO_PROXY http_proxy https_proxy no_proxy CARGO_BUILD_JOBS; do
  [ -n "${!v:-}" ] && args+=(--build-arg "$v=${!v}")
done
DOCKER_BUILDKIT=1 docker build "${args[@]}" .
rm -f "$EXTRA_CA"

fail=0
result() { # result <description> <0 or not>
  if [ "$2" = 0 ]; then echo "ok    $1"; else echo "FAIL  $1"; fail=1; fi
}

# Everything this script makes is removed on exit.
container="" db_name="" scratch="$(mktemp -d)" daytona_pid=""
ADMIN_URL=""
cleanup() {
  [ -n "$container" ] && docker rm -f "$container" >/dev/null 2>&1
  [ -n "$daytona_pid" ] && kill "$daytona_pid" 2>/dev/null
  [ -n "$db_name" ] && psql -X -q "$ADMIN_URL" -c "drop database if exists $db_name with (force)" >/dev/null 2>&1
  rm -rf "$scratch"
}
trap cleanup EXIT

# --- What the image is
user="$(docker image inspect -f '{{.Config.User}}' "$TAG")"
[ -n "$user" ] && [ "${user%%:*}" != 0 ] && [ "${user%%:*}" != root ]
result "the image's user is not root ($user)" $?

docker create --name "nanode-control-check-$$" "$TAG" >/dev/null
container="nanode-control-check-$$"
docker export "$container" | tar -t >"$scratch/files"
docker rm "$container" >/dev/null; container=""
! grep -Eq '(^|/)\.env' "$scratch/files"
result "no .env file" $?
# (The base has an empty usr/src/; a source file would end in .rs.)
! grep -Eq '(^|/)(Cargo\.(toml|lock)|crates/|target/|supabase/|\.git/)|\.(rs|sql)$' "$scratch/files"
result "no source tree" $?
! grep -Eq '(^|/)(s?bin)/(cargo|rustc|rustup|gcc|cc|c\+\+|ld|make|cmake|apt|apt-get|dpkg|sh|bash|curl|wget)$' "$scratch/files"
result "no build tools, shell or package manager" $?
! grep -Eq '^(run/secrets|build-extra)/' "$scratch/files"
result "no build secret or CA bundle left in it" $?
env_names="$(docker image inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$TAG" | cut -d= -f1 | tr '\n' ' ')"
! printf '%s' "$env_names" | grep -Eqi 'key|secret|token|password|database_url'
result "no setting in its environment ($env_names)" $?

# --- --check-config with nothing set
set +e
out="$(docker run --rm --network none "$TAG" --check-config)"
code=$?
set -e
[ "$code" = 1 ] && for v in PUBLIC_BASE_URL NANODE_ALLOWED_USERS DAEMON_TOKEN_SIGNING_KEY DATABASE_URL SUPABASE_URL ANTHROPIC_API_KEY DAYTONA_API_KEY DAYTONA_SNAPSHOTS S3_ENDPOINT GITHUB_APP_ID APNS_TEAM_ID SECRETS_ENCRYPTION_KEY CRON_SHARED_SECRET SUPABASE_SECRET_KEY; do
  printf '%s' "$out" | grep -q "$v" || { echo "      --check-config did not name $v"; code=99; }
done
printf '%s' "$out" | grep -q '^nanode-control would not start' || code=98
result "--check-config exits 1 on an empty environment and names the variables" "$([ "$code" = 1 ] && echo 0 || echo 1)"

# --- The service starts and answers /healthz, on a database of its own in
# the development Postgres. Nothing else is reached at start but the
# stand-in below: the other addresses are loopback ports nothing listens on. It shares the host's
# network, so it listens on loopback only.
ADMIN_URL="$(scripts/dev-db.sh start)"
db_name="nanode_image_check_$$"
psql -X -q "$ADMIN_URL" -c "create database $db_name" >/dev/null
DB_URL="${ADMIN_URL%/*}/$db_name"
psql -X -q "$DB_URL" -f supabase/local/auth.sql >/dev/null
port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
# The service checks at start that each Daytona snapshot is an active VM
# (decision 0020, rule 3). A stand-in for Daytona's snapshot route answers
# every snapshot as one; nothing else of Daytona is reached at start.
daytona_port="$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
python3 -c '
import http.server, json, sys
class Snapshot(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps({"name": self.path.rsplit("/", 1)[-1], "state": "active", "sandboxClass": "linux-vm"}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *args):
        pass
http.server.HTTPServer(("127.0.0.1", int(sys.argv[1])), Snapshot).serve_forever()
' "$daytona_port" &
daytona_pid=$!
container="$(docker run -d --network host \
  -e PORT="$port" -e NANODE_BIND_ADDR=127.0.0.1 -e PUBLIC_BASE_URL="http://127.0.0.1:$port" -e DATABASE_URL="$DB_URL" \
  -e SUPABASE_URL=http://127.0.0.1:1 -e ANTHROPIC_BASE_URL=http://127.0.0.1:1 -e NANODE_ALLOWED_USERS='*' \
  -e ANTHROPIC_API_KEY=sk-ant-fake-image-check \
  -e DAYTONA_API_URL="http://127.0.0.1:$daytona_port/api" -e DAYTONA_API_KEY=nanode-dummy-image-check \
  -e DAYTONA_SNAPSHOTS='{"default": {"medium": "nanode-vm-image-check"}}' \
  -e DAEMON_TOKEN_SIGNING_KEY="$(openssl rand -base64 48)" \
  -e PROXY_TOKEN_SIGNING_KEY="$(openssl rand -base64 48)" \
  -e NANODE_ENV=image-check -e RUST_LOG=info \
  "$TAG")"
healthy=1
for _ in $(seq 120); do
  if curl -fs "http://127.0.0.1:$port/healthz" | grep -q '"ok":true'; then healthy=0; break; fi
  [ "$(docker inspect -f '{{.State.Running}}' "$container")" = true ] || break
  sleep 0.5
done
[ "$healthy" = 0 ] || docker logs "$container" 2>&1 | tail -20 | sed 's/^/      /'
result "the service starts on the dev database and answers /healthz" $healthy
# The process's real user, from /proc where the daemon is on this
# computer, else from docker top.
pid="$(docker inspect -f '{{.State.Pid}}' "$container")"
uid="$(awk '/^Uid:/ {print $2}' "/proc/$pid/status" 2>/dev/null || true)"
[ -n "$uid" ] || uid="$(docker top "$container" -o uid,comm 2>/dev/null | awk '$2 == "nanode-control" {print $1}' || true)"
[ -n "$uid" ] && [ "$uid" != 0 ] && [ "$uid" != root ]
result "it runs as uid ${uid:-?}, not root" $?
migrated="$(psql -X -At "$DB_URL" -c "select count(*) from _sqlx_migrations where success" 2>/dev/null || echo 0)"
[ "$migrated" = "$(ls supabase/migrations/*.sql | wc -l)" ]
result "it applied the migrations it carries ($migrated)" $?
docker stop -t 10 "$container" >/dev/null
[ "$(docker inspect -f '{{.State.ExitCode}}' "$container")" = 0 ]
result "it stops cleanly on SIGTERM" $?

size="$(docker image inspect -f '{{.Size}}' "$TAG")"
echo "size  $(( size / 1000000 )) MB ($size bytes)"
[ "$fail" = 0 ] && echo "image $TAG is laid out as expected" || { echo "image $TAG failed its checks" >&2; exit 1; }
