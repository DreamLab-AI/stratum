//! references/fullstack.md: routes, nested routes, parameters, rendering modes.

use leptos::prelude::*;
use leptos_router::components::{Outlet, ParentRoute, Route, Router, Routes, A};
use leptos_router::hooks::{use_navigate, use_params, use_params_map, use_query_map};
use leptos_router::params::Params;
use leptos_router::static_routes::StaticRoute;
use leptos_router::{path, SsrMode};

#[component]
fn Home() -> impl IntoView {
    view! { <h1>"Home"</h1> }
}

#[component]
fn About() -> impl IntoView {
    view! { <h1>"About"</h1> }
}

#[component]
fn NotFound() -> impl IntoView {
    view! { <h1>"Not found"</h1> }
}

/// The parent's view; the matched child appears at `<Outlet/>`.
#[component]
fn Orders() -> impl IntoView {
    view! {
        <p><A href="/orders/1001">"Order 1001"</A></p>
        <Outlet/>
    }
}

#[derive(Params, PartialEq, Clone)]
struct OrderParams {
    number: Option<u32>,
}

#[component]
fn Order() -> impl IntoView {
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
    let raw = move || path_map.read().get("number").unwrap_or_default();

    let navigate = use_navigate();
    view! {
        <p>"Order " {number} " (" {raw} ") " {view}</p>
        <button on:click=move |_| navigate("/orders", Default::default())>"All orders"</button>
    }
}

#[component]
pub fn App() -> impl IntoView {
    view! {
        <Router>
            <nav><A href="/orders">"Orders"</A></nav>
            <main>
                <Routes fallback=NotFound>
                    // Out-of-order streaming is the default mode.
                    <Route path=path!("/") view=Home/>
                    <ParentRoute path=path!("/orders") view=Orders>
                        <Route path=path!("") view=|| view! { <p>"No order selected"</p> }/>
                        <Route path=path!(":number") view=Order/>
                    </ParentRoute>
                    <Route path=path!("/in-order") view=About ssr=SsrMode::InOrder/>
                    <Route path=path!("/blocked") view=About ssr=SsrMode::PartiallyBlocked/>
                    <Route path=path!("/async") view=About ssr=SsrMode::Async/>
                    <Route path=path!("/about") view=About ssr=SsrMode::Static(StaticRoute::new())/>
                </Routes>
            </main>
        </Router>
    }
}
