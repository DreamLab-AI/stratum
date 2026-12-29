//! references/fullstack.md: resources, actions and forms.

use leptos::prelude::*;

#[server]
pub async fn load_title(id: i32) -> Result<String, ServerFnError> {
    Ok(format!("Note {id}"))
}

#[server]
pub async fn rename(id: i32, title: String) -> Result<String, ServerFnError> {
    Ok(format!("{id}: {title}"))
}

#[component]
pub fn Loading() -> impl IntoView {
    let id = RwSignal::new(1);

    // Runs again when `id` changes. Rendered on the server, its value is
    // serialised into the page and the browser does not fetch it again.
    let title = Resource::new(move || id.get(), load_title);
    // Holds back the HTML stream until it resolves.
    let blocking = Resource::new_blocking(move || id.get(), load_title);
    // Loads once.
    let once = OnceResource::new(load_title(1));
    // Runs only in the browser; the value need not be serialisable or `Send`.
    let local = LocalResource::new(move || load_title(id.get()));

    view! {
        <Suspense fallback=|| view! { <p>"Loading"</p> }>
            <p>{move || title.get().map(|title| title.unwrap_or_default())}</p>
            <p>{move || blocking.get().map(|title| title.unwrap_or_default())}</p>
            <p>{move || once.get().map(|title| title.unwrap_or_default())}</p>
            <p>{move || local.get().map(|title| title.unwrap_or_default())}</p>
        </Suspense>
        <button on:click=move |_| id.update(|id| *id += 1)>"Next"</button>
    }
}

#[component]
pub fn Renaming() -> impl IntoView {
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
        <Show when=move || pending.get()>
            <p>"Saving " {move || sent.get().map(|sent| sent.title)}</p>
        </Show>
        <p>{reply} " (" {move || count.get()} ")"</p>
    }
}
