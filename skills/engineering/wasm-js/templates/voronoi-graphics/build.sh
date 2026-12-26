#!/bin/sh
set -eu
cd "$(dirname "$0")"
export CARGO_NET_OFFLINE=true
cargo test --locked
target=wasm32-unknown-unknown
cargo build --locked --release --target "$target" --target-dir target
wasm-bindgen --target web --out-dir pkg "target/$target/release/voronoi_graphics.wasm"
test -s pkg/voronoi_graphics.d.ts
node smoke.mjs
