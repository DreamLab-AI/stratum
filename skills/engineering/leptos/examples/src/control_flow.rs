//! references/reactivity.md: conditionals, lists, async boundaries, errors.

use leptos::prelude::*;

#[derive(Clone, PartialEq)]
pub struct Item {
    pub id: u32,
    pub name: String,
}

#[component]
fn Small() -> impl IntoView {
    view! { <small>"small"</small> }
}

#[component]
fn Large() -> impl IntoView {
    view! { <strong>"large"</strong> }
}

#[component]
pub fn Conditionals(count: ReadSignal<i32>) -> impl IntoView {
    view! {
        // A comparison in an attribute value must be in braces or brackets:
        // an unbraced `>` ends the tag.
        <Show when=move || { count.get() > 5 } fallback=|| view! { <Small/> }>
            <Large/>
        </Show>

        <p>{move || if count.get() % 2 == 1 { "odd" } else { "even" }}</p>

        // Branches of different types are erased to one type.
        {move || match count.get() {
            0 => view! { <div>"none"</div> }.into_any(),
            _ => view! { <span>"some"</span> }.into_any(),
        }}
    }
}

#[component]
pub fn Lists(items: ReadSignal<Vec<Item>>) -> impl IntoView {
    view! {
        <ul>
            <For each=move || items.get() key=|item| item.id let(item)>
                <li>{item.name}</li>
            </For>
        </ul>
        <ol>
            // `index` is a signal: it changes when rows are reordered.
            <ForEnumerate each=move || items.get() key=|item| item.id let(index, item)>
                <li>{index} ": " {item.name}</li>
            </ForEnumerate>
        </ol>
    }
}

async fn load_number() -> i32 {
    42
}

#[component]
pub fn AsyncBoundaries() -> impl IntoView {
    let number = Resource::new(|| (), |_| load_number());
    view! {
        // Shows the fallback whenever a resource read inside it is pending.
        <Suspense fallback=|| view! { <p>"Loading"</p> }>
            {move || number.get().map(|value| view! { <p>{value}</p> })}
        </Suspense>

        // Shows the fallback the first time only; afterwards the previous
        // content stays while the resource reloads.
        <Transition fallback=|| view! { <p>"Loading"</p> }>
            {move || number.get().map(|value| view! { <p>{value}</p> })}
        </Transition>

        // Awaits one future once.
        <Await future=load_number() let:value>
            <p>{*value}</p>
        </Await>
    }
}

#[component]
pub fn Errors(#[prop(default = "12")] start: &'static str) -> impl IntoView {
    let (text, set_text) = signal(String::from(start));
    let parsed = move || text.get().parse::<i32>();
    view! {
        <input on:input:target=move |event| set_text.set(event.target().value())/>
        <ErrorBoundary fallback=|errors| view! {
            <ul>
                {move || errors.get()
                    .into_iter()
                    .map(|(_, error)| view! { <li>{error.to_string()}</li> })
                    .collect_view()}
            </ul>
        }>
            <p>"Number: " {parsed}</p>
        </ErrorBoundary>
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    #[test]
    fn show_renders_the_fallback_then_the_child() {
        let owner = Owner::new();
        owner.set();
        let (count, set_count) = signal(0);
        let html = view! { <Conditionals count/> }.to_html();
        assert!(html.contains("small") && html.contains("even") && html.contains("none"));
        set_count.set(7);
        let html = view! { <Conditionals count/> }.to_html();
        assert!(html.contains("large") && html.contains("odd") && html.contains("some"));
    }

    #[test]
    fn an_error_is_shown_by_the_boundary() {
        let owner = Owner::new();
        owner.set();
        let html = view! { <Errors/> }.to_html();
        assert!(html.contains("Number: ") && html.contains("12") && !html.contains("<li"));
        let html = view! { <Errors start="twelve"/> }.to_html();
        assert!(html.contains("<li") && html.contains("invalid digit"), "{html}");
        assert!(!html.contains("Number: "), "{html}");
    }

    #[test]
    fn lists_render_each_row() {
        let owner = Owner::new();
        owner.set();
        let (items, _) = signal(vec![
            Item { id: 1, name: "one".into() },
            Item { id: 2, name: "two".into() },
        ]);
        let html = view! { <Lists items/> }.to_html();
        assert_eq!(html.matches("<li").count(), 4);
    }
}
