pub mod app;

/// Browser entry point. `cargo leptos` builds the library with the `hydrate`
/// feature for `wasm32-unknown-unknown`; the generated JavaScript calls this.
#[cfg(feature = "hydrate")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn hydrate() {
    console_error_panic_hook::set_once();
    leptos::mount::hydrate_body(crate::app::App);
}
