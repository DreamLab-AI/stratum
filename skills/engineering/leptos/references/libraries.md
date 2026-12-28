# Third-party crates: check before adopting

A crate built on Leptos declares which Leptos versions it accepts. One that accepts only 0.6 or 0.7 cannot be used in a 0.8 project. cargo does not refuse it: it resolves a second copy of Leptos beside the project's own (observed with `leptos_hotkeys` 0.2.2, which brought in `leptos` 0.6.15), and the crate's components and signals are then types of that other copy. Check the crate, not a list.

## How to check

```sh
cargo info leptos-use            # newest version, its features, its repository
cargo add leptos-use --dry-run   # would it resolve with this project's leptos?
cargo tree -d | grep '^leptos v'  # after adding: prints nothing when there is one leptos
```

Then look at three things:

1. **The declared requirement.** The crate's page on crates.io lists its dependency on `leptos` under each version. It must accept the project's version.
2. **The date of the last release**, against the date of the Leptos release the project uses.
3. **Whether it builds for both halves.** A crate that touches the browser must also compile for the server, or be optional behind `hydrate`. Run both `cargo check` lines from [the skill](../SKILL.md#start-a-project) after adding it.

Prefer a crate that is small enough to read, and prefer a browser feature or a few lines of the project's own code to a dependency that has not released since the Leptos version before last.

## The registry on 28 December 2026

These figures were read from the crates.io API on that date: the most recently published version of each crate that was not yanked, the day it was published, and the requirement on `leptos` that version declares. They say nothing about quality, and they will be out of date; run the commands above. Only `leptos-use` was compiled here.

| Crate | Subject | Most recent version | Published | Requires `leptos` |
|---|---|---|---|---|
| `leptos-use` | Utility functions, after VueUse | 0.20.0 | 20 October 2026 | `^0.8` |
| `leptos_i18n` | Translations | 0.6.4 | 23 November 2026 | `^0.8` |
| `leptos-struct-table` | A table component generated from a struct | 0.20.0 | 19 November 2026 | `^0.8` |
| `lucide-leptos` | Lucide icons | 3.63.0 | 29 October 2026 | `^0.8.0` |
| `leptodon` | Components | 1.7.0 | 2 October 2026 | `^0.8.21` |
| `leptos_animate` | Animation | 0.1.15 | 16 August 2026 | `^0.8.20` |
| `leptos_toaster` | Toast notifications | 0.3.0 | 15 July 2026 | `^0.8` |
| `leptos-chartistry` | Charts | 0.2.3 | 23 January 2026 | `^0.8` |
| `leptos_icons` | An icon component, used with `icondata` | 0.7.1 | 4 January 2026 | `>=0.8.3` |
| `floating-ui-leptos` | Positioning of floating elements | 0.6.0 | 4 November 2025 | `^0.8.0` |
| `leptos-leaflet` | Leaflet maps | 0.10.2 | 11 October 2025 | `^0.8` |
| `leptos-shadcn-ui` | Components | 0.9.0 | 20 September 2025 | `^0.8` |
| `thaw` | Components | 0.4.8 | 3 August 2025 | `^0.7.7` (its 0.5.0-beta, of 3 May 2025, requires `^0.8.0`) |
| `leptoaster` | Toast notifications | 0.2.3 | 23 May 2025 | `^0.8` |
| `phosphor-leptos` | Phosphor icons | 0.8.0 | 9 May 2025 | `^0.8` |
| `leptos-material` | Material components | 0.6.1 | 23 August 2024 | `^0.6.12` |
| `leptos_hotkeys` | Keyboard shortcuts | 0.2.2 | 4 July 2024 | `^0.6` |
| `leptos_image` | Image optimisation | 0.2.0 | 5 February 2024 | `^0.6` |
| `leptonic` | Components | 0.5.0 | 1 February 2024 | `^0.6.5` |

The most recent versions of the last four require Leptos 0.6, and `thaw` accepts 0.8 only in a beta; do not add any of them to a 0.8 project without checking again. Styling tools that do not depend on Leptos at all (a CSS file named by `style-file`, Tailwind, CSS modules) are not constrained by the Leptos version.

## `leptos-use`, compiled

With `leptos-use` 0.20.0 these three helpers compiled for the server and for the browser against Leptos 0.8.23:

```toml
leptos-use = { version = "0.20", default-features = false, features = ["use_window", "use_document", "use_cookie"] }
codee = "0.3"

[features]
ssr = ["leptos-use/ssr", "leptos/ssr"]
```

```rust
use codee::string::FromToStringCodec;
use leptos::prelude::*;
use leptos_use::{use_cookie, use_document, use_window};

#[component]
pub fn Probe() -> impl IntoView {
    let window = use_window();
    let document = use_document();
    let (cookie, _set_cookie) = use_cookie::<String, FromToStringCodec>("name");
    let in_browser = window.as_ref().is_some() && document.as_ref().is_some();
    view! { <p>{in_browser} {move || cookie.get()}</p> }
}
```

`leptos-use` has an `ssr` feature and no `hydrate` feature. Each helper is a feature of its own when default features are off. This fragment is not part of the examples crate, so that the crate depends on nothing outside the Leptos project; it was compiled separately and nothing in it was run.
