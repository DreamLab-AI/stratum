---
name: rust-development
description: Build, test, lint, document and port Rust projects in a member workspace. Diagnose Cargo failures and check cross-compilation prerequisites.
---

# Rust development

Start in the project directory. Inspect the workspace manifest, lockfile, toolchain selection, build scripts and CI feature matrix. Run trusted builds in a writable project checkout. Check `rustc -Vv`, `cargo -V`, `cargo fmt --version` and `cargo clippy --version`. A language server is optional.

## Reproduce the supported configuration

For a locked workspace with provisioned dependencies, run the following. Scope to `-p NAME` for a package change and check affected consumers afterwards. Match supported feature combinations. Some features are mutually exclusive.

```sh
export CARGO_NET_OFFLINE=true
cargo metadata --locked --no-deps --format-version 1
cargo fmt --all --check
cargo check --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo doc --workspace --locked --no-deps
```

When a dependency is missing, report the exact crate and target. Provision it through the project’s authorised build process. Keep dependency updates separate from reproducing a failure. For a fresh application generate and review its lockfile before these checks. For cross compilation inspect `rustc --print target-libdir --target TRIPLE` and confirm the directory contains the target libraries. Run target tests with the right runner. For browser interop use wasm-js.

## Project Structure

```
project/
├── Cargo.toml          # Dependencies and metadata
├── Cargo.lock          # Locked versions
├── src/
│   ├── main.rs         # Binary entry point
│   └── lib.rs          # Library root
├── tests/              # Integration tests
├── benches/            # Benchmarks
└── examples/           # Example code
```

## Cargo.toml Example

```toml
[package]
name = "myproject"
version = "0.1.0"
edition = "2021"

[dependencies]
serde = { version = "1.0", features = ["derive"] }
tokio = { version = "1", features = ["full"] }

[dev-dependencies]
criterion = "0.5"

[profile.release]
opt-level = 3
lto = true
```

## Common Patterns

### Error Handling
```rust
use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    let result = risky_operation()?;
    Ok(())
}
```

### Async/Await
```rust
#[tokio::main]
async fn main() {
    let result = async_function().await;
}
```

### Traits
```rust
trait Drawable {
    fn draw(&self);
}

impl Drawable for Circle {
    fn draw(&self) {
        println!("Drawing circle");
    }
}
```

## Release checks

- **Never hand-roll cryptography.** Use the most trusted RustCrypto-ecosystem
  crates — `aes-gcm`, `chacha20poly1305`, `sha2`, `hmac`, `pbkdf2`, `argon2`,
  `k256`/`secp256k1`, `ring`/`rustls`, `ed25519-dalek` — pinned and verified against
  published test vectors. If existing code hand-rolls a primitive, replacing it is
  the highest-priority change.
- **Clean-room reusable modules go to crates.io.** A published crate ships full
  inline rustdoc (crate-level `//!` plus every public item documented, with examples
  that compile), a README, licence and repository metadata, and passes
  `cargo doc --no-deps` without warnings. Never publish a bespoke crypto envelope or
  token format as a reusable crate — keep project-specific constructions private and
  point new work at established formats (age, JWE/COSE via maintained crates)
  instead.

## Investigate build storage

List `target` directories under an authorised absolute parent directory with
their sizes and last modification times, for example with `du -sh` and
`find -maxdepth 3 -name target -mtime +7`. Leave retained builds and evidence
out of the list. Report busy, recent and unverified trees separately.
Check for non-regenerable data and active writers before requesting approval
for any removal. Never schedule automatic deletion from a scan.
