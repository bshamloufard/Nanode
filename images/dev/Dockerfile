# A Linux to run the fake stack (scripts/dev-up.sh) in, for computers that
# are not Linux: the daemon and the local sandbox provider need Linux's
# /proc. scripts/mac-dev-up.sh builds it and runs it; the source is not in
# the image but bind-mounted at /work, and the Linux build (target/) and the
# harness's packages (harness/node_modules) live in volumes over it, so the
# host's own target/ and node_modules are never touched.
#
#   docker build -t nanode-dev:local \
#     --build-context claude-code=images/sandbox/claude-code images/dev
#
# Debian rather than Ubuntu: on arm64 Chrome for Testing has no build and
# Ubuntu's chromium is a snap, while Debian's chromium package is a plain
# arm64 and amd64 binary.
FROM rust:1.97.0-bookworm

ARG NODE_VERSION=22.23.5
ARG DEBIAN_FRONTEND=noninteractive

# The stack: Postgres (server and psql), curl, openssl, git, python3; iptables
# for the port redirect in entrypoint.sh. Then the screen, as
# images/sandbox/Dockerfile has it: Xvfb, openbox, x11vnc, noVNC, xdotool,
# xprop (x11-utils), screenshots and video, and a Chromium.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl openssl git python3 procps psmisc iproute2 iptables \
      jq less util-linux coreutils \
      postgresql postgresql-client \
      xvfb xauth openbox x11vnc novnc websockify xdotool x11-utils \
      scrot imagemagick ffmpeg chromium \
      fonts-liberation fonts-dejavu-core fonts-noto-color-emoji \
 && rm -rf /var/lib/apt/lists/* \
 && install -d -m 1777 -o root -g root /tmp/.X11-unix \
 && test -f /usr/share/novnc/vnc.html \
 && chromium --version

# Node from the official tarball, checked against the release's checksum
# file, ahead of Debian's on PATH.
RUN set -eu; \
    arch="$(dpkg --print-architecture)"; \
    case "$arch" in amd64) n=x64 ;; arm64) n=arm64 ;; *) echo "unsupported architecture $arch" >&2; exit 1 ;; esac; \
    cd /tmp; \
    curl -fsSLO "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-${n}.tar.xz"; \
    curl -fsSLO "https://nodejs.org/dist/v${NODE_VERSION}/SHASUMS256.txt"; \
    grep " node-v${NODE_VERSION}-linux-${n}.tar.xz\$" SHASUMS256.txt | sha256sum -c -; \
    tar -xJf "node-v${NODE_VERSION}-linux-${n}.tar.xz" -C /usr/local --strip-components=1 --no-same-owner; \
    rm -f node-v*.tar.xz SHASUMS256.txt; \
    node --version; npm --version

# The pinned Claude Code, from the sandbox image's lockfile, in this
# machine's build; the stack's threads on Anthropic's models run it.
COPY --from=claude-code package.json package-lock.json /opt/nanode/claude/
RUN cd /opt/nanode/claude && npm ci --ignore-scripts --no-audit --no-fund \
 && npm cache clean --force \
 && ln -s node_modules/@anthropic-ai/claude-code-linux-*/claude claude \
 && DISABLE_UPDATES=1 ./claude --version
ENV PATH=/opt/nanode/claude:$PATH

# rust-toolchain.toml's components, so nothing is downloaded at run time
# by a user who may not write to rustup's directory.
RUN rustup component add rustfmt clippy && cargo --version

# The stack runs as an unprivileged user: Postgres refuses root, and a
# thread whose agent runs as root carries a warning. The entrypoint starts
# as root only to add the port redirect and to give that user the volumes.
RUN useradd --create-home --shell /bin/bash --uid 1000 dev
COPY entrypoint.sh /usr/local/bin/nanode-dev-entrypoint
RUN chmod 0755 /usr/local/bin/nanode-dev-entrypoint

ENV CARGO_BUILD_JOBS=4 \
    CARGO_TERM_COLOR=never
WORKDIR /work
ENTRYPOINT ["/usr/local/bin/nanode-dev-entrypoint"]
