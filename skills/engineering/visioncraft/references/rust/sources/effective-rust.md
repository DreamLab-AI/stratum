# Effective Rust (a note, not a digest)

*Effective Rust: 35 Specific Ways to Improve Your Rust Code*, by David
Drysdale, is free to read online at <https://www.lurklurk.org/effective-rust/>.
Its title page says a printed and ebook version is published by O'Reilly
Media, with a release date of April 2024.

This file is a pointer. The pages of the online edition that were read carry
the line "© 2024 Galloglass Consulting Limited" and the badge of the Creative Commons
Attribution-NonCommercial-NoDerivatives 4.0 International licence
(<https://creativecommons.org/licenses/by-nc-nd/4.0/>). That licence does not
allow adapted material to be shared, so no digest of the book is carried
here. Read the book itself.

## What it is for

The book is a set of numbered items, each one a piece of advice with its
reasoning, in the manner of the other "Effective" books. It is the place to
go when a rule in [steering.md](../steering.md) needs its argument: why one
of two workable designs is the better default, and what the other costs.

Its 35 items are in six chapters. The chapter names are the book's; the
descriptions are this note's.

| Chapter | Items | Go there for |
|---|---|---|
| Types | 1 to 9 | Modelling data and behaviour in the type system, the `Option` and `Result` transforms, error types, conversions, newtypes, builders, reference and pointer types, iterator transforms |
| Traits | 10 to 13 | The standard traits, `Drop` and RAII, generics against trait objects, default implementations |
| Concepts | 14 to 20 | Lifetimes, the borrow checker, `unsafe`, shared-state parallelism, panics, reflection, premature optimisation |
| Dependencies | 21 to 26 | Semantic versioning, visibility, wildcard imports, re-exports, the dependency graph, features |
| Tooling | 27 to 32 | Documentation, macros, Clippy, kinds of test, the wider tooling, continuous integration |
| Beyond Standard Rust | 33 to 35 | `no_std`, FFI boundaries, `bindgen` |

## Reading it today

The preface says the text is written for the 2018 edition of Rust and that
the code fragments and error messages were produced with `rustc` 1.70. It
also says the items do not cover async Rust. Check anything the book calls
recent or forthcoming against the toolchain the project actually uses.

Checked on 29 December 2026 against the online edition's contents list,
title page and preface.
