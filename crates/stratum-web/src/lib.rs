//! The Stratum web front page: the view layer.
//!
//! This crate is the browser half of the page `stratum-gate` serves at `/`.
//! It draws the state `stratum-web-core` keeps and performs the effects it
//! asks for: asking a NIP-07 extension for the key and for signatures,
//! `fetch`, hashing a chosen file slice by slice, and handing a fetched blob
//! to the browser to save or to show as an image. It decides nothing itself.
//!
//! Everything is compiled for `wasm32` only. On any other target the crate
//! is empty, so a native `cargo test --workspace` builds it without a wasm
//! toolchain. `scripts/build-web.sh` builds the bundle and writes it into
//! `crates/stratum-gate/web-dist/`, which the gate embeds.
//!
//! The page runs under a content security policy with no `'unsafe-inline'`
//! and with Trusted Types set to `'none'`. Accordingly this crate never
//! parses markup (`innerHTML`, `insertAdjacentHTML`, `document.write`),
//! never evaluates text (`eval`, `Function`), and sets no `style` and no
//! event-handler attribute: see the `dom` module.

#[cfg(target_arch = "wasm32")]
mod app;
#[cfg(target_arch = "wasm32")]
mod dom;
#[cfg(target_arch = "wasm32")]
mod net;
#[cfg(target_arch = "wasm32")]
mod nostr;
#[cfg(target_arch = "wasm32")]
mod num;
#[cfg(target_arch = "wasm32")]
mod view;

/// Starts the page: called by the browser when the module is instantiated.
///
/// # Errors
///
/// Returns the reason as text when the document is not the page this crate
/// was built for (no window, or no `#app` and `#status` elements); the boot
/// script shows it.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() -> Result<(), wasm_bindgen::JsValue> {
    app::App::start().map_err(wasm_bindgen::JsValue::from_str)
}
