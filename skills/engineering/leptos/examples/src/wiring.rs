//! references/fullstack.md: the Axum router of a server binary.

use axum::routing::post;
use axum::Router;
use leptos::prelude::*;
use leptos_axum::{generate_route_list, LeptosRoutes};

use crate::routing::App;

fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <AutoReload options=options.clone()/>
                <HydrationScripts options/>
            </head>
            <body>
                <App/>
            </body>
        </html>
    }
}

/// A value the server shares with every request, for example a database pool.
#[derive(Clone)]
pub struct Shared(pub &'static str);

/// `leptos_routes` serves the pages and also the server functions; no
/// separate route for `/api` is needed.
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

/// The same with a value provided as context to every page render and every
/// server function, where `expect_context::<Shared>()` reads it.
pub fn router_with_context(options: LeptosOptions, shared: Shared) -> Router {
    let routes = generate_route_list(App);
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
        .fallback(leptos_axum::file_and_error_handler(shell))
        .with_state(options)
}

/// A server function route written by hand. Axum 0.8 writes a wildcard as
/// `{*name}`; the form `*name` from Axum 0.7 panics when the router is built.
pub fn explicit_server_fn_route() -> Router<LeptosOptions> {
    Router::new().route("/api/{*fn_name}", post(leptos_axum::handle_server_fns))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_axum_07_wildcard_panics() {
        let built = std::panic::catch_unwind(|| {
            Router::<LeptosOptions>::new()
                .route("/api/*fn_name", post(leptos_axum::handle_server_fns))
        });
        assert!(built.is_err());
        let _ = explicit_server_fn_route();
    }

    #[tokio::test]
    async fn routers_build() {
        let options = get_configuration(None).unwrap().leptos_options;
        let _ = router(options.clone());
        let _ = router_with_context(options, Shared("pool"));
    }
}
