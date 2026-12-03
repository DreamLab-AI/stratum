# syntax=docker/dockerfile:1
#
# Stratum node image, Step 1: the stratumd daemon plus the stratum client.
#
# Build context is the repository root:
#   docker build -f deploy/Dockerfile -t stratum-node:0.1.0-alpha.1 .
#
# What comes from where (expectation E1.18):
#   - stratum-node-core, stratum-node-config: crates.io, pinned by checksum
#     in deploy/Cargo.lock.
#   - stratum-node-cli: crates.io, built with the lock file it ships, its
#     archive checked against deploy/stratum-node-cli.sha256.
#   - stratum-store, stratum-signer, stratum-controller: this repository.
#
# Both base images are pinned by digest. To move one, change the tag and the
# digest together.

FROM rust:1.99-slim-bookworm@sha256:f2c004e3d2d8b547e8cf7ffbc29205385f4e71d23e53e4e383065db5e9f822cd AS build

WORKDIR /src
COPY Cargo.toml ./
COPY crates/stratum-store crates/stratum-store
COPY crates/stratum-signer crates/stratum-signer
COPY crates/stratum-controller crates/stratum-controller
COPY deploy/registry-workspace.sh deploy/Cargo.lock deploy/stratum-node-cli.sha256 deploy/

RUN sh deploy/registry-workspace.sh /src /build \
 && cp deploy/Cargo.lock /build/Cargo.lock

WORKDIR /build
RUN cargo build --release --locked -p stratum-controller --bin stratumd

# The client, from crates.io with its own lock file. The downloaded archive
# must match the committed checksum.
RUN cargo install stratum-node-cli --version "=0.1.0-alpha.1" --locked --root /out \
 && archive=$(find "$CARGO_HOME/registry/cache" -name 'stratum-node-cli-0.1.0-alpha.1.crate') \
 && echo "$(cat /src/deploy/stratum-node-cli.sha256)  $archive" | sha256sum -c -

# Volume roots owned by the unprivileged runtime user. A new named volume
# takes its ownership and mode from these.
RUN install -d -o 65532 -g 65532 -m 0700 /vol/state /vol/backup


FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f

COPY --from=build /build/target/release/stratumd /usr/local/bin/stratumd
COPY --from=build /out/bin/stratum /usr/local/bin/stratum
COPY --from=build --chown=65532:65532 /vol/state /var/lib/stratum
COPY --from=build --chown=65532:65532 /vol/backup /var/backups/stratum

USER 65532:65532
VOLUME ["/var/lib/stratum", "/var/backups/stratum"]
EXPOSE 7460

# stratumd refuses any address that is not loopback unless told the network
# is private. Inside a container the published port is the only way in, and
# deploy/compose.yml publishes it on the host's loopback address alone.
ENTRYPOINT ["/usr/local/bin/stratumd"]
CMD ["serve", "--state-dir", "/var/lib/stratum/state", "--listen", "0.0.0.0:7460", "--bind-private-network"]
