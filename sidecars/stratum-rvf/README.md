# stratum-rvf

Signed exports in the RuVector Format (RVF), packed and verified offline, with an optional local MCP socket. A sidecar of [Stratum](../../README.md): not published to crates.io, not part of the `stratum` command, and not started by anything in this repository.

The user guide is [`docs/guides/rvf-exports.md`](../../docs/guides/rvf-exports.md). This file is for whoever builds, reviews or changes the sidecar.

```console
$ cargo build --release --manifest-path sidecars/stratum-rvf/Cargo.toml
$ stratum-rvf pack records.jsonl --out export.rvf
$ stratum-rvf verify export.rvf
$ stratum-rvf serve --socket /var/lib/stratum-rvf/rvf.sock --root /srv/exports
```

## Why it is a workspace of its own

The RVF crates (`rvf-runtime`, `rvf-crypto`, `rvf-types`) pull in one licence and one advisory that the root workspace's `deny.toml` does not accept. Rather than loosen the root policy, which also guards the crates that are published to crates.io, the sidecar has:

- its own `[workspace]` in `Cargo.toml`, listed in the root's `exclude`;
- its own `Cargo.lock`, so the root lock does not move;
- its own `deny.toml`: the root policy plus two exceptions, each with a written reason and a review date;
- its own CI jobs (`rvf-sidecar`, `rvf-sidecar-supply-chain`).

`cargo` commands from the repository root need `--manifest-path sidecars/stratum-rvf/Cargo.toml`, or run them in this directory. The root `.cargo/config.toml` (the MSRV-aware resolver) applies here too; it sets no `rustflags`.

No cryptography is written here. Signing and verification are `rvf-runtime`'s (`create_signed`, `open_with_policy`), the key is made with `getrandom` and derived with `rvf-types`, and the digest is `sha2`.

## Supply-chain exceptions

Both are in `deny.toml`, reviewed on 2026-12-10, to be reviewed again by 2027-03-10.

### `xxhash-rust`: BSL-1.0

`rvf-wire` (via `rvf-runtime`) uses `xxhash-rust` for a checksum. It is licensed BSL-1.0, the Boost Software Licence, which is OSI-approved and permissive. It is allowed by a per-crate `[[licenses.exceptions]]` entry for `xxhash-rust` alone, not added to the global list.

### RUSTSEC-2026-0620 on `curve25519-dalek 4.1.3`

The route is `rvf-crypto` / `rvf-types` to `ed25519-dalek 2.2.0` to `curve25519-dalek 4.1.3`.

The advisory (rustsec advisory-db, `crates/curve25519-dalek/RUSTSEC-2026-0620.md`, dated 2026-11-29), quoted:

> Any user using the AVX-512 backend of `curve25519-dalek` could have produced incorrect outputs on computations involving a scalar multiplication on an attacker-chosen Edwards or Ristretto point. This affects all versions of `curve25519-dalek` in the range `1.1.0–5.0.0`, inclusive. No other backends are affected: `serial`, `fiat`, and `simd` (AVX2) are all fine.

Who is affected, the `4.0.0–4.1.3` row:

> `4.0.0–4.1.3` | The crate must be compiled with nightly and the CPU it's being run on must have `avx512ifma` and `avx512vl` (i.e., runtime backend selection).

The workaround, the same row:

> `4.0.0–4.1.3` | Override the backend to `--cfg curve25519_dalek_backend="serial"`, or compile on stable.

The impact on signatures:

> `ed25519-dalek` _may_ be affected, though, in the worst case, a valid signature under an attacker-chosen public key would appear as invalid.

The advisory's patched range is `>= 5.1.0` only.

**Is there a patched 4.x?** No. The registry index lists 4.0.0 to 4.1.3 and a yanked 4.2.0; `cargo update -p curve25519-dalek@4.1.3 --dry-run` reports `Locking 0 packages`. `ed25519-dalek 2` requires `^4`, so 5.1.0 cannot be selected from here: the fix needs the `rvf-*` crates to move to `ed25519-dalek 3`.

**Is the affected code reachable from this binary?** No, on a stable compiler. From the vendored `curve25519-dalek-4.1.3` sources:

- Every AVX-512 path in `src/backend/mod.rs` is under `#[cfg(all(curve25519_dalek_backend = "simd", nightly))]`, as are the `avx512_target_feature` and `stdarch_x86_avx512` feature gates in `src/lib.rs`.
- `build.rs` sets the `nightly` cfg only when `rustc_version::version_meta().channel == Channel::Nightly`.
- The build here used `rustc 1.99.1` (stable). The build script's recorded output is exactly `rustc-cfg=curve25519_dalek_bits="64"` and `rustc-cfg=curve25519_dalek_backend="simd"`: the AVX2 `simd` backend, which the advisory lists as unaffected, and no `nightly`.
- The enabled features are `alloc`, `digest`, `precomputed-tables` and `zeroize`; none selects a backend.
- Nothing in the repository sets `RUSTFLAGS`, `target-cpu` or a `curve25519_dalek_backend` cfg.

The CI job `rvf-sidecar` checks the build script's output after the tests, and fails if `rustc-cfg=nightly` appears. If the toolchain is ever moved to nightly, the ignore stops being true and that job says so.

Even if the backend were reachable, the stated worst effect for `ed25519-dalek` is a valid signature that reads as invalid: `verify` would refuse a good store (exit 66). It does not make a bad store pass.

Drop the ignore when the `rvf-*` crates move to `ed25519-dalek 3`, or on the review date if that has happened.

## The record cap

One pack holds at most 1,000 records (`MAX_RECORDS`). `rvf-runtime` has no batch append: every record is flushed and the whole manifest is signed again, so the bytes written grow with the square of the count. Release build, a quiet disk, records of about 400 bytes, one machine (`tests/measure.rs`):

| Records | Time | Store |
|---|---|---|
| 500 | 6.8 s (pack, then verify 0.04 s) | 7.7 MiB |
| 1,000 | 18.5 s (pack, then verify 0.17 s) | 27.1 MiB |
| 2,000 | 29.1 s (appending through the runtime, over the cap; not packed or verified) | 101.2 MiB |

The earlier run that did not finish in ten minutes at 2,000 records was on a disk that was 99% full, and is not representative. The 2,000 run appends through the runtime directly (the cap would refuse it in `pack`), keeps the whole input line as the value and skips the self-check, so it is not measured the same way as the other two. The time at 2,000 is acceptable; the store passes 100 MiB, so the cap stays at 1,000. Reproduce with `RVF_MEASURE_COUNTS=500,1000 cargo test --release --test measure -- --ignored --nocapture`.

## `serve`

The MCP server is described in the user guide. In short: `rvf_pack` and `rvf_verify` over a Unix socket (mode 0600, created in a private staging directory and renamed into place), every path confined to `--root`, the socket outside the root, no network code, lines capped at 64 KiB, 8 connections, packs one at a time. The wire is `stratum-memory`'s, written by hand over `serde_json`, because no MCP crate is used in this workspace.

**Not wired in.** No hub configuration, compose file, unit or deployment lock mentions it. An operator who wants it registers it as the user guide describes.

Known limits, stated plainly:

- Confinement is by path name, checked and then used. It resolves symbolic links and refuses `..`, but without `openat2` it cannot stop a process that can rename directories inside the root from racing the check. Keep the root writable by the operator and the sidecar alone.
- A stale socket (a crash leaves one, as the server handles no signal) is replaced at the next start only if nothing answers on it.
- The runtime's lock file and the `.partial` names beside an output are created in the output's directory. A symbolic link left at one of those names is removed, not written through.

## Checks

```console
$ cargo fmt --check
$ cargo clippy --all-targets -- -D warnings
$ cargo test
$ RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
$ cargo deny check advisories bans licenses sources   # reads ./deny.toml
```
