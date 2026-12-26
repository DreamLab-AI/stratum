---
name: wasm-js
description: Build and verify a Rust WebAssembly graphics module with JavaScript bindings, typed arrays, Delaunay triangulation and Canvas integration.
---

# WebAssembly graphics in a member workspace

Use this workflow when measurement points to expensive geometry or per-frame computation. Leave DOM events, drawing and scheduling in JavaScript. For ordinary Rust work use rust-development.

## Build the sample

Copy the entire [template](templates/voronoi-graphics/) into a new writable project directory. Keep the skill store read-only. Use the workspace’s provisioned Rust wasm32-unknown-unknown target, wasm-bindgen CLI 0.2.129, Node 22.12 or newer, and cached dependencies listed in Cargo.lock. Check the installed CLI version against the locked library before generating bindings. Re-pin both together when upgrading.

From the copy run `sh build.sh`. It runs native tests, builds the locked module offline, emits ES bindings and TypeScript declarations into pkg and runs smoke.mjs against the actual bytes. Missing target libraries, dependency cache or CLI require a provisioned workspace. The script does not install tools. Run `node smoke.mjs` to repeat the consumer check.

## Integrate and measure

Use the [React example](templates/voronoi-graphics/integration.tsx) with the generated pkg beside it. React belongs to the consuming application. Serve the module from an approved origin that serves WebAssembly correctly. Await initialisation before calling exports and clean up animation frames and event listeners on unmount.

Pass x and y pairs as Float64Array and triangle indices as Uint32Array. Generate seeds, triangles and edges on size or topology changes. Store mote triples of edge index, progress and speed. Batch one update per frame and use the returned x, y and brightness triples. Skip empty geometry. When crossing the boundary becomes expensive, profile array copies separately from computation and drawing. Reacquire views after memory growth.

Compare startup, bytes transferred, frame time and allocation rates against the existing implementation on the same device and input. Test resizing, hidden tabs, slow loading, context loss and an unavailable module. Provide a static or reduced-motion fallback. A Node smoke pass establishes interoperability. Browser rendering and performance require separate evidence.
