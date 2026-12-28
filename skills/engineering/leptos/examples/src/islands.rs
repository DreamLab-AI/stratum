//! references/fullstack.md: islands. Needs the `islands` feature of `leptos`.

use leptos::prelude::*;

/// With `islands`, a component is rendered on the server and no code for it
/// is sent to the browser.
#[component]
pub fn Article(title: String, children: Children) -> impl IntoView {
    view! {
        <article>
            <h2>{title}</h2>
            {children()}
        </article>
    }
}

/// An island is compiled into the browser module and hydrated on its own.
/// Its properties are serialised into the page.
#[island]
pub fn LikeButton(initial: i32) -> impl IntoView {
    let (likes, set_likes) = signal(initial);
    view! {
        <button on:click=move |_| set_likes.update(|n| *n += 1)>
            "Like (" {likes} ")"
        </button>
    }
}

#[component]
pub fn Page() -> impl IntoView {
    view! {
        <Article title=String::from("Islands")>
            <LikeButton initial=3/>
        </Article>
    }
}

/// The document shell asks for the islands loader.
pub fn shell(options: LeptosOptions) -> impl IntoView {
    view! {
        <!DOCTYPE html>
        <html lang="en">
            <head>
                <meta charset="utf-8"/>
                <HydrationScripts options islands=true/>
            </head>
            <body>
                <Page/>
            </body>
        </html>
    }
}

/// The browser entry point hydrates each island, not the whole body.
#[cfg(feature = "hydrate")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn hydrate() {
    leptos::mount::hydrate_islands();
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    #[test]
    fn the_island_is_marked_in_the_server_html() {
        let owner = Owner::new();
        owner.set();
        let html = view! { <Page/> }.to_html();
        assert!(html.contains("<leptos-island"), "{html}");
        assert!(html.contains("Like ("), "{html}");
    }
}
