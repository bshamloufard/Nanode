# The Nanode control plane: the release binary of nanode-control on a small
# runtime base that has CA certificates and the C runtime, and nothing else
# (no shell, no package manager), run as a user that is not root.
#
# Build from the repository root (the context must hold the workspace):
#   docker build -f images/control/Dockerfile -t nanode-control:dev .
# or run scripts/build-control-image.sh, which also checks the result.
#
# On Railway (decision 0012): deploy from the repository and point the
# service at this file, either with the service variable
# RAILWAY_DOCKERFILE_PATH=images/control/Dockerfile or with dockerfilePath
# in the API's serviceInstanceUpdate (Railway's documentation, "Manage
# services"), which also sets healthcheckPath to /healthz. Railway builds
# from the repository root. Railway sets PORT; the service listens on it on
# every IPv4 address (NANODE_BIND_ADDR, default 0.0.0.0, which Railway's
# documentation asks for; :: also takes IPv6, which Railway's private
# network needs in environments made before October 2025). Give every
# setting of .env.example as a service variable; nanode-control
# --check-config says what is missing. Railway's config-as-code file
# (railway.json or railway.toml) is deprecated and cannot be turned on for
# a new service, so there is none.
#
# No cache mount, so that Railway can build this file. Railway's
# documentation (Builds > Dockerfiles > Cache mounts) accepts a cache mount
# only in the form id=s/<service id>-<target path> with the service id
# written out ("Environment variables can't be used in cache mount IDs").
# A service id written here would tie the file to one Railway service, and
# a Railway staff answer on Railway's forum (2025-12, not the documentation)
# reports a build refused even with that form, fixed by removing the
# mounts. What Docker does keep is layers, so the dependencies have one of
# their own (the stage `skeleton` says how): a change to Nanode's code
# compiles Nanode's crates, and only a change to a manifest or to Cargo.lock
# compiles the rest again.
#
# The image runs nothing but the binary. At start the binary applies the
# migrations compiled into it (supabase/migrations; data-model.md), and
# stops with the --check-config lines if the settings would not start it.
# No setting or secret is in any layer: they come from the environment at
# run time. Railway accepts no mount but a cache mount with its own id
# (its builder stopped on a secret mount with "other mount types are not
# supported", 2026-12-04), so this file uses no mounts. Behind a proxy that
# re-signs TLS, the build stage needs that proxy's CA bundle:
# scripts/build-control-image.sh puts it in the build context as
# images/control/extra-ca.crt for the length of the build
# (NANODE_BUILD_CA_BUNDLE). The COPY below takes it when it is there and
# only build.sh when it is not. It stays in the build stage; the
# service's image is made from the binary alone.
#
# Both bases are pinned by tag and by the digest of the tag's multi-platform
# index, read from the registry on 2026-12-03.

# ---- the workspace without its code -------------------------------------
# Every manifest, and an empty program or library wherever a crate has one:
# enough for cargo to build the dependencies. This stage runs again whenever
# a crate changes, but Docker compares what is copied out of it by content,
# and that is the same until a manifest or a target's name changes.
FROM rust:1.97-slim-bookworm@sha256:2775a09d208ff0d7c1f50490c45b62db929e87ba1dcbc3f2132ac71a704bcdd3 AS skeleton
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
RUN set -eu; \
    find crates -type f ! -name Cargo.toml ! -path 'crates/*/src/lib.rs' ! -path 'crates/*/src/main.rs' \
      ! -path 'crates/*/src/bin/*.rs' ! -path 'crates/*/benches/*.rs' -delete; \
    find crates -type d -empty -delete; \
    for program in $(find crates -name '*.rs'); do echo 'fn main() {}' > "$program"; done; \
    for lib in crates/*/src/lib.rs; do : > "$lib"; done

# ---- the binary -------------------------------------------------------
FROM rust:1.97-slim-bookworm@sha256:2775a09d208ff0d7c1f50490c45b62db929e87ba1dcbc3f2132ac71a704bcdd3 AS build
WORKDIR /src
# Empty means cargo's default (one job per CPU).
ARG CARGO_BUILD_JOBS=
# The bracket makes the second name a pattern, which may match nothing.
COPY images/control/build.sh images/control/extra-ca.cr[t] /build-extra/
COPY --from=skeleton /src ./
# The dependencies. What was built of Nanode's own empty crates is removed:
# cargo tells old from new by a file's time, and a checkout can be older
# than this layer.
RUN /build-extra/build.sh && cargo clean --release $(ls crates | sed 's/^/-p /')
COPY crates ./crates
# The migrations and the local auth schema are compiled into the binary.
COPY supabase ./supabase
RUN /build-extra/build.sh && cp target/release/nanode-control /nanode-control

# ---- the service ------------------------------------------------------
# Debian 12's glibc, as the build stage's; the `nonroot` user is 65532.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
COPY --from=build --chown=0:0 --chmod=0755 /nanode-control /usr/local/bin/nanode-control
USER 65532:65532
ENV PORT=8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/nanode-control"]
