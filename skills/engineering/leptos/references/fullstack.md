# Full stack: server functions, rendering, islands, data and routing

For Leptos 0.8 with Axum 0.8. Every block of Rust here is in [the examples crate](../examples/), in `src/server.rs`, `src/wiring.rs`, `src/routing.rs`, `src/data.rs` or `src/islands.rs`, and was compiled for the server and for the browser. *Tested* means a test there asserts it; *run* means it was observed on the [starter](../templates/axum-ssr/) served on a loopback address. Statements taken from the Leptos book are from the commit named in [tooling](tooling.md#sources-read).

## Server functions

`#[server]` turns one async function into two things. In the server build (`ssr`) it keeps the body and registers an HTTP endpoint that calls it. In the browser build the body is removed and the function sends a request to that endpoint. The call site is the same in both: `add_note(text).await`.

```rust
/// The defaults: arguments as a URL-encoded POST body, the result as JSON,
/// at a path made of the prefix `/api`, the function name and a hash.
#[server]
pub async fn add_note(text: String) -> Result<i64, ServerFnError> {
    Ok(text.len() as i64)
}

/// The same defaults written out, with a fixed path: `/api/notes/save`.
#[server(
    name = SaveNote,
    prefix = "/api",
    endpoint = "notes/save",
    input = PostUrl,
    output = Json
)]
pub async fn save_note(text: String) -> Result<(), ServerFnError> {
    let _ = text;
    Ok(())
}

/// Arguments in the query string of a GET request.
#[server(input = GetUrl, output = Json)]
pub async fn search(query: String, page: u32) -> Result<Vec<String>, ServerFnError> {
    Ok(vec![format!("{query} {page}")])
}

/// A binary encoding. Needs the `cbor` feature of `leptos`.
#[server(input = Cbor, output = Cbor)]
pub async fn double_all(numbers: Vec<i64>) -> Result<Vec<i64>, ServerFnError> {
    Ok(numbers.into_iter().map(|n| n * 2).collect())
}
```

The macro generates a struct of the arguments named after the function in upper camel case (`AddNote`), or as `name` says. The default path was `/api/add_note` followed by digits, and the fixed one exactly `/api/notes/save` (*tested*). The encodings come from `server_fn::codec`. `Json`, `PostUrl` and `GetUrl` need no feature; `leptos` 0.8.23 has features named `cbor`, `rkyv`, `msgpack`, `postcard`, `serde-lite`, `bitcode` and `multipart` for the others, of which only `cbor` was compiled here.

What to remember, the first two from the server functions chapter of the Leptos book:

- **A server function is a public API.** The book: "Server functions are not magic; they’re syntax sugar for defining a public API." Anyone can call the endpoint with any arguments. Authenticate and authorise inside the body, and return nothing that the caller may not see.
- **Avoid `usize` and `isize` in arguments and results.** The browser is 32-bit and the server usually 64-bit; the book notes that a value which does not fit in 32 bits fails to deserialise. Use `i32`, `i64`, `u32` or `u64`.
- **Under `ssr` the function is an ordinary async function** and can be called from a test (*tested*).
- **Server-only code needs a gate.** The body of a server function is removed from the browser build, but a `use` at the top of the file or a helper function beside it is not. Put those behind `#[cfg(feature = "ssr")]`, and make the crates they need optional dependencies that the `ssr` feature enables.

### Errors

`ServerFnError` is enough for many functions: `?` converts most errors into it. From 0.8 a function may instead return an error type of the application's own, by implementing `FromServerFnError`:

```rust
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub enum NoteError {
    NotFound,
    NotAllowed,
    Transport(String),
}

impl FromServerFnError for NoteError {
    type Encoder = JsonEncoding;

    fn from_server_fn_error(value: ServerFnErrorErr) -> Self {
        NoteError::Transport(value.to_string())
    }
}

#[server]
pub async fn read_note(id: i64) -> Result<String, NoteError> {
    if id == 1 {
        Ok(String::from("first"))
    } else {
        Err(NoteError::NotFound)
    }
}
```

`FromServerFnError` and `ServerFnErrorErr` are in the prelude; `JsonEncoding` is `server_fn::codec::JsonEncoding`. `from_server_fn_error` receives the failures of the transport itself: a request that did not arrive, a response that did not decode.

### The request

```rust
#[server]
pub async fn user_agent() -> Result<Option<String>, ServerFnError> {
    use axum::http::{header::USER_AGENT, HeaderMap};

    let headers: HeaderMap = leptos_axum::extract().await?;
    Ok(headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned))
}
```

`leptos_axum::extract` runs any Axum extractor that reads the head of the request and needs no state. It returns `Result<T, ServerFnErrorErr>`: `?` converts that to `ServerFnError`, and with an error type of the application's own write `.map_err(NoteError::from_server_fn_error)?`. It reads the request head that the integration puts in context: with one provided, the function returned the header, and with none it returned an error (*tested*). `extract_with_state` is for an extractor that needs router state. `leptos_axum::redirect("/notes")` sets a redirect on the response.

## The Axum router

```rust
pub fn router(options: LeptosOptions) -> Router {
    let routes = generate_route_list(App);
    Router::new()
        .leptos_routes(&options, routes, {
            let options = options.clone();
            move || shell(options.clone())
        })
        .fallback(leptos_axum::file_and_error_handler(shell))
        .with_state(options)
}
```

`shell` is the function that returns the whole HTML document; the starter's `src/app.rs` has one. `leptos_routes` serves the pages and the server functions as well: the starter has no route for `/api`, and a POST to its server function's path returned the result (*run*). The fallback serves files from the site root, which is how the browser gets the module under `/pkg`, and renders the application's fallback route with status 404 for anything else (*run*).

A value that every request needs, such as a database pool, is provided as context to page renders and server functions alike:

```rust
Router::new()
    .leptos_routes_with_context(
        &options,
        routes,
        move || provide_context(shared.clone()),
        {
            let options = options.clone();
            move || shell(options.clone())
        },
    )
```

and read with `expect_context::<Shared>()` inside a server function or a component rendered on the server.

A server function route written by hand uses Axum 0.8's wildcard, `"/api/{*fn_name}"`. The Axum 0.7 form `"/api/*fn_name"`, which older Leptos examples show, panics when the router is built (*tested*).

`get_configuration(None)` reads these variables, which `cargo leptos` sets from `[package.metadata.leptos]`. The defaults are those in `leptos_config` 0.8.10 (read from its source).

| Variable | Default | Meaning |
|---|---|---|
| `LEPTOS_OUTPUT_NAME` | none | Name of the `.js`, `.wasm` and `.css` files under the package directory |
| `LEPTOS_SITE_ROOT` | `target/site` | Directory the fallback serves files from |
| `LEPTOS_SITE_PKG_DIR` | `pkg` | Directory under the site root that holds the module |
| `LEPTOS_SITE_ADDR` | `127.0.0.1:3000` | Address the server binds |
| `LEPTOS_RELOAD_PORT` | `3001` | Port of the reload socket that `cargo leptos watch` opens |
| `LEPTOS_ENV` | `DEV` | `DEV` or `PROD` |

`cargo leptos build` also compiles the output name into the binary: the starter's binary, started with no `LEPTOS_OUTPUT_NAME`, still named its module (*run*). A binary built with plain `cargo build --features ssr` has no name compiled in; started without the variable it printed a warning and sent pages that load `/pkg/.js` (*run*). Set the variables wherever the binary is deployed, and the site root in particular, since its default is a path relative to the working directory. To accept connections from other hosts set `LEPTOS_SITE_ADDR` to an address on the interface meant, and put TLS in front of it.

## Rendering modes

The mode is a property of a route:

```rust
<Routes fallback=NotFound>
    // Out-of-order streaming is the default mode.
    <Route path=path!("/") view=Home/>
    <Route path=path!("/in-order") view=About ssr=SsrMode::InOrder/>
    <Route path=path!("/blocked") view=About ssr=SsrMode::PartiallyBlocked/>
    <Route path=path!("/async") view=About ssr=SsrMode::Async/>
    <Route path=path!("/about") view=About ssr=SsrMode::Static(StaticRoute::new())/>
</Routes>
```

What each does, from the documentation of `SsrMode` in `leptos_router` 0.8.17 (read; each variant compiled, none measured):

| Mode | The server sends | Cost |
|---|---|---|
| `OutOfOrder` (default) | The page at once with each `<Suspense>` fallback, then each fragment as its data resolves | Suspended fragments need JavaScript to be placed; metadata that depends on suspended data is too late for `<head>` |
| `PartiallyBlocked` | The same, but waits for resources made with `Resource::new_blocking` and places their fragments on the server | Slower first byte |
| `InOrder` | The page in document order, pausing at each `<Suspense>` until its data is ready | The shell arrives more slowly; hydration starts after the whole page has loaded |
| `Async` | Nothing until every resource has loaded, then the whole page | Slowest first byte; metadata from data is in `<head>` |
| `Static` | A page rendered when the server starts, or incrementally, as its `StaticRoute` says | Not rendered per request |

## Islands

By default the whole application is compiled into the browser module and hydrated. With the `islands` feature of `leptos`, a `#[component]` is rendered on the server only and an `#[island]` is the part that is also compiled for the browser.

```rust
#[component]
pub fn Article(title: String, children: Children) -> impl IntoView {
    view! {
        <article>
            <h2>{title}</h2>
            {children()}
        </article>
    }
}

#[island]
pub fn LikeButton(initial: i32) -> impl IntoView {
    let (likes, set_likes) = signal(initial);
    view! {
        <button on:click=move |_| set_likes.update(|n| *n += 1)>
            "Like (" {likes} ")"
        </button>
    }
}
```

Three changes turn it on, as the islands guide in the Leptos book gives them (all three compiled here):

1. In `Cargo.toml`, `leptos = { version = "0.8", features = ["islands"] }`.
2. In the document shell, `<HydrationScripts options islands=true/>`.
3. In the browser entry point, `leptos::mount::hydrate_islands()` in place of `hydrate_body(App)`.

The island appears in the server's HTML inside a `<leptos-island>` element (*tested*). An island's properties are serialised into the page, so their types must implement `Serialize` and `Deserialize`. An island can take `children` rendered on the server. `#[island]` does not compile unless the feature is on.

The book's guide measures its own small demo, uncompressed and in release mode: 24 kB of WebAssembly with no island, 166 kB with one island, and 355 kB for the same page fully hydrated. Those are that demo's figures, not a prediction for another application; nothing was measured here. Hydration of an islands build was not run in a browser.

## Resources

```rust
// Runs again when `id` changes. Rendered on the server, its value is
// serialised into the page and the browser does not fetch it again.
let title = Resource::new(move || id.get(), load_title);
// Holds back the HTML stream until it resolves.
let blocking = Resource::new_blocking(move || id.get(), load_title);
// Loads once.
let once = OnceResource::new(load_title(1));
// Runs only in the browser; the value need not be serialisable or `Send`.
let local = LocalResource::new(move || load_title(id.get()));
```

The comments summarise the documentation of these types in `leptos_server` 0.8.8 (read; the forms compiled, the behaviour not tested). Read a resource inside `<Suspense>` or `<Transition>` with `.get()`, which is `None` while it loads ([reactivity](reactivity.md#async-boundaries)).

## Actions and forms

```rust
// `Rename` is the argument struct that `#[server]` generates.
let rename = ServerAction::<Rename>::new();

let pending: Memo<bool> = rename.pending();
let sent = rename.input(); // the arguments while the call is pending
let count = rename.version(); // increments when a call completes
let reply = move || match rename.value().get() {
    Some(Ok(text)) => text,
    Some(Err(error)) => error.to_string(),
    None => String::new(),
};

view! {
    // Each control's `name` is the name of a server function argument.
    <ActionForm action=rename>
        <input type="hidden" name="id" value="1"/>
        <input type="text" name="title"/>
        <button type="submit">"Rename"</button>
    </ActionForm>
    <button on:click=move |_| {
        rename.dispatch(Rename { id: 1, title: String::from("From code") });
    }>"Rename from code"</button>
}
```

`<ActionForm>` renders an ordinary `<form method="post">` whose `action` is the server function's path (*run*). Before the WebAssembly has loaded, or without it, the browser posts the form itself. A POST to that path with `Accept: text/html` and a `Referer` was answered with 302 back to the referring page, and without those headers with 200 and the JSON result (*run*, with `curl`). So the form works without scripting only if the page then shows the new state when it is rendered again, and only with the default `PostUrl` encoding, which is what a browser sends. Once hydrated, the form is submitted by the action and `value()`, `pending()` and `input()` update in place; that half was compiled and not run in a browser.

To reload data after a change, make the resource depend on the action: `Resource::new(move || rename.version().get(), ...)`.

## Routing

```rust
use leptos_router::components::{Outlet, ParentRoute, Route, Router, Routes, A};
use leptos_router::hooks::{use_navigate, use_params, use_params_map, use_query_map};
use leptos_router::params::Params;
use leptos_router::{path, SsrMode};

view! {
    <Router>
        <nav><A href="/orders">"Orders"</A></nav>
        <main>
            <Routes fallback=NotFound>
                <Route path=path!("/") view=Home/>
                <ParentRoute path=path!("/orders") view=Orders>
                    <Route path=path!("") view=|| view! { <p>"No order selected"</p> }/>
                    <Route path=path!(":number") view=Order/>
                </ParentRoute>
            </Routes>
        </main>
    </Router>
}
```

`<Routes>` requires a `fallback`. A route with children is a `<ParentRoute>`, and its view places the matched child with `<Outlet/>`. `path!` turns the pattern into typed segments at compile time; `:number` is a parameter.

```rust
#[derive(Params, PartialEq, Clone)]
struct OrderParams {
    number: Option<u32>,
}

// Typed: a memo of `Result<OrderParams, ParamsError>`.
let params = use_params::<OrderParams>();
let number = move || {
    params
        .read()
        .as_ref()
        .ok()
        .and_then(|params| params.number)
        .unwrap_or_default()
};
// Untyped maps of the path parameters and of the query string.
let path_map = use_params_map();
let query_map = use_query_map();
let view = move || query_map.read().get("view").unwrap_or_default();

let navigate = use_navigate();
view! {
    <button on:click=move |_| navigate("/orders", Default::default())>"All orders"</button>
}
```

The derive macro is `leptos::Params` and the trait it implements is `leptos_router::params::Params`; with `leptos::prelude::*` imported, importing the trait is enough. `leptos_router` 0.8 has `ssr` as its only rendering feature: there is no `leptos_router/hydrate` to enable, and a manifest that names one does not resolve.

The router has no guard for a protected route. Decide on the server: check the session in each server function that returns protected data, and redirect from there or from the view that reads the result. A check made only in the browser protects nothing.

## Hydration faults

The server sends HTML, and the browser module then walks that HTML expecting the same elements in the same order as its own first render. The hydration chapter of the Leptos book gives these causes when they differ:

| Cause | Remedy |
|---|---|
| The first render differs between the two builds, for example a branch on `cfg!(target_arch = "wasm32")` | Render the same thing first; do browser-only work in `Effect::new`, which does not run on the server |
| Invalid HTML that the browser repairs, such as a `<div>` inside a `<p>` | Write valid HTML; run the server's output through an HTML validator |
| A `<table>` with rows and no `<tbody>`, which browsers insert | Write `<tbody>` |
| A browser API or browser-only crate used while rendering on the server; the book quotes the panic "cannot call wasm-bindgen imported functions on non-wasm targets" | Use a crate that works on both sides, or gate with `#[cfg]`, or move the call into `Effect::new` |

Values that differ by construction between the two renders (the current time, a random identifier) are the first cause in another form: produce them on the server and pass them down, or fill them in from an effect after hydration.

The fault shows in the browser's console, not in the build. [The skill's hydration check](../SKILL.md#check-hydration) covers what can be confirmed without a browser.
