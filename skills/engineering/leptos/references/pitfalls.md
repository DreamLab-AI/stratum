# Pitfalls: symptoms, causes and the last check

For Leptos 0.8. Each row points to the reference that shows the working form. *Compiled* and *tested* mean the cause or the fix was reproduced in [the examples](../examples/) or while preparing them; *book* means the row follows the Leptos book at the commit in [tooling](tooling.md#sources-read) and was not reproduced.

## The page does not update

| Symptom | Cause | Fix |
|---|---|---|
| A value appears once and never changes | It was read with `.get()` directly in the view, or in an `if` or `match` outside a closure | Read it in a closure, `{move \|\| count.get()}`, or place the signal itself, `{count}` ([reactivity](reactivity.md#reading-in-the-view)) |
| A child does not follow its parent's state | The parent passed `signal.get()` | Pass the signal; declare the property `#[prop(into)] value: Signal<T>` |
| A text built with `format!` is frozen | `format!` ran once | `move \|\| format!(…)` |
| A list row keeps old data | The row's key did not change and its fields are plain values (*book*) | Make the changing field a signal, or use a keyed store field ([reactivity](reactivity.md#lists)) |
| An expensive value is computed on every read | It is a plain closure | `Memo::new`, which runs once per change (*tested*) |

## Panics

| Symptom | Cause | Fix |
|---|---|---|
| A panic: "you tried to access a reactive value which was defined at …, but it has already been disposed" | The owner that created it has been cleaned up, and a copy of the handle outlived it (*tested*) | Create the signal in a longer-lived scope, hold an `ArcRwSignal`, or read with `try_get` ([reactivity](reactivity.md#owners-and-disposal)) |
| The server panics with "cannot call wasm-bindgen imported functions on non-wasm targets" (*book*) | A browser API was called during server rendering | Move the call into `Effect::new`, which does not run under `ssr` (*tested*) |
| The server panics when it starts, in `Router::route` | An Axum 0.7 wildcard, `/api/*fn_name` (*tested*) | `/api/{*fn_name}`, or drop the route: `leptos_routes` serves server functions |
| A panic in the browser with no useful message | No panic hook | `console_error_panic_hook::set_once()` first in the browser entry point, as the starter does |

## Hydration

The causes and remedies are in [fullstack](fullstack.md#hydration-faults): a first render that differs between server and browser, invalid HTML, a table without `<tbody>`, browser-only code on the server. They show in the browser's console and not in the build.

## Builds

| Symptom | Cause | Fix |
|---|---|---|
| "cannot find function `signal` in this scope" | `use leptos::*;` (*compiled*) | `use leptos::prelude::*;` |
| cargo: "depends on `leptos_router` with feature `hydrate` but `leptos_router` does not have that feature" | A manifest written from memory (*compiled*) | Remove it; `leptos_router` and `leptos_meta` have `ssr` only |
| At a `<Show when=…>` with a comparison: "expected one of … found `/`" when the fallback's view has a self-closing tag; "expected `::`, found `"x"`" when it has an element with text; and, with any fallback or none, "mismatched types: expected `bool`, found `i32`" | An unbraced `>` in an attribute value ends the tag (*compiled*, each of the three) | `when=move \|\| { count.get() > 5 }` |
| "mismatched types: expected `Signal<i32>`, found `ReadSignal<{integer}>`" (E0308) at `<Child value=count/>` | The property is `value: Signal<i32>` without `#[prop(into)]` (*compiled*) | `#[prop(into)] value: Signal<i32>`, or `value=count.into()` at the call |
| "`if` and `else` have incompatible types" in a view | Branches return different elements (*compiled*) | `.into_any()` on each branch |
| E0061, "argument #1 of type `leptos_router::components::RoutesPropsBuilder_Error_Missing_required_field_fallback` is missing" | `<Routes>` without `fallback` (*compiled*) | Add it |
| "`&str: PossibleRouteMatch` is not satisfied" | `path="/…"` as a string (*compiled*) | `path=path!("/…")` |
| "could not find `serde` in `leptos`" at `#[island]` | The `islands` feature is off (*compiled*) | Enable it on `leptos` |
| "cannot find function `tick`" | `tick` is not in the prelude (*compiled*) | `leptos::task::tick()` |
| "type annotations needed" at `.map_err(\|e\| ServerFnError::ServerError(…))?` after `extract()` | The closure's error type is not determined (*compiled*) | `extract().await?` |
| The browser build fails in a crate that the server needs | A server-only dependency is not optional, or a `use` is not gated | Make it optional behind `ssr`; put `#[cfg(feature = "ssr")]` on the import and what uses it |
| `cargo leptos build --release`: "wasm-opt is required but was not found" | cargo-leptos runs `wasm-opt` on release builds | Provide `wasm-opt`, or build without `--release` while developing |
| The page loads `/pkg/.js` | The server binary was built without cargo-leptos and started without `LEPTOS_OUTPUT_NAME` | Set the variables in [fullstack](fullstack.md#the-axum-router) |

## Server functions

| Symptom | Cause | Fix |
|---|---|---|
| A value arrives wrong or fails to decode (*book*) | `usize` or `isize` crossing between a 32-bit browser and a 64-bit server | Fixed-size integers |
| Data that should be private reaches a browser | It was returned by a server function, which anyone can call (*book*) | Authorise inside the body |
| A form does nothing useful without scripting | The page does not show the new state when rendered again, or the function's input encoding is not the default | See [actions and forms](fullstack.md#actions-and-forms); each control's `name` must be an argument's name |

## Before finishing

1. Every read that should update is in a closure or is the signal itself; no bare `.get()`, `if` or `match` on reactive state in a view.
2. Children receive signals, not values read from them.
3. No effect exists only to copy one signal into another.
4. Every `<For>` key identifies its row, and a row's changing fields are signals or store fields.
5. No browser API is reached while rendering; such calls are inside `Effect::new`.
6. The HTML is valid, and every table has `<tbody>`.
7. `default = []`; server-only imports are behind `#[cfg(feature = "ssr")]`; both `cargo check` lines in [the skill](../SKILL.md#start-a-project) pass.
8. Every server function that returns anything not public checks its caller in the body.
9. Signals held by items that come and go are `ArcRwSignal`, or are read with `try_get`.
10. The report says which of these were checked by a build, which by a test, which in a browser, and which not at all.
