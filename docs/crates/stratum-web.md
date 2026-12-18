# stratum-web

The view layer of [the web front page](../guides/web-surface.md): Rust compiled to WebAssembly with `wasm-bindgen` and `web-sys`. Unpublished (`publish = false`).

Contract: [web surface expectations](../expectations/web-surface.md).

## What it is for

It draws the state [`stratum-web-core`](stratum-web-core.md) keeps and performs the effects it asks for. It decides nothing. Everything in it is behind `cfg(target_arch = "wasm32")`: on a native target the crate is an empty library, so `cargo test --workspace` needs no wasm toolchain.

## Building it

```
scripts/build-web.sh
```

The script needs the `wasm32-unknown-unknown` target, the `wasm-bindgen` command-line tool at exactly the version the workspace pins (`=0.2.129`) and `wasm-opt` from binaryen 132. It builds with the `web` profile (optimised for size), runs `wasm-bindgen --target web` and `wasm-opt -Oz`, and writes exactly five files into `crates/stratum-gate/web-dist/`, which is committed and which the gate embeds:

| File | From |
|---|---|
| `index.html`, `app.css`, `boot.js` | `crates/stratum-web/static/`, copied as they are |
| `stratum_web.js` | Written by `wasm-bindgen` |
| `stratum_web_bg.wasm` | The compiled module, after `wasm-opt` |

It prints the compiler it used and the sizes, refuses a module over 500 KiB, refuses a `wasm-bindgen` or a `wasm-opt` of another version, and refuses a bundle that contains a path of the build machine. It uses no JavaScript package.

The committed bundle is checked against the source in two ways. `cargo test -p stratum-web` (`tests/dist.rs`) fails when one of the three copied files differs from its source. The `web-dist` job in CI builds the bundle again with Rust 1.99.1 and the same two tools and fails on any difference. Build with that compiler before committing the bundle, or the job fails; the contract says [what is and is not shown](../expectations/web-surface.md#reproducing-the-dist) about repeating the build.

## What is in it

| Module | What it holds |
|---|---|
| `app` | The running page: the state, the five listeners (click, input and keydown on the page's root, change on the file input, `hashchange` on the window), the queue that lets one request at a time ask the extension, and each effect. |
| `net` | One request: sign, verify the signed event against the key the request was planned for, `fetch`, read the answer within its limit. |
| `nostr` | `window.nostr`: `getPublicKey` and `signEvent`, and reading an extension's refusal. |
| `view` | One function per screen. |
| `dom` | Elements, text and attributes. |
| `num` | The conversions between JavaScript's numbers and Rust's integers. |

## Invariants it holds

- The DOM is built with `createElement` and `textContent` only. Nothing parses markup, nothing evaluates text, and no `style` or event-handler attribute is set, so the page runs under the gate's policy: no `'unsafe-inline'`, Trusted Types `'none'`.
- A control carries an index, not a closure. The listener on the root looks the index up in a table rebuilt at each draw.
- A request is sent with `credentials: 'omit'`, `cache: 'no-store'`, `redirect: 'error'`, `mode: 'same-origin'` and `referrerPolicy: 'no-referrer'`, once.
- A fetched blob is either saved (retyped `application/octet-stream`, through a link with `download`, then revoked) or shown as an image of an allow-listed type. It is never navigated to.
- A chosen file is hashed in 2 MiB slices with RustCrypto `sha2`.

## What it deliberately does not do

- It stores nothing: no cookie, no `localStorage`, no `sessionStorage`, no IndexedDB.
- It loads nothing from another origin.
- It installs no panic hook: a failure to start is reported by `boot.js`.

## Known limits

- No browser test exists in this repository. Four of the contract's five browser cases were run once, in Chrome driven by automation with a test provider, on the first build: [host run](../evidence/web-surface/host-run.md).
- With PodKey's automatic request signing on for the node's origin, PodKey, read from its source, signs a request the page sent unsigned and repeats a request that was answered 401 with a signature of its own. The page sees only the second answer. Not observed: the browser case for it (WS92) is open.
- The address is rewritten with `history.replaceState`. If a browser refuses that call, the invitation stays in the address and the page carries on.
- Focus returns to the same control after a redraw, with the caret at the end of a text field.
- `getrandom` is a dependency only so that `k256`, reached through `stratum-node-core`, compiles for the browser.

## Step 4f additions (slice 1)

The installation list and the installation detail show a calendar schedule's text through `stratum_web_core::installation_schedule` where they showed the interval. The page does not set, pause or resume a schedule, and its manual run still asks for a period. The committed bundle was rebuilt for the shared types.
