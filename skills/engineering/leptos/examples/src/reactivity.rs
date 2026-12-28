//! references/reactivity.md: signals, derived values, effects, disposal.

use leptos::prelude::*;

/// Every way of reading and writing a signal that the reference lists.
pub fn read_and_write() -> i32 {
    let (count, set_count) = signal(0i32); // (ReadSignal, WriteSignal)
    set_count.set(1);
    let total = RwSignal::new(count.get()); // one handle for both
    let (read, write) = total.split();

    // Reads that subscribe the running effect, memo or view closure.
    let cloned: i32 = total.get();
    let borrowed: i32 = *total.read();
    let mapped: i32 = total.with(|value| *value * 2);
    // Reads that do not subscribe.
    let quiet: i32 = total.get_untracked() + total.with_untracked(|value| *value);

    // Writes notify subscribers.
    total.set(42);
    total.update(|value| *value += 1);
    *total.write() += 1;
    write.set(read.get() + cloned + borrowed + mapped + quiet);
    total.get()
}

/// Values that are not `Send` need the `_local` constructors.
pub fn local_signals() {
    let handle = RwSignal::new_local(std::rc::Rc::new(1));
    let (read, _write) = signal_local(std::rc::Rc::new(2));
    let _sum = *handle.get_untracked() + *read.get_untracked();
}

/// A closure is a derived signal and runs on every read. A `Memo` caches its
/// value and notifies only when the value changes.
pub fn derived(count: ReadSignal<i32>) -> (Signal<i32>, Memo<i32>) {
    let doubled = move || count.get() * 2;
    let memo = Memo::new(move |_| count.get() * 2);
    (Signal::derive(doubled), memo)
}

/// `Signal<T>` accepts a signal, a memo or a derived closure, so a function
/// or a component property can take any of them.
pub fn label(value: Signal<i32>) -> impl IntoView {
    view! { <p>{value}</p> }
}

pub fn label_callers(count: ReadSignal<i32>) -> impl IntoView {
    let (derived, memo) = derived(count);
    view! {
        {label(count.into())}
        {label(derived)}
        {label(memo.into())}
    }
}

/// A component property of type `Signal<T>` takes only a `Signal<T>` unless
/// it is declared `#[prop(into)]`; with it, the caller may pass a read signal,
/// an `RwSignal`, a memo or a closure as they are.
#[component]
pub fn Shown(#[prop(into)] value: Signal<i32>) -> impl IntoView {
    view! { <output>{value}</output> }
}

#[component]
pub fn ShownFourWays() -> impl IntoView {
    let (count, _set_count) = signal(1);
    let both = RwSignal::new(20);
    let memo = Memo::new(move |_| count.get() * 300);
    view! {
        <Shown value=count/>
        <Shown value=both/>
        <Shown value=memo/>
        <Shown value=move || count.get() * 4000/>
    }
}

/// A `Trigger` carries no value: `track` subscribes, `notify` wakes subscribers.
pub fn trigger() {
    let changed = Trigger::new();
    let _seen = Memo::new(move |_| changed.track());
    changed.notify();
}

/// A stable `Copy` handle to a value that is not reactive.
pub fn stored() -> usize {
    let names = StoredValue::new(vec!["a", "b"]);
    names.with_value(|names| names.len())
}

/// An arena signal is `Copy` and can be moved into several closures. An
/// `ArcRwSignal` is reference-counted and is cloned.
pub fn sharing() -> impl IntoView {
    let count = RwSignal::new(0);
    let increment = move |_| count.update(|n| *n += 1);
    let doubled = move || count.get() * 2;

    let name = ArcRwSignal::new(String::from("Ada"));
    let (for_edit, for_show) = (name.clone(), name);
    let edit = move |_| for_edit.update(|text| text.push('!'));
    let show = move || for_show.get();

    view! {
        <button on:click=increment>{doubled}</button>
        <button on:click=edit>{show}</button>
    }
}

/// The effect forms. With the `ssr` feature the first, third and fourth do
/// not run; `new_isomorphic` runs on the server as well.
pub fn effects(count: ReadSignal<i32>) {
    Effect::new(move |previous: Option<i32>| {
        leptos::logging::log!("count={}, previous={:?}", count.get(), previous);
        count.get()
    });
    Effect::new_isomorphic(move |_| {
        count.track();
    });
    let handle = Effect::watch(
        move || count.get(),
        move |value, previous, _| {
            leptos::logging::log!("{value} after {previous:?}");
        },
        false,
    );
    handle.stop();
    let _render = RenderEffect::new(move |_| count.get());
}

/// Derive a value; do not copy it between signals with an effect.
pub fn derive_not_copy(a: ReadSignal<i32>) -> Memo<i32> {
    Memo::new(move |_| a.get() * 2)
}

/// A disposed signal returns `None` from the `try_` readers.
pub fn after_disposal(signal: RwSignal<i32>) -> (Option<i32>, Option<i32>) {
    signal.dispose();
    (signal.try_get(), signal.try_with(|value| *value))
}

/// Rows that own an `ArcRwSignal` each stay alive while the row does.
pub fn rows() -> RwSignal<Vec<ArcRwSignal<String>>> {
    RwSignal::new(vec![ArcRwSignal::new(String::from("first"))])
}

/// Run when the current owner is cleaned up.
pub fn cleanup(signal: RwSignal<i32>) {
    on_cleanup(move || signal.dispose());
}

/// The constructors from before 0.7 still exist in 0.8 and are deprecated.
#[allow(deprecated)]
pub fn deprecated_forms() {
    let (a, _set_a) = create_signal(0);
    let _b = create_rw_signal(0);
    let _c = create_memo(move |_| a.get());
    create_effect(move |_| a.track());
    let _render = create_render_effect(move |_| a.track());
    let _stop = watch(move || a.get(), |_, _, _| {}, false);
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn handles_are_copy<T: Copy + Send + Sync>() {}
    fn handles_are_clone<T: Clone + Send + Sync>() {}

    #[test]
    fn handle_kinds() {
        handles_are_copy::<RwSignal<String>>();
        handles_are_copy::<ReadSignal<String>>();
        handles_are_copy::<WriteSignal<String>>();
        handles_are_copy::<Memo<String>>();
        handles_are_copy::<Signal<String>>();
        handles_are_copy::<Trigger>();
        handles_are_copy::<StoredValue<String>>();
        handles_are_clone::<ArcRwSignal<String>>();
        handles_are_clone::<ArcMemo<String>>();
        handles_are_clone::<ArcSignal<String>>();
    }

    #[test]
    fn reads_and_writes() {
        let owner = Owner::new();
        owner.set();
        assert_eq!(read_and_write(), 50);
        assert_eq!(stored(), 2);
        local_signals();
        trigger();
        deprecated_forms();
    }

    #[test]
    fn a_signal_property_takes_four_kinds_of_argument() {
        let owner = Owner::new();
        owner.set();
        let html = view! { <ShownFourWays/> }.to_html();
        for value in ["1", "20", "300", "4000"] {
            assert!(html.contains(&format!(">{value}<")), "{value} in {html}");
        }
        assert_eq!(html.matches("<output").count(), 4);
    }

    #[test]
    fn a_memo_runs_once_for_many_reads() {
        let owner = Owner::new();
        owner.set();
        let runs = Arc::new(AtomicUsize::new(0));
        let (count, set_count) = signal(1);
        let memo = Memo::new({
            let runs = runs.clone();
            move |_| {
                runs.fetch_add(1, Ordering::SeqCst);
                count.get() * 2
            }
        });
        assert_eq!((memo.get(), memo.get(), memo.get()), (2, 2, 2));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        set_count.set(2);
        assert_eq!(memo.get(), 4);
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_disposed_signal_reads_as_none() {
        let owner = Owner::new();
        owner.set();
        assert_eq!(after_disposal(RwSignal::new(1)), (None, None));
    }

    #[test]
    fn reading_a_disposed_signal_with_get_panics() {
        let owner = Owner::new();
        owner.set();
        let signal = RwSignal::new(1);
        signal.dispose();
        let read = std::panic::catch_unwind(move || signal.get());
        assert!(read.is_err());
    }

    #[test]
    fn a_memo_does_not_notify_when_its_value_is_unchanged() {
        let owner = Owner::new();
        owner.set();
        let runs = Arc::new(AtomicUsize::new(0));
        let (count, set_count) = signal(1);
        let odd = Memo::new(move |_| count.get() % 2 == 1);
        let label = Memo::new({
            let runs = runs.clone();
            move |_| {
                runs.fetch_add(1, Ordering::SeqCst);
                if odd.get() { "odd" } else { "even" }
            }
        });
        assert_eq!(label.get(), "odd");
        set_count.set(3);
        assert_eq!(label.get(), "odd");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        set_count.set(4);
        assert_eq!(label.get(), "even");
        assert_eq!(runs.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_signal_is_disposed_with_its_owner() {
        let parent = Owner::new();
        parent.set();
        let child = parent.child();
        let signal = child.with(|| RwSignal::new(1));
        assert_eq!(signal.try_get(), Some(1));
        child.cleanup();
        assert_eq!(signal.try_get(), None);
    }

    #[tokio::test]
    async fn only_an_isomorphic_effect_runs_on_the_server() {
        let _ = any_spawner::Executor::init_tokio();
        let owner = Owner::new();
        owner.set();
        let plain = Arc::new(AtomicUsize::new(0));
        let isomorphic = Arc::new(AtomicUsize::new(0));
        let (count, set_count) = signal(1);
        Effect::new({
            let plain = plain.clone();
            move |_| {
                count.track();
                plain.fetch_add(1, Ordering::SeqCst);
            }
        });
        Effect::new_isomorphic({
            let isomorphic = isomorphic.clone();
            move |_| {
                count.track();
                isomorphic.fetch_add(1, Ordering::SeqCst);
            }
        });
        leptos::task::tick().await;
        set_count.set(2);
        leptos::task::tick().await;
        assert_eq!(plain.load(Ordering::SeqCst), 0);
        assert_eq!(isomorphic.load(Ordering::SeqCst), 2);
    }
}
