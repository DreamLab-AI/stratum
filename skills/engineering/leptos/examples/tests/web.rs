//! references/tooling.md: a component test that runs in a browser.
//! Compiled here with `cargo check --tests --features csr --target
//! wasm32-unknown-unknown`; running it needs `wasm-bindgen-test-runner` and a
//! browser with its driver.
#![cfg(target_arch = "wasm32")]

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen_test::*;

wasm_bindgen_test_configure!(run_in_browser);

#[component]
fn Counter(initial: i32, step: i32) -> impl IntoView {
    let count = RwSignal::new(initial);
    view! {
        <button on:click=move |_| count.update(|n| *n += step)>"Add"</button>
        <span>{count}</span>
    }
}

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
