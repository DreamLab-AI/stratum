---
name: leptos
description: "Build, debug and review Leptos 0.8 web applications in Rust: components and the view macro, signals, memos and effects, server functions, server rendering with Axum, hydration, islands, routing and cargo-leptos. Use for a value that does not update, a disposed-signal panic, a hydration mismatch, an ssr or hydrate build that fails, or code written for Leptos 0.6 that no longer compiles. Carries a starter project and a crate of compiled examples. Not for plain Rust tooling (rust-development) or a WebAssembly module called from JavaScript (wasm-js)."
---

# Leptos 0.8 in a workspace

Leptos renders a Rust component once and then updates the page through signals: a signal change re-runs only the closures that read it. Most surprises come from reading a signal outside such a closure, so that nothing re-runs. This skill gives the working forms for Leptos 0.8, a starter project that builds, and the faults to look for before calling a change finished.

For ordinary Rust work use rust-development. For a WebAssembly module consumed by a JavaScript application use wasm-js.

## Which version this covers

The text and code target the Leptos **0.8** line. On 28 December 2026 the newest release on crates.io that is not a pre-release was `leptos` 0.8.23 (`cargo info leptos@0.8`), which declares Rust 1.88 as its minimum; 0.9.0-rc2, published on 4 December 2026, is a release candidate and is not covered here. Everything in `templates/` and `examples/` was compiled against the versions in their `Cargo.lock` files, listed in [tooling](references/tooling.md#versions-checked) together with what was run and what was not.

Before relying on a signature, check the project's own pin: `cargo tree -i leptos` prints the version in use, and `https://docs.rs/leptos/<that version>` documents it. A project on 0.6 or 0.7 differs from what is written here; the [migration notes](references/tooling.md#code-written-for-06-or-07) say where.

The framework's author wrote on 8 May 2026, in issue 4707 of `leptos-rs/leptos` (read on 28 December 2026), that Leptos "is not abandoned but will be lightly maintained going forward" and that he considers it feature-complete. Take that into account when a project depends on a fix or a feature that is not yet released, and check when each third-party Leptos crate last published ([libraries](references/libraries.md)).

## References

| File | Read it for |
|---|---|
| [references/reactivity.md](references/reactivity.md) | Signals, memos, effects, conditionals, lists, async boundaries, error boundaries, context and stores |
| [references/fullstack.md](references/fullstack.md) | Server functions, encodings and errors, the Axum router, rendering modes, islands, resources, actions and forms, routing, hydration faults |
| [references/tooling.md](references/tooling.md) | The versions checked, cargo-leptos commands and settings, features, tests, release size, migration from 0.6 and 0.7 |
| [references/pitfalls.md](references/pitfalls.md) | Symptoms and their causes in one place, and the checklist to run before finishing |
| [references/libraries.md](references/libraries.md) | How to check that a third-party crate works with the project's Leptos, with the registry's figures for some of them on one date |
| [templates/axum-ssr/](templates/axum-ssr/) | A starter project: server rendering with Axum, hydration, one server function |
| [examples/](examples/) | The Rust examples of the reactivity, full-stack and tooling references, as a crate with tests |

## Start a project

Copy the whole [starter](templates/axum-ssr/) into a new writable directory; the skill store is read-only. It needs `cargo`, the `wasm32-unknown-unknown` target of the same toolchain, `cargo-leptos` and the `wasm-bindgen` command. Check them first:

```sh
cargo --version
ls "$(rustc --print target-libdir --target wasm32-unknown-unknown)" | grep -c libstd
cargo leptos --version
wasm-bindgen --version
```

The second command prints a number above zero when the target is installed, and an error from `ls` when it is not. The `wasm-bindgen` crate in `Cargo.toml` is pinned to the exact version of the command the starter was built with, 0.2.129. If the installed command prints another version, change the pin to it and run `cargo update -p wasm-bindgen` before building. The crates come from crates.io, so the first build needs the registry or a cache that holds the locked versions.

From the copy:

```sh
cargo leptos build
cargo leptos serve
```

The first builds the browser module with the `hydrate` feature into `target/site/pkg` and the server binary with the `ssr` feature. The second builds if needed and runs the server on `127.0.0.1:3000` until it is stopped. `cargo leptos watch` does the same and rebuilds on a change. To check each half without cargo-leptos:

```sh
cargo check --locked --features ssr
cargo check --locked --lib --features hydrate --target wasm32-unknown-unknown
```

`cargo leptos build --release` also runs `wasm-opt`, and stops with "wasm-opt is required but was not found" where it is absent. A stylesheet named by `style-file` needs `sass`, and one named by `tailwind-input-file` needs the Tailwind command; the starter names neither. This skill installs nothing: where a tool is missing, ask for it through the workspace's own provisioning.

The starter is adapted from the Leptos project's `start-axum` template and stays under that template's licence, the Unlicense, so it can be copied into a project under any licence; [NOTICE](NOTICE) lists the differences. `cargo leptos new --git leptos-rs/start-axum` fetches the upstream template itself and needs `github.com`.

## Rules that hold in 0.8

Each of these is shown in code in the references, and that code is compiled in [examples](examples/).

1. Import `leptos::prelude::*`.
2. Create state with `signal()`, `RwSignal::new()`, `Memo::new()` and `Effect::new()`. The `create_` functions still compile in 0.8 and are deprecated.
3. A read that should update the page goes in a closure: `{move || count.get()}`. A signal placed directly in the view, `{count}`, also updates. `{count.get()}` is read once.
4. Pass the signal to a child, not its current value. A property declared `#[prop(into)] value: Signal<T>` accepts a signal, a memo or a derived closure; without `#[prop(into)]` the caller must write `.into()` or `Signal::derive(..)`.
5. Arena signals (`RwSignal`, `ReadSignal`, `Memo`) are `Copy`: move them into as many closures as needed. Use `ArcRwSignal` for a value that must outlive the place it was created, such as a row in a growing list.
6. Derive a value with a closure or a `Memo`. An effect is for work outside the reactive system: the DOM, storage, logging. Under the `ssr` feature `Effect::new` does not run at all.
7. Give `<For>` a key that identifies the row, never its position.
8. Keep `default = []` in `[features]`. cargo-leptos builds the library with `hydrate` for the browser and the binary with `ssr` for the server. The compiler does not refuse both together, so nothing warns when a build enables the two.
9. A server function is a public HTTP endpoint. Its body stays on the server; its path, arguments and result do not. Check the caller inside the body before returning anything that is not public.
10. The first render must produce the same HTML on the server and in the browser. Keep browser-only work in an effect and write valid HTML, with `<tbody>` in every table.

## Work through a change

1. **Choose where it renders.** A page with no server uses the `csr` feature and a static file server. A full-stack page uses server rendering with hydration, as the starter does; the rendering mode of each route is set on its `<Route>` ([fullstack](references/fullstack.md#rendering-modes)). Islands send code for the interactive parts only and are a whole-application choice ([fullstack](references/fullstack.md#islands)).
2. **Shape the state.** Prefer several small signals, or a store with fields, to one large struct in a signal. Put shared state in the nearest common ancestor and hand it down as properties or context ([reactivity](references/reactivity.md)).
3. **Cross to the server through server functions.** Load with a `Resource` read inside `<Suspense>` or `<Transition>`. Change data with a `ServerAction` and `<ActionForm>`, which is an ordinary HTML form until the WebAssembly loads ([fullstack](references/fullstack.md)).
4. **Build both halves.** Run the two `cargo check` lines above, or `cargo leptos build`. An error that appears for one target only is usually server code that is not behind `#[cfg(feature = "ssr")]`, or browser code used on the server.
5. **Test.** Keep logic in plain functions and test it with `cargo test`. Under `ssr` a server function is an ordinary async function and a view renders to a string with `.to_html()`; the [examples](examples/) do both. A component test in a browser needs `wasm-bindgen-test-runner` and a browser with its driver ([tooling](references/tooling.md#tests)).
6. **Run the checklist** in [pitfalls](references/pitfalls.md#before-finishing) and report what was not tested.

## Check hydration

Hydration can be checked in part without a browser. This check needs `curl`, which the skill does not otherwise require. Start the built server on a loopback address, request the page and stop the server:

```sh
cargo leptos build
LEPTOS_OUTPUT_NAME=leptos-axum-ssr LEPTOS_SITE_ROOT=target/site \
  LEPTOS_SITE_ADDR=127.0.0.1:3000 target/debug/leptos-axum-ssr &
server=$!
sleep 2
curl -s http://127.0.0.1:3000/ | grep -o '<main>.*</main>'
curl -s -o /dev/null -w '%{http_code} %{content_type}\n' \
  http://127.0.0.1:3000/pkg/leptos-axum-ssr.wasm
kill "$server"
```

With the starter the first request prints the rendered `<main>` element, with the button, the count `0` and a form whose `action` begins `/api/shout`; the second prints `200 application/wasm`. Use the project's own output name and binary in place of the starter's. If the build directory has been moved by `CARGO_TARGET_DIR` or cargo configuration, the binary is under that directory, not `target/`.

That shows the server half: the HTML is complete, the page names the module, and the module is served. It does not show that the browser accepted the HTML. For that, open the page in whatever browser the workspace provides and look at the console: a hydration fault is reported there, as a warning or as a panic. Then use one control and confirm one change, reload, and repeat after a client-side navigation. Where no browser is available, say that hydration in a browser was not checked.

**Not checked for this skill either.** Hydration has not been exercised in a browser by the skill's author or by its second reader, whose browser could not reach the workspace's loopback address. What is established is that both halves compile and that the server half answers over HTTP.
