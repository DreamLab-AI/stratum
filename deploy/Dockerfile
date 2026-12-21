# syntax=docker/dockerfile:1.29.0@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183
# The BuildKit frontend, pinned by digest like the base images below (the digest of tag 1, which is 1.29.0 on 2026-12-13; Docker Hub registry API). Refresh it with the base images.
#
# Stratum runtime targets and the echo sidecar example:
#
#   node       stratumd, stratum-signer (for keymove) and the stratum client
#   signer     stratum-signer alone
#   gate       stratum-gate
#   pod        stratum-pod-launch and the unmodified solid-pod-rs-server
#   pod-proxy  stratum-pod-proxy (node daemon, deploy/compose.yml)
#   egress-jobs  stratum-egress-jobs (node daemon, deploy/compose.egress.yml)
#   runner     stratum-runner (tenant daemon, deploy/tenant-compose.yml)
#   report     stratum-report, the report application (a job image)
#   probe      stratum-probe, the test probe (a job image)
#   echo-sidecar  SDK example for development nodes
#   relay      stratum-relay (Step 4a federation relay)
#   egress     stratum-egress-proxy (Step 4b/4c allowlist HTTPS CONNECT proxy)
#   memory     stratum-memory (Step 4c external RuVector Postgres MCP sidecar)
#
# Build context is the repository root. deploy/compose.yml builds the first
# five, deploy/tenant-compose.yml the runner; the two job images by hand:
#   docker build -f deploy/Dockerfile --target node -t stratum-node:0.1.0-alpha.30 .
#   docker build -f deploy/Dockerfile --target report -t stratum-report:0.1.0-alpha.30 .
# No stage declares a VOLUME except node (Step 1's state volume): Docker
# gives every declared VOLUME an anonymous writable volume, and an image
# that declares one is refused by the runner and at approval.
#
# What comes from where (expectations E1.18 and E2.28):
#   - stratum-node-core, stratum-node-config: crates.io, pinned by checksum
#     in deploy/Cargo.lock.
#   - stratum-node-cli: crates.io, built with the lock file it ships, its
#     archive checked against deploy/stratum-node-cli.sha256.
#   - solid-pod-rs-server: crates.io at exactly SOLID_POD_RS_SERVER_VERSION,
#     its archive checked against deploy/solid-pod-rs-server.sha256 before
#     anything in it runs, built with the lock file packaged inside it and
#     default features.
#   - stratum-store, stratum-signer, stratum-controller, stratum-gate,
#     stratum-pod-launch, stratum-work-wire, stratum-pod-proxy,
#     stratum-runner, stratum-node-sdk, stratum-report, stratum-sessions: this repository
#     (the list in deploy/registry-workspace.sh). stratum-fake-docker is
#     test support and never built here.
# Every Rust binary is built with cargo-auditable, and the build fails if a
# binary lacks the .dep-v0 section that holds its dependency list.
#
# Both base images are pinned by digest. To move one, change the tag and the
# digest together. Each version string lives in one ARG below; after a bump,
# run deploy/refresh-lock.sh (see deploy/README.md).

ARG STRATUM_VERSION=0.1.0-alpha.30
ARG SOLID_POD_RS_SERVER_VERSION=0.5.0-alpha.29
ARG CARGO_AUDITABLE_VERSION=0.7.8
# Debian packages come from snapshot.debian.org at this timestamp, never from
# the live mirrors (D01, "zero floating apt-get"), so an image is rebuilt from
# its digest-pinned base and this value alone. Move it with the base images, to
# a time no earlier than theirs. Every Dockerfile in deploy/ that installs
# Debian packages carries the same value (checked by
# crates/stratum-e2e/tests/e2e/compose.rs, d01_apt_get_reads_a_pinned_debian_snapshot).
ARG DEBIAN_SNAPSHOT=20261208T000000Z


# --- Shared builder: toolchain, binutils for the section check, and
# cargo-auditable from crates.io, archive checked against its pin.
FROM rust:1.99-slim-bookworm@sha256:f2c004e3d2d8b547e8cf7ffbc29205385f4e71d23e53e4e383065db5e9f822cd AS tools
ARG CARGO_AUDITABLE_VERSION
ARG DEBIAN_SNAPSHOT

# The C compiler (gcc, libc6-dev) ships with the image; ring, secp256k1-sys
# and rusqlite's bundled SQLite need nothing else. binutils provides readelf.
RUN sed -i -e "s|http://deb.debian.org/debian-security|http://snapshot.debian.org/archive/debian-security/${DEBIAN_SNAPSHOT:?}|" -e "s|http://deb.debian.org/debian|http://snapshot.debian.org/archive/debian/${DEBIAN_SNAPSHOT:?}|" /etc/apt/sources.list.d/debian.sources \
 && test -z "$(grep -rs deb.debian.org /etc/apt/sources.list /etc/apt/sources.list.d)" \
 && apt-get -o Acquire::Check-Valid-Until=false update \
 && apt-get install -y --no-install-recommends binutils \
 && rm -rf /var/lib/apt/lists/* \
 && command -v readelf >/dev/null

COPY deploy/cargo-auditable.sha256 /pins/
# The archive is downloaded, checked against its pin and only then unpacked and
# built: a build script of the crate or of a dependency never runs before the
# check, and what is built is the file that was checked. The crate carries its
# own Cargo.lock, which --locked then holds.
ADD https://static.crates.io/crates/cargo-auditable/cargo-auditable-${CARGO_AUDITABLE_VERSION}.crate /auditable/cargo-auditable.crate
WORKDIR /auditable
RUN echo "$(cat /pins/cargo-auditable.sha256)  cargo-auditable.crate" | sha256sum -c - \
 && tar -xzf cargo-auditable.crate --no-same-owner \
 && test -f "cargo-auditable-${CARGO_AUDITABLE_VERSION}/Cargo.lock" \
 && cargo install --locked --path "cargo-auditable-${CARGO_AUDITABLE_VERSION}" \
 && command -v cargo-auditable >/dev/null \
 && rm -rf /auditable
WORKDIR /

# Fails the build if any named binary lacks the cargo-auditable section, so a
# silent fallback to a plain build cannot pass. Also lists each binary's
# shared libraries, which the distroless runtime must provide.
RUN printf '%s\n' \
      '#!/bin/sh' \
      'set -eu' \
      'for bin in "$@"; do' \
      '  readelf -S -W "$bin" | grep -q " \.dep-v0 " || { echo "$bin: no .dep-v0 section" >&2; exit 1; }' \
      '  echo "$bin: .dep-v0 present; needs: $(readelf -d -W "$bin" | sed -n "s/.*Shared library: \[\(.*\)\]/\1/p" | tr "\n" " ")"' \
      'done' > /usr/local/bin/assert-auditable \
 && chmod 0755 /usr/local/bin/assert-auditable


# --- The workspace binaries: stratumd, stratum-signer, stratum-gate,
# stratum-pod-launch, stratum-pod-proxy, stratum-runner, stratum-report,
# stratum-probe.
FROM tools AS workspace
ARG STRATUM_VERSION
# For an unreleased controller, use --build-arg STRATUM_LIBRARIES=source.
# This does not replace the pinned, published client in the node image.
ARG STRATUM_LIBRARIES=registry

WORKDIR /src
COPY Cargo.toml ./
COPY crates/stratum-node-core crates/stratum-node-core
COPY crates/stratum-node-config crates/stratum-node-config
COPY crates/stratum-store crates/stratum-store
COPY crates/stratum-signer crates/stratum-signer
COPY crates/stratum-federation crates/stratum-federation
COPY crates/stratum-controller crates/stratum-controller
COPY crates/stratum-gate crates/stratum-gate
COPY crates/stratum-pod-launch crates/stratum-pod-launch
COPY crates/stratum-work-wire crates/stratum-work-wire
COPY crates/stratum-instance-lock crates/stratum-instance-lock
COPY crates/stratum-pod-proxy crates/stratum-pod-proxy
COPY crates/stratum-runner crates/stratum-runner
COPY crates/stratum-node-sdk crates/stratum-node-sdk
COPY crates/stratum-report crates/stratum-report
COPY crates/stratum-egress crates/stratum-egress
COPY crates/stratum-memory crates/stratum-memory
COPY crates/stratum-sessions crates/stratum-sessions
COPY deploy/workspace/sessions.toml deploy/workspace/sessions.toml
COPY deploy/registry-workspace.sh deploy/Cargo.lock deploy/

# The workspace must already carry the version this file builds.
RUN grep -qx "version = \"${STRATUM_VERSION}\"" Cargo.toml \
 || { echo "Cargo.toml is not at version ${STRATUM_VERSION}" >&2; exit 1; }

RUN mkdir -p /build && cp deploy/Cargo.lock /build/Cargo.lock \
 && sh deploy/registry-workspace.sh /src /build "$STRATUM_LIBRARIES"

# /readyz reports the SHA-256 of this lock file as build.lock_sha256; the
# controller reads it at compile time with option_env!. Only the launcher
# binary is built from its crate, never its test stand-in.
WORKDIR /build
RUN STRATUM_BUILD_LOCK_SHA256=$(sha256sum Cargo.lock | cut -d' ' -f1) \
 && export STRATUM_BUILD_LOCK_SHA256 \
 && echo "lock file sha256 ${STRATUM_BUILD_LOCK_SHA256}" \
 && cargo auditable build --release --locked \
      -p stratum-controller --bin stratumd \
      -p stratum-signer --bin stratum-signer \
      -p stratum-federation --bin stratum-relay \
      -p stratum-gate --bin stratum-gate \
      -p stratum-pod-launch --bin stratum-pod-launch \
      -p stratum-pod-proxy --bin stratum-pod-proxy \
      -p stratum-runner --bin stratum-runner \
      -p stratum-report --bin stratum-report --bin stratum-probe \
      -p stratum-egress --bin stratum-egress-proxy --bin stratum-egress-jobs --bin stratum-ws-bridge \
      -p stratum-memory --bin stratum-memory \
 && assert-auditable \
      target/release/stratumd \
      target/release/stratum-signer \
      target/release/stratum-relay \
      target/release/stratum-gate \
      target/release/stratum-pod-launch \
      target/release/stratum-pod-proxy \
      target/release/stratum-runner \
      target/release/stratum-report \
      target/release/stratum-probe \
      target/release/stratum-egress-proxy \
      target/release/stratum-egress-jobs \
      target/release/stratum-ws-bridge \
      target/release/stratum-memory

# Mount points, owned by the unprivileged runtime user with mode 0700 and
# empty. A new named volume takes its ownership and mode from the directory
# the first container to mount it has at that path, so every image that
# mounts a volume carries its mount point in exactly this form. Nothing may
# be created inside them: restore needs an empty pod data directory and an
# empty keys directory.
#
# The mode set here does not reach the runtime images by itself. A `COPY` of a
# directory copies its contents and creates the destination with the default
# mode (0755), whatever the source's mode, so every runtime stage below copies
# each mount point with `--chmod=0700` as well as `--chown`. Measured at
# alpha.19, without the flag: every mount point was 0755. `--chmod` on `COPY`
# needs BuildKit (the `syntax` line above selects the current frontend). An
# existing volume keeps the mode it was first given.
RUN install -d -o 65532 -g 65532 -m 0700 \
      /vol/state /vol/run /vol/control /vol/pods /vol/keys /vol/secrets /vol/signer-admin \
      /vol/signer-app /vol/proxy-run /vol/egress-run


# --- The client, from crates.io with its own lock file. The archive is
# downloaded and checked against the committed checksum before it is unpacked,
# so no build script of the client or its dependencies runs ahead of the check.
FROM tools AS client
ARG STRATUM_VERSION
COPY deploy/stratum-node-cli.sha256 /pins/
ADD https://static.crates.io/crates/stratum-node-cli/stratum-node-cli-${STRATUM_VERSION}.crate /cli/stratum-node-cli.crate
WORKDIR /cli
RUN echo "$(cat /pins/stratum-node-cli.sha256)  stratum-node-cli.crate" | sha256sum -c - \
 && tar -xzf stratum-node-cli.crate --no-same-owner \
 && test -f "stratum-node-cli-${STRATUM_VERSION}/Cargo.lock" \
 && cargo auditable install --locked --path "stratum-node-cli-${STRATUM_VERSION}" --root /out \
 && assert-auditable /out/bin/stratum


# --- The pod server, from its crates.io archive. The archive is checked
# before it is unpacked, and built outside any other workspace with the lock
# file it carries.
FROM tools AS podserver
ARG SOLID_POD_RS_SERVER_VERSION
COPY deploy/solid-pod-rs-server.sha256 /pins/
ADD https://static.crates.io/crates/solid-pod-rs-server/solid-pod-rs-server-${SOLID_POD_RS_SERVER_VERSION}.crate /pod/solid-pod-rs-server.crate
WORKDIR /pod
RUN echo "$(cat /pins/solid-pod-rs-server.sha256)  solid-pod-rs-server.crate" | sha256sum -c - \
 && tar -xzf solid-pod-rs-server.crate --no-same-owner \
 && test -f "solid-pod-rs-server-${SOLID_POD_RS_SERVER_VERSION}/Cargo.lock" \
 && cd "solid-pod-rs-server-${SOLID_POD_RS_SERVER_VERSION}" \
 && cargo auditable build --release --locked --bin solid-pod-rs-server \
 && install -D -m 0755 target/release/solid-pod-rs-server /out/solid-pod-rs-server \
 && assert-auditable /out/solid-pod-rs-server


# --- Runtime: gate. Holds nothing durable; mounts only the run volume.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS gate

COPY --from=workspace /build/target/release/stratum-gate /usr/local/bin/stratum-gate
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/run /var/lib/stratum-run

USER 65532:65532
EXPOSE 7461 7462

# The flags (listen address, pod server, run directory) are given by
# deploy/compose.yml, where the network names live.
ENTRYPOINT ["/usr/local/bin/stratum-gate"]


# --- Runtime: pod. The launcher waits for the control files, then replaces
# itself with the pod server under eight variables and no arguments.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS pod

COPY --from=workspace /build/target/release/stratum-pod-launch /usr/local/bin/stratum-pod-launch
COPY --from=podserver /out/solid-pod-rs-server /usr/local/bin/solid-pod-rs-server
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/control /var/lib/stratum-control
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/pods /var/lib/stratum-pods

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/stratum-pod-launch"]


# --- Runtime: signer. The long-running signer and the signer-recipients
# one-off. It carries stratum-signer and the mount points of its four
# volumes (keys, secrets, signer-admin, signer-app), and declares no VOLUME:
# the node image's VOLUME at /var/lib/stratum would give the signer an
# anonymous writable volume beyond them (review S26), and Compose cannot
# remove a VOLUME an image declares. The secrets volume is mounted by the
# signer alone: no other image carries its mount point.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS signer

COPY --from=workspace /build/target/release/stratum-signer /usr/local/bin/stratum-signer
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/keys /keys
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/secrets /secrets
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/signer-admin /run/signer-admin
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/signer-app /run/signer-app

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/stratum-signer"]


# --- Runtime: pod proxy. Lease sockets for job containers, signing through
# the signer's application socket, forwarding to the gate's proxy listener.
# It carries the mount points of its two volumes (signer-app, proxy-run)
# and declares no VOLUME; the lease bridge is a bind mount from the host.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS pod-proxy

COPY --from=workspace /build/target/release/stratum-pod-proxy /usr/local/bin/stratum-pod-proxy
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/signer-app /run/signer-app
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/proxy-run /run/proxy

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/stratum-pod-proxy"]


# --- Runtime: runner, on the tenant daemon. deploy/tenant-compose.yml runs
# it as container UID 0 (the tenant daemon user on the host, the only
# identity the daemon's socket admits); the image's own user stays the
# unprivileged one, so the image run any other way cannot reach the socket.
# Every mount is a bind from the host; no VOLUME.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS runner

COPY --from=workspace /build/target/release/stratum-runner /usr/local/bin/stratum-runner

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/stratum-runner"]


# --- Job image: the report application. The runner sets no command and
# overrides the user with 65532:65532; the lease directory is bind-mounted
# at /run/stratum. No VOLUME: the runner refuses an image that declares one.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS report

COPY --from=workspace /build/target/release/stratum-report /usr/local/bin/stratum-report

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/stratum-report"]


# The SDK example uses the same restricted lease mount as a job.
FROM workspace AS echo-builder
RUN cargo auditable build --release --locked -p stratum-node-sdk --example echo_sidecar \
 && assert-auditable target/release/examples/echo_sidecar

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS echo-sidecar
COPY --from=echo-builder /build/target/release/examples/echo_sidecar /usr/local/bin/echo-sidecar
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/echo-sidecar"]


# --- Job image: the test probe. With no command it runs the plan in the
# owner's reports-input/probe-plan.json. No VOLUME.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS probe

COPY --from=workspace /build/target/release/stratum-probe /usr/local/bin/stratum-probe

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/stratum-probe"]


# --- Runtime: relay (Step 4a federation relay). No VOLUME.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS relay

COPY --from=workspace /build/target/release/stratum-relay /usr/local/bin/stratum-relay

USER 65532:65532
EXPOSE 7469

ENTRYPOINT ["/usr/local/bin/stratum-relay"]


# --- Runtime: egress (Step 4b/4c allowlisting HTTPS CONNECT proxy over Unix socket). No VOLUME.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS egress

COPY --from=workspace /build/target/release/stratum-egress-proxy /usr/local/bin/stratum-egress-proxy

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/stratum-egress-proxy"]


# --- Runtime: egress-jobs (Step 4f, slice 3: per-lease CONNECT sockets for
# jobs with approved egress). No VOLUME. The only image with a route out.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS egress-jobs

COPY --from=workspace /build/target/release/stratum-egress-jobs /usr/local/bin/stratum-egress-jobs
# The controller's egress socket directory (compose.egress.yml mounts it
# read-only here), so whichever container first mounts the new volume gives it
# this owner.
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/egress-run /run/egress

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/stratum-egress-jobs"]


# --- Runtime: memory (Step 4c per-tenant RuVector Postgres MCP sidecar). No VOLUME.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS memory

COPY --from=workspace /build/target/release/stratum-memory /usr/local/bin/stratum-memory

USER 65532:65532

ENTRYPOINT ["/usr/local/bin/stratum-memory"]


# --- Runtime: node. Last, so a build without --target gives the node image
# as in Step 1. Also the image of the restore, purge and keymove one-offs,
# each of which mounts the state volume over the VOLUME declared here.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS node

COPY --from=workspace /build/target/release/stratumd /usr/local/bin/stratumd
COPY --from=workspace /build/target/release/stratum-signer /usr/local/bin/stratum-signer
COPY --from=client /out/bin/stratum /usr/local/bin/stratum
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/state /var/lib/stratum
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/run /var/lib/stratum-run
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/control /var/lib/stratum-control
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/pods /var/lib/stratum-pods
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/keys /keys
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/signer-admin /run/signer-admin
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/signer-app /run/signer-app
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/proxy-run /run/proxy
COPY --from=workspace --chown=65532:65532 --chmod=0700 /vol/egress-run /run/egress

USER 65532:65532
VOLUME ["/var/lib/stratum"]
EXPOSE 7460

# stratumd refuses any address that is not loopback unless told the network
# is private. Inside a container the published port is the only way in, and
# deploy/compose.yml publishes it on the host's loopback address alone.
# This default runs the node without pods, as in Step 1; deploy/compose.yml
# gives the full Step 2 command, and binds the administrator listener to one
# network through an alias instead of every network (0.0.0.0). Use the same
# in any project that shares this container's network with another service.
ENTRYPOINT ["/usr/local/bin/stratumd"]
CMD ["serve", "--state-dir", "/var/lib/stratum/state", "--listen", "0.0.0.0:7460", "--bind-private-network"]
