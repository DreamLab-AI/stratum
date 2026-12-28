//! references/reactivity.md: context and `reactive_stores`.

use leptos::prelude::*;
use reactive_stores::{Patch, Store};

#[derive(Clone, Debug, Default, PartialEq, Store, Patch)]
pub struct Settings {
    pub count: i32,
    pub name: String,
}

#[derive(Clone, Debug, Store)]
pub struct Row {
    pub id: u32,
    pub label: String,
}

#[derive(Clone, Debug, Default, Store)]
pub struct Table {
    // A keyed field: each row is found by its id, not by its position.
    #[store(key: u32 = |row| row.id)]
    pub rows: Vec<Row>,
}

#[component]
pub fn Provider(children: Children) -> impl IntoView {
    provide_context(Store::new(Settings::default()));
    children()
}

/// Reads and writes one field. A write to `name` does not re-run this.
#[component]
pub fn Counter() -> impl IntoView {
    let settings = expect_context::<Store<Settings>>();
    let count = settings.count();
    view! {
        <button on:click=move |_| *count.write() += 1>{move || count.get()}</button>
    }
}

/// `use_context` returns an `Option`; `expect_context` panics when absent.
pub fn optional_settings() -> Option<Store<Settings>> {
    use_context::<Store<Settings>>()
}

/// `patch` writes a whole value and notifies only the fields that differ
/// (the second test below).
pub fn replace(settings: Store<Settings>, next: Settings) {
    settings.patch(next);
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    #[test]
    fn fields_are_read_and_patched() {
        let owner = Owner::new();
        owner.set();
        let settings = Store::new(Settings::default());
        *settings.count().write() += 1;
        assert_eq!(settings.count().get(), 1);
        replace(settings, Settings { count: 5, name: "new".into() });
        assert_eq!(settings.get(), Settings { count: 5, name: "new".into() });
        assert!(optional_settings().is_none());
    }

    #[tokio::test]
    async fn patch_notifies_only_the_field_that_differs() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let _ = any_spawner::Executor::init_tokio();
        let owner = Owner::new();
        owner.set();
        let settings = Store::new(Settings { count: 1, name: "same".into() });
        let count_runs = Arc::new(AtomicUsize::new(0));
        let name_runs = Arc::new(AtomicUsize::new(0));
        Effect::new_isomorphic({
            let count_runs = count_runs.clone();
            move |_| {
                settings.count().track();
                count_runs.fetch_add(1, Ordering::SeqCst);
            }
        });
        Effect::new_isomorphic({
            let name_runs = name_runs.clone();
            move |_| {
                settings.name().track();
                name_runs.fetch_add(1, Ordering::SeqCst);
            }
        });
        leptos::task::tick().await;
        replace(settings, Settings { count: 2, name: "same".into() });
        leptos::task::tick().await;
        assert_eq!(count_runs.load(Ordering::SeqCst), 2);
        assert_eq!(name_runs.load(Ordering::SeqCst), 1);
    }
}
