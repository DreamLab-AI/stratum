# Tooling: versions, cargo-leptos, features, tests, size and migration

## Versions checked

Everything in this skill was checked on 28 December 2026 with Rust 1.99.1 on x86-64 Linux, against the versions that the two `Cargo.lock` files in this directory record:

| Crate or tool | Version |
|---|---|
| `leptos` | 0.8.23 (declares Rust 1.88 as its minimum) |
| `leptos_router` | 0.8.17 |
| `leptos_meta` | 0.8.7 |
| `leptos_axum` | 0.8.10 |
| `server_fn` | 0.8.13 |
| `reactive_graph` | 0.2.16 |
| `reactive_stores` | 0.4.4 |
| `axum` | 0.8.9 |
| `tokio` | 1.55.1 |
| `wasm-bindgen` (crate and command) | 0.2.129 |
| `cargo-leptos` | 0.3.14 |

The crates of the 0.8 line do not share one version number: `cargo add leptos_router@0.8` and the like pick the newest of each. `leptos` 0.9.0-rc2 and its companions were on crates.io as pre-releases and were not used.

What was run:

- **The starter**, [templates/axum-ssr](../templates/axum-ssr/): `cargo check --locked --features ssr`; `cargo check --locked --lib --features hydrate --target wasm32-unknown-unknown`; `cargo leptos build`; the built server started on a loopback address and asked with `curl` for the page, the module, an unknown path and the server function; `cargo leptos test`, which ran `cargo test` for the whole package with `ssr` (the server tests) and for the library with `hydrate`, on the host, and found no tests, the starter having none.
- **The examples**, [examples](../examples/): `cargo test --locked --features ssr` (21 tests); `cargo check --locked --lib --features hydrate --target wasm32-unknown-unknown`; `cargo check --locked --tests --features csr --target wasm32-unknown-unknown`.

What was not:

- **Nothing was opened in a browser**, by the author or by the skill's second reader, whose browser could not reach the workspace's loopback address. Hydration, event handlers, client-side navigation, `<ActionForm>` after hydration and islands in the browser were compiled and not exercised. What is established is that both halves compile and that the server half answers over HTTP.
- **`cargo leptos build --release` did not finish**: it compiled both halves and then stopped for want of `wasm-opt`.
- **The browser test** in `examples/tests/web.rs` was compiled and not run: no `wasm-bindgen-test-runner` and no browser driver were present.
- **`cargo leptos watch`, `cargo leptos end-to-end` and `cargo leptos new`** were not run; `cargo leptos serve` was, for under a minute. Stylesheets through `sass` or Tailwind were not built.
- **Actix, Trunk and client-only (`csr`) applications** are not covered beyond the test above.

## Sources read

Where the references say "the book", they mean the Leptos book, `https://book.leptos.dev`, read from its repository `leptos-rs/book` at commit `8cd78c1494ffb79cdeefb28afe2aab2030295ed6` on 28 December 2026 (MIT). Where they cite a crate's documentation, it was read from that crate's source at the version in the table. The cargo-leptos settings were read from the README of `leptos-rs/cargo-leptos` at commit `0ef73a7e4bdd8b62fc93c0111c9c36fc770ca69b` and each was then given to cargo-leptos 0.3.14, which warns about a key it does not know.

## cargo-leptos

| Command | What it does |
|---|---|
| `cargo leptos build` | Builds the library for `wasm32-unknown-unknown` with `lib-features`, runs `wasm-bindgen` into `site-root/site-pkg-dir`, and builds the binary with `bin-features` (*run*) |
| `cargo leptos build --release` | The same with release profiles, then `wasm-opt` on the module (stopped here: no `wasm-opt`) |
| `cargo leptos serve` | Builds, then runs the server binary until stopped (*run*: it answered on `127.0.0.1:3000`) |
| `cargo leptos watch` | Serves and rebuilds when a file changes |
| `cargo leptos test` | Runs `cargo test` on the host for the whole package with `bin-features` (the server tests) and for the library with `lib-features` (*run*). It does not run tests in a browser |
| `cargo leptos end-to-end` | Starts the server and runs `end2end-cmd` in `end2end-dir` |
| `cargo leptos new --git leptos-rs/start-axum` | Generates a project from a template repository; needs `github.com` |

The descriptions of `watch`, `end-to-end` and `new` are from `cargo leptos --help`. `--cargo-locked` passes `--locked` to cargo; `--split` asks for a module split at `#[lazy]` functions.

Settings live in `[package.metadata.leptos]` in a single-crate project. The starter sets these:

```toml
[package.metadata.leptos]
output-name = "leptos-axum-ssr"   # names the .js, .wasm and .css files
site-root = "target/site"         # its README: erased on a rebuild
site-pkg-dir = "pkg"
site-addr = "127.0.0.1:3000"
reload-port = 3001
bin-features = ["ssr"]
bin-default-features = false
lib-features = ["hydrate"]
lib-default-features = false
lib-profile-release = "wasm-release"
```

cargo-leptos 0.3.14 also accepted these without a warning: `style-file`, `tailwind-input-file`, `assets-dir`, `hash-files`, `end2end-cmd`, `end2end-dir`, `server-fn-prefix`, `disable-server-fn-hash`, `server-fn-mod-path`, `js-minify`, `bin-profile-release`, `wasm-opt-features`, `always-erase-components`, `disable-erase-components`, `browserquery` and `watch-additional-files`. It warned that `env` is not recognised, although the upstream template sets it, and that `separate-front-target-dir` is deprecated. Its README says what each does.

The `wasm-bindgen` command must be the same version as the `wasm-bindgen` crate in `Cargo.lock`. The starter pins the crate with `=` so that the two cannot drift. The cargo-leptos README says that where no `wasm-bindgen` command is installed it downloads a matching one, that it does not replace an installed one, and that the same download applies to `sass`; a build of cargo-leptos with its `no_downloads` feature never downloads. None of that was exercised here: the installed command matched.

## Features

| Feature | Built for | Turns on |
|---|---|---|
| `ssr` | The host, as the server binary | Rendering to HTML, server function bodies, the Axum integration |
| `hydrate` | `wasm32-unknown-unknown`, as the library | Hydration of server-rendered HTML, effects, event handlers |
| `csr` | `wasm32-unknown-unknown` | Rendering in the browser with no server HTML |

```toml
[features]
default = []
hydrate = ["leptos/hydrate", "dep:console_error_panic_hook", "dep:wasm-bindgen"]
ssr = [
    "dep:axum",
    "dep:leptos_axum",
    "dep:tokio",
    "leptos/ssr",
    "leptos_meta/ssr",
    "leptos_router/ssr",
]
```

- `leptos_router` and `leptos_meta` have an `ssr` feature and no `hydrate` feature. Naming `leptos_router/hydrate` stops cargo with "does not have that feature".
- Server-only crates are optional dependencies behind `ssr`; browser-only crates are optional behind `hydrate`.
- Nothing refuses `ssr` and `hydrate` together: `cargo check --features "ssr hydrate"` on the starter finished without an error. Keep `default = []` and let each build name one, so that server code does not reach the browser module unnoticed.
- An editor needs to know which feature to check with; rust-analyzer's setting for that is `"rust-analyzer.cargo.features": ["ssr"]` (not tried here). The book's page on developer experience also gives `"rust-analyzer.procMacro.ignored": { "leptos_macro": ["server"] }` to improve completion inside `#[server]` functions (read, not tried).

## Tests

**Plain functions.** Keep logic out of components and test it with `cargo test`.

**Server functions and views on the host.** With `--features ssr` a server function is an async function, and a view renders with `.to_html()`:

```rust
#[tokio::test]
async fn bodies_run_as_plain_functions() {
    assert_eq!(add_note("four".into()).await, Ok(4));
    assert_eq!(read_note(2).await, Err(NoteError::NotFound));
}

#[test]
fn the_island_is_marked_in_the_server_html() {
    let owner = Owner::new();
    owner.set();
    let html = view! { <Page/> }.to_html();
    assert!(html.contains("<leptos-island"), "{html}");
}
```

A test that creates signals needs an owner, as above. A test that waits for an effect also needs an executor: `any_spawner::Executor::init_tokio()` inside a `#[tokio::test]`, with `any_spawner` as a development dependency with its `tokio` feature, then `leptos::task::tick().await`.

**A component in a browser.** This is `examples/tests/web.rs`, compiled with the `csr` feature and not run here:

```rust
#![cfg(target_arch = "wasm32")]

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen_test]
async fn the_counter_increments() {
    let document = document();
    let section = document.create_element("section").unwrap();
    document.body().unwrap().append_child(&section).unwrap();
    let _mounted = mount_to(section.clone().unchecked_into(), || {
        view! { <Counter initial=0 step=1/> }
    });

    let button = section
        .query_selector("button")
        .unwrap()
        .unwrap()
        .unchecked_into::<web_sys::HtmlElement>();
    button.click();
    // Effects run asynchronously: wait a tick before reading the DOM.
    leptos::task::tick().await;

    let span = section.query_selector("span").unwrap().unwrap();
    assert_eq!(span.text_content().unwrap(), "1");
}
```

`tick` is `leptos::task::tick`; it is not in the prelude. The book's testing chapter runs such tests with the `wasm-pack test` command, which needs a browser and its driver.

**The whole application.** Start the server and drive it over HTTP, as [the skill's hydration check](../SKILL.md#check-hydration) does, or with a browser automation tool where the workspace has one.

## Release size

The starter's profile, which is the upstream template's:

```toml
[profile.wasm-release]
inherits = "release"
opt-level = "z"
lto = true
codegen-units = 1
panic = "abort"

[package.metadata.leptos]
lib-profile-release = "wasm-release"
```

The server keeps the ordinary `release` profile. Measured here on the starter: the debug module was 5,965,504 bytes; with `wasm-release`, after `wasm-bindgen` and before any `wasm-opt`, 1,685,650 bytes, and 295,872 after `gzip -9`. No figure after `wasm-opt` was obtained.

The rest of this section is the book's advice from its page on binary size, read and not measured:

- Measure a release build, and serve the module compressed.
- Rebuilding the standard library with `build-std` needs a nightly toolchain and applies to the server build too unless a target is named.
- Serialisation code adds size; the page names lighter encodings for resources.
- The `regex` crate with default features adds, by the book's figure, about 500 kB.
- Code can be split with `cargo leptos build --split` and the `#[lazy]` and `#[lazy_route]` macros. The book describes that support as released in the summer of 2025 and possibly still unsettled.
- [Islands](fullstack.md#islands) remove whatever is not interactive from the module.

The book's developer-experience page says that cargo-leptos turns on `--cfg erase_components` in development builds from version 0.2.40, to shorten compile times, and not in release builds; the `always-erase-components` and `disable-erase-components` settings change that.

## Code written for 0.6 or 0.7

Each row of the first table was confirmed by compiling against 0.8.23: the old form fails or warns as stated, and the new form compiles.

| Before 0.7 | In 0.8 | The old form in 0.8 |
|---|---|---|
| `use leptos::*;` | `use leptos::prelude::*;` | "cannot find function `signal`" |
| `create_signal`, `create_rw_signal`, `create_memo`, `create_effect` | `signal`, `RwSignal::new`, `Memo::new`, `Effect::new` | Compiles with a deprecation warning |
| `<Route path="/users/:id" …/>` | `<Route path=path!("/users/:id") …/>` | "`&str: PossibleRouteMatch` is not satisfied" |
| `<Routes>` with no fallback | `<Routes fallback=…>` | E0061, "argument #1 of type `leptos_router::components::RoutesPropsBuilder_Error_Missing_required_field_fallback` is missing" |
| Nested `<Route>` inside `<Route>` | `<ParentRoute>` with `<Outlet/>` in its view | Not tried |
| Branches returning different views | End each branch with `.into_any()` | "`if` and `else` have incompatible types" |
| `use leptos_router::*;` | `leptos_router::components::…`, `leptos_router::hooks::…`, `leptos_router::path` | Not tried |

From 0.7 to 0.8:

- `leptos_axum` 0.8 depends on Axum 0.8, whose route wildcards are written `{*name}` ([fullstack](fullstack.md#the-axum-router)).
- A server function may return any error type that implements `FromServerFnError`; the `WrappedServerError` variant of `ServerFnError` is marked deprecated since 0.8.0 in `server_fn`'s source.
- `LeptosOptions::default()` does not exist in 0.8.23 (compile error observed). Take the options from `get_configuration`, which is not async, or from `LeptosOptions::builder()`.

For anything else, read the release notes of the version the project is moving to, at `https://github.com/leptos-rs/leptos/releases`, and let the compiler find the rest: build both targets after every step.
