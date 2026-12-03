#!/usr/bin/env bash
# Build the sandbox image and check that it is laid out as Nanode expects.
# Usage: scripts/build-sandbox-image.sh [tag]        (default nanode-sandbox:dev)
# Environment:
#   NANODE_BUILD_CA_BUNDLE  a CA bundle for builds behind a TLS-inspecting proxy
#   NANODE_BUILD_NETWORK    passed to `docker build --network` (for example `host`)
#   CARGO_BUILD_JOBS        how many jobs the daemon's build may use
set -euo pipefail
cd "$(dirname "$0")/.."

TAG="${1:-nanode-sandbox:dev}"
args=(-f images/sandbox/Dockerfile -t "$TAG" --build-arg "NANODE_BASE_IMAGE=$TAG")
[ -n "${NANODE_BUILD_NETWORK:-}" ] && args+=(--network "$NANODE_BUILD_NETWORK")
[ -n "${NANODE_BUILD_CA_BUNDLE:-}" ] && args+=(--secret "id=extra_ca,src=${NANODE_BUILD_CA_BUNDLE}")
for v in HTTP_PROXY HTTPS_PROXY NO_PROXY http_proxy https_proxy no_proxy CARGO_BUILD_JOBS; do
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
as_agent "the web bridge serves noVNC"        'echo pw | /opt/nanode/bin/nanoded desktop-bridge --port 0 --vnc-port 5905 --web /usr/share/novnc >/tmp/bridge & for i in $(seq 50); do p=$(sed -n "s/^PORT=//p" /tmp/bridge); [ -n "$p" ] && break; sleep 0.1; done; curl -fs "http://127.0.0.1:$p/vnc.html" | grep -qi novnc'
# Without a window manager, xdotool 3.20160805 on Xvfb leaves the pointer where it is.
as_agent "xdotool moves the pointer"          'openbox --sm-disable >/dev/null 2>&1 & sleep 1; xdotool mousemove 10 20 && xdotool getmouselocation | grep -q "x:10 y:20"'
as_agent "scrot and import take screenshots"  'scrot /tmp/s.png && test -s /tmp/s.png && import -window root /tmp/i.png && test -s /tmp/i.png'
as_agent "ffmpeg records the display as H.264" 'ffmpeg -loglevel error -f x11grab -video_size 1280x800 -framerate 10 -i :5 -t 1 -c:v libx264 -pix_fmt yuv420p /tmp/r.mp4 && ffprobe -v error -select_streams v -show_entries stream=codec_name -of csv=p=0 /tmp/r.mp4 | grep -qx h264'
as_agent "Chromium runs headless"             'chromium --headless=new --no-sandbox --disable-gpu --dump-dom about:blank | grep -qi "<html"'
as_agent "Chromium runs on the display"       'chromium --no-sandbox --no-first-run --user-data-dir=/tmp/c --remote-debugging-port=9333 about:blank >/dev/null 2>&1 & for i in $(seq 150); do curl -fs http://127.0.0.1:9333/json/version >/dev/null && exit 0; sleep 0.1; done; exit 1'
check "no setuid file beyond the stock ones" 'test -z "$(find / -xdev -perm -4000 -type f 2>/dev/null | grep -Ev "^/usr/(bin/(su|sudo|mount|umount|passwd|chsh|chfn|gpasswd|newgrp)|lib/openssh/ssh-keysign|lib/dbus-1.0/dbus-daemon-launch-helper)$")"'
[ "$fail" = 0 ] && echo "image $TAG is laid out as expected" || { echo "image $TAG failed its checks" >&2; exit 1; }
