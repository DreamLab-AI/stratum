use leptos::prelude::*;
use leptos_meta::{provide_meta_context, MetaTags, Title};
use leptos_router::{
    components::{Route, Router, Routes},
    path,
};

/// The HTML document the server sends. The server binary passes this to
/// `leptos_routes` and to the fallback handler.
pub fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <meta name="viewport" content="width=device-width, initial-scale=1"/>
                <AutoReload options=options.clone()/>
                <HydrationScripts options/>
                <MetaTags/>
            </head>
            <body>
                <App/>
            </body>
        </html>
    }
}

#[component]
pub fn App() -> impl IntoView {
    provide_meta_context();

    view! {
        <Title text="Leptos starter"/>
        <Router>
            <main>
                <Routes fallback=|| view! { <h1>"Page not found"</h1> }>
                    <Route path=path!("/") view=HomePage/>
                </Routes>
            </main>
        </Router>
    }
}

/// Runs on the server only. In the browser build the body is replaced by a
/// POST to the generated endpoint, so the endpoint is public: check who is
/// calling before returning anything that is not.
#[server]
pub async fn shout(text: String) -> Result<String, ServerFnError> {
    Ok(text.to_uppercase())
}

#[component]
fn HomePage() -> impl IntoView {
    let count = RwSignal::new(0);
    let shout = ServerAction::<Shout>::new();

    view! {
        <h1>"Leptos starter"</h1>
        <button on:click=move |_| *count.write() += 1>
            "Clicked " {count} " times"
        </button>
        // A plain HTML form when the WebAssembly has not loaded; a fetch once it has.
        <ActionForm action=shout>
            <input type="text" name="text" value="hello"/>
            <button type="submit">"Shout"</button>
        </ActionForm>
        <p>
            {move || match shout.value().get() {
                Some(Ok(reply)) => reply,
                Some(Err(error)) => format!("error: {error}"),
                None => String::new(),
            }}
        </p>
    }
}
