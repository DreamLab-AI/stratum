//! The code shown in the skill's references, one module per subject.
//!
//! Build it for the server and for the browser:
//!
//! ```sh
//! cargo test --locked --features ssr
//! cargo check --locked --lib --features hydrate --target wasm32-unknown-unknown
//! cargo check --locked --tests --features csr --target wasm32-unknown-unknown
//! ```

pub mod control_flow;
pub mod data;
pub mod islands;
pub mod reactivity;
pub mod routing;
pub mod server;
pub mod stores;
#[cfg(feature = "ssr")]
pub mod wiring;
