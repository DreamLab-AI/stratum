# Reactivity: signals, effects, control flow and shared state

For Leptos 0.8. Every block of Rust here is in [the examples crate](../examples/), in `src/reactivity.rs`, `src/control_flow.rs` or `src/stores.rs`, and was compiled for the server and for the browser; statements marked *tested* have a test there. [Tooling](tooling.md#versions-checked) lists the versions.

## Signals

| Type | Handle | Use it for |
|---|---|---|
| `RwSignal<T>` | `Copy` | State read and written through one handle |
| `ReadSignal<T>`, `WriteSignal<T>` | `Copy` | The two halves that `signal()` returns, when a reader must not write |
| `Memo<T>` | `Copy` | A derived value that is cached |
| `Signal<T>` | `Copy` | A function argument or property that accepts a signal, a memo or a derived closure |
| `Trigger` | `Copy` | A notification with no value |
| `StoredValue<T>` | `Copy` | A value that is not reactive but needs a `Copy` handle |
| `ArcRwSignal<T>`, `ArcMemo<T>`, `ArcSignal<T>` | `Clone` | The same as their namesakes, reference-counted: alive while a clone exists |

The `Copy` types are identifiers into an arena owned by the reactive owner that was current when they were made. All of the types above are `Send + Sync` (*tested*). A value that is not `Send` goes in `RwSignal::new_local` or `signal_local`.

```rust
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
```

`get` clones the value. For a large value read with `with` or `read`, and change it in place with `update` or `write`.

## Derived values

```rust
let doubled = move || count.get() * 2;          // runs on every read
let memo = Memo::new(move |_| count.get() * 2); // runs when `count` changes
let derived: Signal<i32> = Signal::derive(doubled);
```

A closure that reads signals is itself reactive and is enough for a cheap value. A `Memo` runs its function once however many times it is read, and again only after a signal it read has changed (*tested*); it also compares the new value with the old, and what depends on it does not run again when they are equal (*tested*). `Signal::derive` wraps a closure without caching it.

A function that takes `Signal<T>` accepts all three once converted (`.into()`, `Signal::derive`), or directly when a component property is `#[prop(into)]`:

```rust
pub fn label(value: Signal<i32>) -> impl IntoView {
    view! { <p>{value}</p> }
}

view! {
    {label(count.into())}
    {label(derived)}
    {label(memo.into())}
}
```

```rust
#[component]
pub fn Shown(#[prop(into)] value: Signal<i32>) -> impl IntoView {
    view! { <output>{value}</output> }
}

view! {
    <Shown value=count/>
    <Shown value=both/>
    <Shown value=memo/>
    <Shown value=move || count.get() * 4000/>
}
```

Here `count` is a `ReadSignal`, `both` an `RwSignal` and `memo` a `Memo`; all four render (*tested*). Without `#[prop(into)]`, `<Shown value=count/>` fails with E0308, "expected `Signal<i32>`, found `ReadSignal<{integer}>`" (*compiled*), and the caller must write `value=count.into()`.

## Reading in the view

```rust
let count = RwSignal::new(0);
let increment = move |_| count.update(|n| *n += 1);
let doubled = move || count.get() * 2;
view! { <button on:click=increment>{doubled}</button> }
```

`{doubled}` and `{move || count.get()}` update, and so does a signal placed directly, `{count}`. `{count.get()}` is evaluated once when the view is built and never again. The same applies outside the view: `format!("{}", name.get())` is a `String` fixed at that moment, and `move || format!("{}", name.get())` is reactive.

A reference-counted signal is cloned for each closure that needs it:

```rust
let name = ArcRwSignal::new(String::from("Ada"));
let (for_edit, for_show) = (name.clone(), name);
let edit = move |_| for_edit.update(|text| text.push('!'));
let show = move || for_show.get();
```

## Owners and disposal

A signal belongs to the owner that was current when it was created: a component, an effect, a memo, a branch of `<Show>` or a row of `<For>`. When that owner is cleaned up, its signals are disposed (*tested*), and an effect or a list row cleans up what it owned before it runs again or is removed. A `Copy` handle kept somewhere longer-lived then refers to nothing.

- Reading a disposed signal with `get` panics (*tested*). `try_get` and `try_with` return `None` (*tested*).
- Create a signal in the scope that should own it, and pass it down.
- For values that are created and removed over time, such as rows, hold an `ArcRwSignal` in each row: it lives as long as the row does.
- `on_cleanup` runs a closure when the current owner is cleaned up.

```rust
pub fn rows() -> RwSignal<Vec<ArcRwSignal<String>>> {
    RwSignal::new(vec![ArcRwSignal::new(String::from("first"))])
}
```

## Effects

```rust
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
```

An effect runs once after the current synchronous work, not at the point where it is created, and again when a signal it read changes. It receives the value it returned last time, `None` on the first run. `Effect::watch` names what it depends on in its first closure; reads in its second are not tracked; the last argument says whether to run immediately. These two sentences follow the documentation of `Effect` in `reactive_graph` 0.2.16.

Under the `ssr` feature `Effect::new` does not run. `Effect::new_isomorphic` runs on the server too (*tested*: after one change the plain effect had run 0 times and the isomorphic one twice). This is why browser-only work belongs in `Effect::new`.

Use an effect for something outside the reactive system. To keep one value in step with another, derive it:

```rust
pub fn derive_not_copy(a: ReadSignal<i32>) -> Memo<i32> {
    Memo::new(move |_| a.get() * 2)
}
```

`batch`, in the prelude, defers only effects of the `ImmediateEffect` kind, as its documentation in `reactive_graph` 0.2.16 says (read, not tested). It is not needed around ordinary writes.

## Conditionals

```rust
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
```

Views are statically typed, so the two arms of an `if` or `match` that return different elements do not compile until each ends in `.into_any()`. Written as `when=move || count.get() > 5`, the `<Show>` above does not compile: the macro reads the `>` as the end of the tag.

## Lists

```rust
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
```

The key decides whether a row is kept or rebuilt. With a key that stays the same, the row's view is not rebuilt when the item's other fields change, so a field that changes must itself be a signal in the row, or the list must be a keyed field of a store (below). A key taken from the position gives every row a new identity when the list is reordered. This paragraph follows the iteration chapter of the Leptos book and was not tested here.

## Async boundaries

```rust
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
```

A resource reads as `None` while it is pending. [Fullstack](fullstack.md#resources) has the kinds of resource.

## Error boundaries

```rust
let (text, set_text) = signal(String::from(start)); // "12" unless a caller says otherwise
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
```

A `Result` whose error implements `std::error::Error` can be placed in a view. `Ok` renders its value. `Err` is handed to the nearest `<ErrorBoundary>`, which shows its fallback in place of its children (*tested* on the server for `"12"` and for `"twelve"`).

## Context and stores

`provide_context(value)` makes a value available to everything rendered below the component that calls it. `use_context::<T>()` returns an `Option`; `expect_context::<T>()` panics when no ancestor provided one. Providing a signal or a store shares state without passing it through every component between.

```rust
use reactive_stores::{Patch, Store};

#[derive(Clone, Debug, Default, PartialEq, Store, Patch)]
pub struct Settings {
    pub count: i32,
    pub name: String,
}

#[component]
pub fn Provider(children: Children) -> impl IntoView {
    provide_context(Store::new(Settings::default()));
    children()
}

#[component]
pub fn Counter() -> impl IntoView {
    let settings = expect_context::<Store<Settings>>();
    let count = settings.count();
    view! {
        <button on:click=move |_| *count.write() += 1>{move || count.get()}</button>
    }
}
```

`#[derive(Store)]` gives the struct one accessor per field, and each field is tracked separately. `#[derive(Patch)]` adds `settings.patch(new_value)`, which updates the store in place from a whole new value and notifies only the fields that differ (*tested*: after a patch that changed `count` and left `name` equal, an effect tracking `count` had run twice and one tracking `name` once). A list whose rows have an identity is declared as a keyed field:

```rust
#[derive(Clone, Debug, Default, Store)]
pub struct Table {
    #[store(key: u32 = |row| row.id)]
    pub rows: Vec<Row>,
}
```

`reactive_stores` is a separate crate. Leptos 0.8.23 works with `reactive_stores` 0.4; add it to `Cargo.toml` beside `leptos`.

| Where the state is needed | Where to put it |
|---|---|
| One component | A signal in that component |
| A parent and its children | A signal in the parent, passed as a property |
| Components far apart | A signal or store provided as context by their nearest common ancestor |
| A struct with many fields that change separately | A `Store` |

## Names from before 0.7

These compile in 0.8 with a deprecation warning that names the replacement (*compiled*).

| Deprecated | Use |
|---|---|
| `create_signal(v)` | `signal(v)` |
| `create_rw_signal(v)` | `RwSignal::new(v)` |
| `create_memo(f)` | `Memo::new(f)` |
| `create_effect(f)` | `Effect::new(f)` |
| `create_render_effect(f)` | `RenderEffect::new(f)` |
| `watch(deps, f, immediate)` | `Effect::watch(deps, f, immediate)` |
