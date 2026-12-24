# The Nanode sandbox image: what every thread's machine starts from.
#
# Build from the repository root (the context must hold the workspace):
#   docker build -f images/sandbox/Dockerfile -t nanode-sandbox:dev .
# or run scripts/build-sandbox-image.sh, which also checks the result.
#
# Layout the rest of Nanode relies on (docs/contracts/sandbox-provider.md,
# docs/contracts/harness-pi.md, docs/contracts/harness-claude-code.md,
# decisions 0015 and 0032):
#   /opt/nanode/bin/nanoded              the daemon; started as root by the adapter
#   /opt/nanode/pi/node_modules/.bin/pi  the pinned harness
#   /opt/nanode/claude/claude            the pinned Claude Code, for Anthropic's models
#   /opt/nanode/extensions/nanode        Nanode's harness extension
#   /opt/nanode/base                     the image's package lists (capsule recipe)
#   /etc/nanode/agent-user               the name of the unprivileged agent user
#   /var/lib/nanode                      NANODE_HOME (root)
#   /workspace                           NANODE_WORKSPACE (the agent user's)
# Users: `daytona` is the adapter's user and may sudo; `agent` runs the
# harness and every tool, and may not. The agent cannot reach Daytona's own
# daemon inside the machine either (its toolbox runs commands for anyone
# who reaches it): the daemon closes those ports to the agent user.
#
# Behind a proxy that re-signs TLS, pass its CA bundle as a build secret
# (`--secret id=extra_ca,src=/path/to/bundle.crt`); it is used during the
# build and is not left in the image.

# ---- the daemon -------------------------------------------------------
FROM rust:1.97-slim-bookworm AS daemon
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml rustfmt.toml ./
COPY crates ./crates
# Empty means cargo's default (one job per CPU).
ARG CARGO_BUILD_JOBS=
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    --mount=type=secret,id=extra_ca,required=false \
    if [ -z "$CARGO_BUILD_JOBS" ]; then unset CARGO_BUILD_JOBS; fi; \
    if [ -s /run/secrets/extra_ca ]; then export SSL_CERT_FILE=/run/secrets/extra_ca CARGO_HTTP_CAINFO=/run/secrets/extra_ca; fi; \
    cargo build --release --locked -p nanode-daemon --bin nanoded \
 && cp target/release/nanoded /nanoded

# ---- the machine ------------------------------------------------------
FROM ubuntu:24.04

ARG NODE_VERSION=22.23.5
ARG DEBIAN_FRONTEND=noninteractive

# Tools an agent expects on a development machine, and nftables: with
# NANODE_FIREWALL=metadata the daemon refuses the cloud metadata addresses,
# and with NANODE_FIREWALL_CLOSED_PORTS it closes the provider's own ports
# to the agent user, with `nft` before the agent runs
# (crates/nanode-daemon/src/firewall.rs).
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl wget gnupg nftables \
      git git-lfs openssh-client \
      sudo procps psmisc iproute2 iputils-ping dnsutils netcat-openbsd \
      build-essential pkg-config cmake \
      python3 python3-pip python3-venv python-is-python3 \
      jq ripgrep fd-find tree less file patch diffutils \
      zip unzip xz-utils bzip2 zstd \
      vim-tiny nano locales tzdata util-linux \
 && locale-gen en_US.UTF-8 \
 && rm -rf /var/lib/apt/lists/*
ENV LANG=en_US.UTF-8

# The desktop (docs/history/specs/p5-desktop.md). Nothing here runs until a thread
# asks for a screen; the daemon then starts it as the agent user.
#   display server, window manager, VNC server: xvfb, openbox, x11vnc
#   noVNC's pages in /usr/share/novnc, served by `nanoded desktop-bridge`
#   input and inspection: xdotool, x11-utils (xprop, xdpyinfo, xev)
#   screenshots and video: scrot, imagemagick (import), ffmpeg (ffprobe)
# The novnc package depends on Ubuntu's nodejs; /usr/local/bin comes first
# on PATH, so `node` stays the one installed below. The last group is what
# Chrome for Testing links against (its deb.deps, under Ubuntu 24.04's names).
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      xvfb xauth openbox x11vnc novnc xdotool x11-utils \
      scrot imagemagick ffmpeg \
      fonts-liberation fonts-dejavu-core fonts-noto-color-emoji \
      libasound2t64 libatk-bridge2.0-0t64 libatk1.0-0t64 libatspi2.0-0t64 \
      libcairo2 libcups2t64 libcurl4t64 libdbus-1-3 libexpat1 libgbm1 \
      libglib2.0-0t64 libgtk-3-0t64 libnspr4 libnss3 libpango-1.0-0 libudev1 \
      libvulkan1 libx11-6 libxcb1 libxcomposite1 libxdamage1 libxext6 \
      libxfixes3 libxkbcommon0 libxrandr2 xdg-utils \
 && rm -rf /var/lib/apt/lists/* \
 && install -d -m 1777 -o root -g root /tmp/.X11-unix \
 && test -f /usr/share/novnc/vnc.html

# Chromium: Ubuntu 24.04's package only installs a snap, so the image takes
# Chrome for Testing, pinned by version and checked against its sha256. It
# is published for x86-64 only.
ARG CHROME_VERSION=158.0.8127.36
ARG CHROME_SHA256=dba9cc838e1ce269c33ea68170881127bd15d078fc3ca5891c90802819a4d7c7
RUN --mount=type=secret,id=extra_ca,required=false set -eu; \
    if [ -s /run/secrets/extra_ca ]; then export CURL_CA_BUNDLE=/run/secrets/extra_ca; fi; \
    arch="$(dpkg --print-architecture)"; \
    [ "$arch" = amd64 ] || { echo "no Chrome for Testing build for $arch" >&2; exit 1; }; \
    cd /tmp; \
    curl -fsSL -o chrome.zip "https://storage.googleapis.com/chrome-for-testing-public/${CHROME_VERSION}/linux64/chrome-linux64.zip"; \
    echo "${CHROME_SHA256}  chrome.zip" | sha256sum -c -; \
    unzip -q chrome.zip; \
    mv chrome-linux64 /opt/chromium; \
    rm -f chrome.zip; \
    chown -R root:root /opt/chromium; chmod -R go-w /opt/chromium; \
    ln -s /opt/chromium/chrome /usr/local/bin/chromium; \
    chromium --version

# Node from the official tarball, checked against the release's checksum file.
RUN --mount=type=secret,id=extra_ca,required=false set -eu; \
    if [ -s /run/secrets/extra_ca ]; then export CURL_CA_BUNDLE=/run/secrets/extra_ca; fi; \
    arch="$(dpkg --print-architecture)"; \
    case "$arch" in amd64) n=x64 ;; arm64) n=arm64 ;; *) echo "unsupported architecture $arch" >&2; exit 1 ;; esac; \
    cd /tmp; \
    curl -fsSLO "https://nodejs.org/dist/v${NODE_VERSION}/node-v${NODE_VERSION}-linux-${n}.tar.xz"; \
    curl -fsSLO "https://nodejs.org/dist/v${NODE_VERSION}/SHASUMS256.txt"; \
    grep " node-v${NODE_VERSION}-linux-${n}.tar.xz\$" SHASUMS256.txt | sha256sum -c -; \
    tar -xJf "node-v${NODE_VERSION}-linux-${n}.tar.xz" -C /usr/local --strip-components=1 --no-same-owner; \
    rm -f node-v*.tar.xz SHASUMS256.txt; \
    node --version; npm --version

# The two users (decision 0015). Ubuntu's stock `ubuntu` user goes: it has
# sudo in some base images and nothing here uses it.
RUN set -eu; \
    if id ubuntu >/dev/null 2>&1; then userdel -r ubuntu 2>/dev/null || userdel ubuntu; fi; \
    useradd --create-home --shell /bin/bash --uid 1000 daytona; \
    useradd --create-home --shell /bin/bash --uid 1001 agent; \
    echo 'daytona ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/daytona; \
    chmod 0440 /etc/sudoers.d/daytona; \
    visudo -cf /etc/sudoers.d/daytona; \
    install -d -m 0755 -o root -g root /etc/nanode /opt/nanode /opt/nanode/bin /opt/nanode/extensions; \
    printf 'agent\n' > /etc/nanode/agent-user; chmod 0644 /etc/nanode/agent-user; \
    install -d -m 0755 -o root -g root /var/lib/nanode; \
    install -d -m 0755 -o agent -g agent /workspace

# The pinned harness, exactly as the lockfile says, with no install scripts.
COPY harness/package.json harness/package-lock.json /opt/nanode/pi/
RUN --mount=type=secret,id=extra_ca,required=false \
    if [ -s /run/secrets/extra_ca ]; then export NODE_EXTRA_CA_CERTS=/run/secrets/extra_ca; fi; \
    cd /opt/nanode/pi && npm ci --ignore-scripts --omit=dev --no-audit --no-fund \
 && npm cache clean --force \
 && /opt/nanode/pi/node_modules/.bin/pi --version

# The pinned Claude Code (decision 0032): its native Linux x64 build, from
# the lockfile (the registry's integrity hash), with no install scripts and
# no Node at run time. It never updates itself: the daemon sets
# DISABLE_UPDATES, and the agent cannot write here.
COPY images/sandbox/claude-code/package.json images/sandbox/claude-code/package-lock.json /opt/nanode/claude/
RUN --mount=type=secret,id=extra_ca,required=false \
    if [ -s /run/secrets/extra_ca ]; then export NODE_EXTRA_CA_CERTS=/run/secrets/extra_ca; fi; \
    cd /opt/nanode/claude && npm ci --ignore-scripts --omit=dev --no-audit --no-fund \
 && npm cache clean --force \
 && ln -s node_modules/@anthropic-ai/claude-code-linux-x64/claude /opt/nanode/claude/claude \
 && DISABLE_UPDATES=1 /opt/nanode/claude/claude --version

COPY extensions/nanode /opt/nanode/extensions/nanode
COPY --from=daemon /nanoded /opt/nanode/bin/nanoded

# Nothing of Nanode's may be writable by the agent.
RUN chown -R root:root /opt/nanode /etc/nanode && chmod -R go-w /opt/nanode /etc/nanode \
 && /opt/nanode/bin/nanoded --version

# The base lists the capsule's environment recipe compares with
# (docs/contracts/capsule.md): what the image itself installs, in the forms
# the daemon reads (apt package names, global npm `name@version`, pip
# `name==version`), and the image's name. The last step, so they describe
# the finished image.
ARG NANODE_BASE_IMAGE=nanode-sandbox
RUN set -eu; \
    install -d -m 0755 -o root -g root /opt/nanode/base; \
    dpkg-query -W -f='${binary:Package}\n' | sort > /opt/nanode/base/apt.txt; \
    npm ls -g --depth=0 --json | jq -r '.dependencies // {} | to_entries[] | "\(.key)@\(.value.version)"' | sort > /opt/nanode/base/npm-global.txt; \
    python3 -m pip list --format=freeze --disable-pip-version-check | sort > /opt/nanode/base/pip.txt; \
    printf '%s\n' "$NANODE_BASE_IMAGE" > /opt/nanode/base/image; \
    chmod 0644 /opt/nanode/base/*; \
    test -s /opt/nanode/base/apt.txt && test -s /opt/nanode/base/npm-global.txt && test -s /opt/nanode/base/pip.txt

ENV NANODE_HOME=/var/lib/nanode \
    NANODE_WORKSPACE=/workspace
WORKDIR /workspace
USER daytona
# A sandbox is kept alive by its provider; the adapter starts the daemon.
CMD ["sleep", "infinity"]
