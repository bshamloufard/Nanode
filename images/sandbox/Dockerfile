# The Nanode sandbox image: what every thread's machine starts from.
#
# Build from the repository root (the context must hold the workspace):
#   docker build -f images/sandbox/Dockerfile -t nanode-sandbox:dev .
# or run scripts/build-sandbox-image.sh, which also checks the result.
#
# Layout the rest of Nanode relies on (docs/contracts/sandbox-provider.md,
# docs/contracts/harness-pi.md, decision 0015):
#   /opt/nanode/bin/nanoded              the daemon; started as root by the adapter
#   /opt/nanode/pi/node_modules/.bin/pi  the pinned harness
#   /opt/nanode/extensions/nanode        Nanode's harness extension
#   /opt/nanode/base                     the image's package lists (capsule recipe)
#   /etc/nanode/agent-user               the name of the unprivileged agent user
#   /var/lib/nanode                      NANODE_HOME (root)
#   /workspace                           NANODE_WORKSPACE (the agent user's)
# Users: `daytona` is the adapter's user and may sudo; `agent` runs the
# harness and every tool, and may not.
#
# Behind a proxy that re-signs TLS, pass its CA bundle as a build secret
# (`--secret id=extra_ca,src=/path/to/bundle.crt`); it is used during the
# build and is not left in the image.

# ---- the daemon -------------------------------------------------------
FROM rust:1.97-slim-bookworm AS daemon
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml rustfmt.toml ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    --mount=type=secret,id=extra_ca,required=false \
    if [ -s /run/secrets/extra_ca ]; then export SSL_CERT_FILE=/run/secrets/extra_ca CARGO_HTTP_CAINFO=/run/secrets/extra_ca; fi; \
    cargo build --release --locked -p nanode-daemon --bin nanoded \
 && cp target/release/nanoded /nanoded

# ---- the machine ------------------------------------------------------
FROM ubuntu:24.04

ARG NODE_VERSION=22.23.5
ARG DEBIAN_FRONTEND=noninteractive

# Tools an agent expects on a development machine. The desktop (X server,
# window manager, VNC, browser, recorder) is added in phase 5.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl wget gnupg \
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
