#!/usr/bin/env bash
# Build the sandbox image and check that it is laid out as Nanode expects.
# Usage: scripts/build-sandbox-image.sh [tag]        (default nanode-sandbox:dev)
# Environment:
#   NANODE_BUILD_CA_BUNDLE  a CA bundle for builds behind a TLS-inspecting proxy
#   NANODE_BUILD_NETWORK    passed to `docker build --network` (for example `host`)
#   CARGO_BUILD_JOBS        how many jobs the daemon's build may use
#   NANODE_IMAGE_SOURCE     a repository URL for the image's
#                           org.opencontainers.image.source label (GitHub's
#                           registry links the package to that repository)
#   NANODE_IMAGE_REVISION   the git commit, for org.opencontainers.image.revision
# The image is always built for linux/amd64, the only architecture Daytona
# runs (its snapshots page: "--platform=linux/amd64 ... is required when
# building the Docker image if your machine is running on a different
# architecture"). On another architecture Docker builds and runs it under
# emulation, which is slow.
set -euo pipefail
cd "$(dirname "$0")/.."

TAG="${1:-nanode-sandbox:dev}"
PLATFORM=linux/amd64
args=(--platform "$PLATFORM" -f images/sandbox/Dockerfile -t "$TAG" --build-arg "NANODE_BASE_IMAGE=$TAG")
[ -n "${NANODE_IMAGE_SOURCE:-}" ] && args+=(--label "org.opencontainers.image.source=$NANODE_IMAGE_SOURCE")
[ -n "${NANODE_IMAGE_REVISION:-}" ] && args+=(--label "org.opencontainers.image.revision=$NANODE_IMAGE_REVISION")
[ -n "${NANODE_BUILD_NETWORK:-}" ] && args+=(--network "$NANODE_BUILD_NETWORK")
[ -n "${NANODE_BUILD_CA_BUNDLE:-}" ] && args+=(--secret "id=extra_ca,src=${NANODE_BUILD_CA_BUNDLE}")
for v in HTTP_PROXY HTTPS_PROXY NO_PROXY http_proxy https_proxy no_proxy CARGO_BUILD_JOBS; do
  [ -n "${!v:-}" ] && args+=(--build-arg "$v=${!v}")
done
DOCKER_BUILDKIT=1 docker build "${args[@]}" .

fail=0
arch="$(docker image inspect -f '{{.Os}}/{{.Architecture}}' "$TAG")"
if [ "$arch" = "$PLATFORM" ]; then echo "ok    the image is for $PLATFORM"; else echo "FAIL  the image is for $arch, not $PLATFORM"; fail=1; fi
if [ -n "${NANODE_IMAGE_SOURCE:-}" ]; then
  label="$(docker image inspect -f '{{index .Config.Labels "org.opencontainers.image.source"}}' "$TAG")"
  if [ "$label" = "$NANODE_IMAGE_SOURCE" ]; then echo "ok    it names its source ($label)"; else echo "FAIL  its source label is \"$label\""; fail=1; fi
fi
check() { # check <description> <command...>   passes when the command succeeds
  local what="$1"; shift
  if docker run --rm --platform "$PLATFORM" --network none --entrypoint /bin/bash "$TAG" -c "$*" >/dev/null 2>&1; then
    echo "ok    $what"
  else
    echo "FAIL  $what"; fail=1
  fi
}
check "the daemon runs"                       '/opt/nanode/bin/nanoded --version'
check "the harness runs"                      '/opt/nanode/pi/node_modules/.bin/pi --version'
check "Claude Code runs, at its pinned version" 'DISABLE_UPDATES=1 /opt/nanode/claude/claude --version | grep -q "^2\.1\.346 "'
check "the agent cannot write Claude Code"    '! sudo -n -u agent test -w /opt/nanode/claude/node_modules/@anthropic-ai/claude-code-linux-x64/claude'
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
# The desktop's programs, each run as the agent user on a display of its own.
as_agent() { # as_agent <description> <command>   runs it with DISPLAY=:5 up
  local x='Xvfb :5 -screen 0 1280x800x24 -nolisten tcp >/dev/null 2>&1 & export DISPLAY=:5; for i in $(seq 50); do xdpyinfo >/dev/null 2>&1 && break; sleep 0.1; done;'
  check "$1" "sudo -n -H -u agent bash -c '$x $2'"
}
check "the desktop's programs are there"      'for p in Xvfb openbox x11vnc xdotool xprop xdpyinfo xev scrot import ffmpeg ffprobe chromium; do command -v $p || exit 1; done'
check "noVNC's pages are there"               'test -f /usr/share/novnc/vnc.html'
check "the X socket directory is shared"      'test "$(stat -c %U:%a /tmp/.X11-unix)" = root:1777'
check "node is the image's own"               'test "$(command -v node)" = /usr/local/bin/node && node --version | grep -q "^v22\."'
check "Chromium has all its libraries"        '! ldd /opt/chromium/chrome | grep -q "not found"'
as_agent "the display server runs"            'xdpyinfo | grep -q "dimensions: *1280x800"'
as_agent "the window manager runs"            'openbox --sm-disable & sleep 1; kill -0 $!'
as_agent "the VNC server listens on loopback" 'x11vnc -display :5 -localhost -nopw -norc -quiet -rfbport 5905 >/dev/null 2>&1 & for i in $(seq 50); do nc -z 127.0.0.1 5905 && exit 0; sleep 0.1; done; exit 1'
# The bridge is given its listening socket as standard input and serves only under its path.
as_agent "the web bridge serves noVNC"        'export NANODE_VNC_PASSWORD=pw NANODE_WEB_PATH=/image-check-path-0123456789/; python3 -c "import os,socket; s=socket.socket(); s.bind((\"127.0.0.1\",5906)); s.listen(8); os.dup2(s.fileno(),0); os.execv(\"/opt/nanode/bin/nanoded\",[\"nanoded\",\"desktop-bridge\",\"--vnc-port\",\"5905\",\"--web\",\"/usr/share/novnc\"])" & u=http://127.0.0.1:5906; for i in $(seq 50); do curl -fs $u/image-check-path-0123456789/vnc.html >/dev/null && break; sleep 0.1; done; curl -fs $u/image-check-path-0123456789/vnc.html | grep -qi novnc && ! curl -fs $u/vnc.html >/dev/null'
as_agent "the web bridge needs its path"      'export NANODE_VNC_PASSWORD=pw; ! /opt/nanode/bin/nanoded desktop-bridge --vnc-port 5905 --web /usr/share/novnc </dev/null'
# Without a window manager, xdotool 3.20160805 on Xvfb leaves the pointer where it is.
as_agent "xdotool moves the pointer"          'openbox --sm-disable >/dev/null 2>&1 & sleep 1; xdotool mousemove 10 20 && xdotool getmouselocation | grep -q "x:10 y:20"'
as_agent "scrot and import take screenshots"  'scrot /tmp/s.png && test -s /tmp/s.png && import -window root /tmp/i.png && test -s /tmp/i.png'
as_agent "ffmpeg records the display as H.264" 'ffmpeg -loglevel error -f x11grab -video_size 1280x800 -framerate 10 -i :5 -t 1 -c:v libx264 -pix_fmt yuv420p /tmp/r.mp4 && ffprobe -v error -select_streams v -show_entries stream=codec_name -of csv=p=0 /tmp/r.mp4 | grep -qx h264'
as_agent "Chromium runs headless"             'chromium --headless=new --no-sandbox --disable-gpu --dump-dom about:blank | grep -qi "<html"'
as_agent "Chromium runs on the display"       'chromium --no-sandbox --no-first-run --user-data-dir=/tmp/c --remote-debugging-port=9333 about:blank >/dev/null 2>&1 & for i in $(seq 150); do curl -fs http://127.0.0.1:9333/json/version >/dev/null && exit 0; sleep 0.1; done; exit 1'
# The metadata firewall, added by the daemon's own code: `nanoded firewall`
# is what the daemon does at start with NANODE_FIREWALL=metadata. These run
# as root in a container with a network, most with NET_ADMIN.
check_net() { # check_net <description> <docker run options> <command>
  local what="$1" opts="$2"; shift 2
  # shellcheck disable=SC2086
  if docker run --rm --platform "$PLATFORM" $opts --user root --entrypoint /bin/bash "$TAG" -c "$*" >/dev/null 2>&1; then
    echo "ok    $what"
  else
    echo "FAIL  $what"; fail=1
  fi
}
# fw adds the rules; probe <host> <port> prints how a TCP connection ends
# within two seconds: connected, or the error's name.
fw='fw() { /opt/nanode/bin/nanoded firewall; };
probe() { timeout 3 python3 -c "
import socket, sys
s = socket.socket(socket.AF_INET6 if \":\" in sys.argv[1] else socket.AF_INET)
s.settimeout(2)
try:
    s.connect((sys.argv[1], int(sys.argv[2]))); print(\"connected\")
except Exception as e:
    print(type(e).__name__)
" "$1" "$2"; };'
# IPv4 only: an IPv6 address is tried (here the IPv4 one written as IPv6)
# only where the kernel has IPv6 at all.
metadata='169.254.169.254 169.254.170.2 169.254.170.23 100.100.100.200'
check_net "the firewall's tool is there"      '--network none' 'test -x /usr/sbin/nft'
check_net "the firewall rules are added and read back" '--cap-add NET_ADMIN' "$fw"' fw'
check_net "the metadata addresses are refused at once" '--cap-add NET_ADMIN' "$fw"' fw && a="'"$metadata"'"; python3 -c "import socket; socket.socket(socket.AF_INET6)" 2>/dev/null && a="$a ::ffff:169.254.169.254"; for h in $a; do test "$(probe $h 80)" = ConnectionRefusedError || exit 1; done'
check_net "UDP to them is refused too"        '--cap-add NET_ADMIN' "$fw"' fw && python3 -c "
import socket, time
u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
u.settimeout(1)
u.connect((\"169.254.169.254\", 53))
try:
    u.send(b\"x\"); time.sleep(0.3); u.send(b\"x\"); u.recv(1)
except TimeoutError:
    raise SystemExit(1)
except OSError:
    raise SystemExit(0)
raise SystemExit(1)
"'
check_net "a public address is not affected"  '--cap-add NET_ADMIN' "$fw"' before=$(probe 1.1.1.1 443); fw && test "$(probe 1.1.1.1 443)" = "$before" && test "$before" != ConnectionRefusedError'
check_net "applying twice leaves one set of rules" '--cap-add NET_ADMIN' "$fw"' fw && fw && test "$(nft list tables | grep -c nanode)" = 1 && test "$(nft list table inet nanode | grep -c reject)" = 4'
check_net "the agent user cannot remove them" '--cap-add NET_ADMIN' "$fw"' fw && ! sudo -n -u agent nft delete table inet nanode && nft list table inet nanode >/dev/null'
check_net "without NET_ADMIN it fails and says why" '' "$fw"' out=$(fw 2>&1); test $? -ne 0 && echo "$out" | grep -q "rules could not be added" && echo "$out" | grep -q "Operation not permitted"'
# The provider's own ports, closed to the agent user (H2): what the daemon
# does at start with NANODE_FIREWALL_CLOSED_PORTS, as the Daytona adapter
# sets it. fwp adds the rules; listen <port> serves a port on every address
# (IPv6 too where the kernel has it); as <user> <host> <port> probes as that
# user; hosts lists loopback, the container's own address, and ::1 and the
# IPv4-mapped loopback where the kernel has IPv6.
ports='fwp() { NANODE_FIREWALL_CLOSED_PORTS=2280,22220,22222,33333 /opt/nanode/bin/nanoded firewall; };
cat > /tmp/probe.py <<"EOF"
import socket, sys
s = socket.socket(socket.AF_INET6 if ":" in sys.argv[1] else socket.AF_INET)
s.settimeout(2)
try:
    s.connect((sys.argv[1], int(sys.argv[2]))); print("connected")
except Exception as e:
    print(type(e).__name__)
EOF
v6=; python3 -c "import socket; socket.socket(socket.AF_INET6).bind((\"::1\", 0))" 2>/dev/null && v6=1;
listen() { python3 -c "
import socket, sys, time
if sys.argv[2]:
    s = socket.socket(socket.AF_INET6); s.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 0); s.bind((\"::\", int(sys.argv[1])))
else:
    s = socket.socket(); s.bind((\"0.0.0.0\", int(sys.argv[1])))
s.listen(64); time.sleep(120)
" "$1" "$v6" & for i in $(seq 50); do test "$(python3 /tmp/probe.py 127.0.0.1 $1)" = connected && return 0; sleep 0.1; done; return 1; };
as() { timeout 5 sudo -n -u "$1" python3 /tmp/probe.py "$2" "$3"; };
own=$(hostname -I | cut -d" " -f1); test -n "$own" || exit 1;
hosts="127.0.0.1 $own"; test -n "$v6" && hosts="$hosts ::1 ::ffff:127.0.0.1";'
check_net "the agent user reaches the provider's ports before" '--cap-add NET_ADMIN' "$ports"' listen 2280 && for h in $hosts; do test "$(as agent $h 2280)" = connected || exit 1; done'
check_net "the provider's ports are closed to the agent user" '--cap-add NET_ADMIN' "$ports"' listen 2280 && listen 33333 && fwp && for p in 2280 33333; do for h in $hosts; do test "$(as agent $h $p)" = ConnectionRefusedError || exit 1; done; done'
check_net "root and the sandbox's user still reach them" '--cap-add NET_ADMIN' "$ports"' listen 2280 && fwp && for h in $hosts; do test "$(python3 /tmp/probe.py $h 2280)" = connected && test "$(as daytona $h 2280)" = connected || exit 1; done'
check_net "the agent user reaches its other ports" '--cap-add NET_ADMIN' "$ports"' listen 8080 && fwp && for h in $hosts; do test "$(as agent $h 8080)" = connected || exit 1; done'
check_net "with the ports, applying twice leaves one set" '--cap-add NET_ADMIN' "$ports"' fwp && fwp && test "$(nft list tables | grep -c nanode)" = 1 && test "$(nft list table inet nanode | grep -c reject)" = 5 && nft list table inet nanode | grep -q "meta skuid $(id -u agent) tcp dport { 2280, 22220, 22222, 33333 } reject"'
check_net "the agent user cannot remove the ports rule" '--cap-add NET_ADMIN' "$ports"' listen 2280 && fwp && ! sudo -n -u agent nft delete table inet nanode && ! sudo -n -u agent nft flush ruleset && test "$(as agent 127.0.0.1 2280)" = ConnectionRefusedError'
check_net "ports with no agent user fail and say why" '--cap-add NET_ADMIN' "$ports"' mv /etc/nanode/agent-user /etc/nanode/agent-user.off && out=$(fwp 2>&1); test $? -ne 0 && echo "$out" | grep -q "no agent user"'
check "no setuid file beyond the stock ones" 'test -z "$(find / -xdev -perm -4000 -type f 2>/dev/null | grep -Ev "^/usr/(bin/(su|sudo|mount|umount|passwd|chsh|chfn|gpasswd|newgrp)|lib/openssh/ssh-keysign|lib/dbus-1.0/dbus-daemon-launch-helper)$")"'
[ "$fail" = 0 ] && echo "image $TAG is laid out as expected" || { echo "image $TAG failed its checks" >&2; exit 1; }
