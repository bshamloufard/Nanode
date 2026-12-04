#!/usr/bin/env bash
# Build the sandbox image and check that it is laid out as Nanode expects.
# Usage: scripts/build-sandbox-image.sh [tag]        (default nanode-sandbox:dev)
# Environment:
#   NANODE_BUILD_CA_BUNDLE  a CA bundle for builds behind a TLS-inspecting proxy
#   NANODE_BUILD_NETWORK    passed to `docker build --network` (for example `host`)
set -euo pipefail
cd "$(dirname "$0")/.."

TAG="${1:-nanode-sandbox:dev}"
args=(-f images/sandbox/Dockerfile -t "$TAG" --build-arg "NANODE_BASE_IMAGE=$TAG")
[ -n "${NANODE_BUILD_NETWORK:-}" ] && args+=(--network "$NANODE_BUILD_NETWORK")
[ -n "${NANODE_BUILD_CA_BUNDLE:-}" ] && args+=(--secret "id=extra_ca,src=${NANODE_BUILD_CA_BUNDLE}")
for v in HTTP_PROXY HTTPS_PROXY NO_PROXY http_proxy https_proxy no_proxy; do
  [ -n "${!v:-}" ] && args+=(--build-arg "$v=${!v}")
done
DOCKER_BUILDKIT=1 docker build "${args[@]}" .

fail=0
check() { # check <description> <command...>   passes when the command succeeds
  local what="$1"; shift
  if docker run --rm --network none --entrypoint /bin/bash "$TAG" -c "$*" >/dev/null 2>&1; then
    echo "ok    $what"
  else
    echo "FAIL  $what"; fail=1
  fi
}
check "the daemon runs"                       '/opt/nanode/bin/nanoded --version'
check "the harness runs"                      '/opt/nanode/pi/node_modules/.bin/pi --version'
check "the extension is there"                'test -f /opt/nanode/extensions/nanode/index.ts'
check "the agent user is named"               'test "$(cat /etc/nanode/agent-user)" = agent && id agent'
check "that file is root's and not writable"  'test "$(stat -c %U:%a /etc/nanode/agent-user)" = root:644'
check "the adapter's user can become root"    'test "$(sudo -n id -u)" = 0'
check "the agent user cannot"                 '! sudo -n -u agent sudo -n true'
check "the agent user is in no admin group"   '! id -nG agent | grep -Eqw "sudo|admin|wheel|root|docker"'
check "the agent cannot write Nanode files"   '! sudo -n -u agent test -w /opt/nanode/bin/nanoded && ! sudo -n -u agent test -w /opt/nanode/extensions/nanode/index.ts && ! sudo -n -u agent test -w /etc/nanode/agent-user'
check "the agent cannot write NANODE_HOME"    '! sudo -n -u agent test -w /var/lib/nanode'
check "the agent owns the workspace"          'sudo -n -u agent test -w /workspace'
check "the daemon's user-switching tool is there" 'setpriv --version'
check "git, node and python are present"      'git --version && node --version && python3 --version && rg --version'
check "the base lists are there"              'for f in apt.txt npm-global.txt pip.txt image; do test -s /opt/nanode/base/$f || exit 1; done && grep -qx git /opt/nanode/base/apt.txt && grep -q "^npm@" /opt/nanode/base/npm-global.txt && grep -qi "^pip==" /opt/nanode/base/pip.txt'
check "the base lists are root's"             'test -z "$(find /opt/nanode/base ! -user root)" && ! sudo -n -u agent test -w /opt/nanode/base/apt.txt'
check "no setuid file beyond the stock ones"  'test -z "$(find / -xdev -perm -4000 -type f 2>/dev/null | grep -Ev "^/usr/(bin/(su|sudo|mount|umount|passwd|chsh|chfn|gpasswd|newgrp)|lib/openssh/ssh-keysign|lib/dbus-1.0/dbus-daemon-launch-helper)$")"'
[ "$fail" = 0 ] && echo "image $TAG is laid out as expected" || { echo "image $TAG failed its checks" >&2; exit 1; }
