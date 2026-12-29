# Rust Design Patterns (a note, not a digest)

*Rust Design Patterns* is a community book at
<https://rust-unofficial.github.io/patterns/>. Its source is
<https://github.com/rust-unofficial/patterns>, whose README says, "The content
of this repository is licensed under **MPL-2.0**".

This file is a pointer. The Mozilla Public License 2.0 keeps a file that
contains or modifies its covered text under the same licence, and this
directory is offered on other terms, so no digest of the book and none of its
code is carried here. Read the book itself.

## What it is for

Go there for a concrete, named technique with code and a discussion of its
advantages and disadvantages, or to check whether something you are about to
write is a known anti-pattern. [steering.md](../steering.md) states rules; the
book shows worked forms.

The parts below are the book's own, from its contents list; the descriptions
are this note's.

| Part | What it holds |
|---|---|
| Idioms | Small conventions of everyday Rust: borrowed types for arguments, building strings with `format!`, constructors and `Default`, collections as smart pointers, finalisation in destructors, `mem::take` and `mem::replace`, on-stack dynamic dispatch, iterating over an `Option`, passing variables to a closure, privacy for extensibility, temporary mutability, returning a consumed argument on error, and three pages on FFI |
| Design patterns | Behavioural (command, interpreter, newtype, RAII guards, strategy, visitor), creational (builder, fold), structural (composing structs, small crates, containing unsafety in small modules, custom traits for complex bounds) and two for FFI |
| Anti-patterns | Cloning to satisfy the borrow checker, `#[deny(warnings)]`, and `Deref` polymorphism |
| Functional programming | Programming paradigms, generics as type classes, functional optics |
| Additional resources | Design principles |

Checked on 29 December 2026 against `src/SUMMARY.md` of the repository at
commit `36fdd17cdebfffd7af94479a4caa9375e40bde80` (21 September 2026).
