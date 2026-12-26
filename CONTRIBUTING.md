# Contributing

## Build and test

The checks in `.github/workflows/ci.yml` are the reference. From the repository root:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo check -p stratum-node-cli --no-default-features --all-targets --locked
cargo test --workspace --locked
cargo doc --workspace --no-deps --locked
```

The workspace tests use a pod server. CI installs it with `cargo install solid-pod-rs-server --version =0.5.0-alpha.30 --locked` and sets `STRATUM_TEST_POD_SERVER` to its path.

The web bundle is rebuilt with `scripts/build-web.sh`. CI fails if that changes anything under `crates/stratum-gate/web-dist`, so commit the rebuilt output with the source change. The script needs `wasm-bindgen-cli` and `wasm-opt`; CI pins their versions.

Shell scripts under `deploy/`, `scripts/` and `crates/` are checked with `shellcheck -S warning`. The host script tests are in `deploy/host/tests/`.

## Where decisions and contracts live

- [`docs/README.md`](docs/README.md) indexes everything.
- [`docs/design/ADR.md`](docs/design/ADR.md) is the decision register; [`docs/design/DDD.md`](docs/design/DDD.md) is the architecture entry point.
- [`scripts/adr-index-gen.js`](scripts/README.md) checks decision records kept as one file each with YAML frontmatter. Other repositories download it from here; this repository's own register does not use that layout.
- [`docs/expectations/`](docs/expectations/) holds the acceptance contracts. Each step is built and checked against its contract, and the contracts cite review findings by ID.
- [`docs/evidence/`](docs/evidence/) holds dated records of host runs. Do not edit them after the fact.

## Add-ons

Skills, workspace commands, sidecar applications, jobs and providers are add-ons, not core. [D36](docs/design/addons.md) says where each lives, that none joins the root Cargo workspace, and what an add-on must pass before its first commit here: a full independent reading, recorded provenance, a build from a clean checkout and a statement of what was not checked.

## Security

Report vulnerabilities as described in [`SECURITY.md`](SECURITY.md), not in public issues.

## Licence

Stratum is licensed under AGPL-3.0-only; see [`LICENSE`](LICENSE) and the `license` field in `Cargo.toml`.
