# A Rust-native UI for desktop and browser: a note

Independently written VisionCraft guidance (MIT OR Apache-2.0). Read it with
[browser-wasm.md](browser-wasm.md) when a user interface itself, not only the
logic beneath it, may be written in Rust.

[browser-wasm.md](browser-wasm.md) moves logic into Rust and keeps the
project's existing UI framework. That stays the default. This note is for a
project that has already decided its view layer should be Rust as well, on
desktop and on the web, and has chosen a framework for it. The skill
recommends none and carries no scaffold for one.

## One framework, as an example of what to establish

Rune, <https://github.com/anomalyco/rune>, describes itself as a "Native UI
framework". On 29 December 2026 its repository was public, its `LICENSE` file
was the MIT licence, its default branch was `dev`, and it had published no
release and no tag. It is not on crates.io: the crate named `rune` there is an
unrelated project, an embeddable scripting language. Nothing else about it was
checked for this note, and it was not built or run.

So a project could depend on it only by a git revision of an unreleased
branch. This skill does not ask a reader to do that. Where a project already
has, treat it as you would any unreleased dependency:

- Record the exact revision and read the framework's own documentation and
  changelog at that revision. Do not rely on a summary written elsewhere,
  this note included.
- Treat a change of revision as a dependency upgrade: read what changed,
  rerun every gate and record the old and new revisions.
- Never write a registry requirement for a name that belongs to another
  project.
- Confirm the licence at the pinned revision, and that the revision is still
  fetchable from a clean checkout with an empty cache.

## Evidence for any Rust-native UI

Whatever the framework, extend [browser-wasm.md](browser-wasm.md) section 4:

1. Keep state and transitions in a module with no UI types, and cover it
   with native `cargo test`. The view only renders it.
2. Where the framework offers a way to drive a view without a display, test
   the real view through it: locate a control, act on it, assert on the state
   and on what is shown.
3. Build for `wasm32-unknown-unknown` on every change, with `cargo clippy`
   for that target, and record the size of the `.wasm` against a budget.
4. Run one real browser journey through the built bundle: load it, check for
   console errors, operate a control and observe the change.
5. State the web target's limits up front, from the framework's own
   documentation at the pinned revision: which graphics interface it needs
   and what happens without it, whether assistive technology can read the
   interface, and whether text selection, find and links behave as on a
   page. A canvas-rendered interface may offer none of these.

A step that the environment cannot run (no GPU adapter, no browser) is a
visible non-pass, not a skipped row. Steps 1 to 3 show the logic, the view
wiring and the bundle; they do not show pixels or a loaded page.
