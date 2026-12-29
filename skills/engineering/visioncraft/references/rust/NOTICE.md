# Notice: third-party Rust material in this directory

## BeautifulRust (MIT)

`steering.md`, `review.md`, `port.md`, both files under `lints/` and three of
the five files under `sources/` (`google-rust-style-guide.md`,
`microsoft-rust-guidelines.md`, `rust-api-guidelines.md`) are from, or adapted
from, **BeautifulRust** by Morgan Linton.

- Upstream: <https://github.com/morganlinton/BeautifulRust>
- Commit: `355776404b0a115df476401f86e3cbe2bc9cd15d` (10 December 2026), the
  head of its `main` branch on 29 December 2026
- Licence: MIT, "Copyright (c) 2026 Morgan Linton". The licence file of that
  commit is beside this notice, byte for byte, as
  [LICENSE-BEAUTIFULRUST](LICENSE-BEAUTIFULRUST)
  (SHA-256 `fe7214bea08bfb3d6b8c34841b54f7bc8ee84b080c83888aed9b0df321705d7c`).

| File here | Upstream path | State |
|---|---|---|
| `sources/google-rust-style-guide.md` | `skills/rust-best-practices/references/google-rust-style-guide.md` | Byte for byte |
| `sources/microsoft-rust-guidelines.md` | `skills/rust-best-practices/references/microsoft-rust-guidelines.md` | Byte for byte |
| `sources/rust-api-guidelines.md` | `skills/rust-best-practices/references/rust-api-guidelines.md` | Byte for byte |
| `lints/clippy.toml` | `lints/clippy.toml` | Byte for byte |
| `lints/lints.toml` | `lints/lints.toml` | Two comment lines differ |
| `steering.md` | `skills/rust-best-practices/SKILL.md` | Adapted |
| `review.md` | `skills/rust-review/SKILL.md` | Adapted |
| `port.md` | `skills/rust-port/SKILL.md` | Adapted |

The material was first taken at commit
`a9cdcfa94d1330c0d41c7f67764c5f7786fbb71d` (30 October 2026). Between that
commit and the one named above, upstream changed three of these files: it
removed `allow-expect-in-tests` from `lints/clippy.toml`, reworded one line of
the final checklist in its best-practices skill, and added two sentences to
"Respect intent" in its review skill. All three corrections are carried, so
the comparison above is with the later commit.

### What differs from upstream

`lints/lints.toml`: the header comment names `../steering.md` where upstream
names its skill, and the suggested command reads
`cargo clippy --all-targets -- -D warnings   (plus the feature set CI uses)`
where upstream has `--all-features`. No lint entry differs.

`steering.md`:

- The front matter and the two-line introduction are replaced by a title, an
  introduction and a table of contents.
- **Section 0, "Scope, execution and publication", is not from BeautifulRust.**
  It is VisionCraft's own (MIT OR Apache-2.0).
- In section 2 the command drops `--all-features` and refers to section 0, and
  the suggestion of the lint files links to the copies here and adds "or has
  an empty `[lints]` table"; the sentence on the suppression lints ends
  "(section 0)".
- In section 3 the five-line example of moving a field out of a `&mut` enum
  is rewritten as a different example, a method that takes a field out of
  `&mut self`. Upstream's example followed the example in *Rust Design
  Patterns*, which is under MPL-2.0 (see below).
- Section 4 gains a paragraph, "Keep the behaviour", on what an idiom or API
  clean-up may change.
- In "References" the opening sentence says that three are digests and two
  are notes, the paths point at `sources/`, the two sources for which no
  digest is carried are marked as notes, and the entry for the Bevy digest
  says it is not included.

`review.md`:

- The front matter is removed and a line of credit added under the title.
- References to the best-practices skill point at `steering.md` and
  `sources/`; the Bevy digest is to be fetched, not read locally.
- The pedantic command drops `--all-features` and gains a comment pointing to
  section 0 of `steering.md`.
- In section 3 the closing paragraph is rewritten: it names the portable scope
  rules (crypto, publication, feature sets), drops upstream's "If it is
  installed" and "Otherwise, rely on the summary above", and adds "A
  hand-rolled crypto primitive is always **Must fix**."
- Section 5 suggests the lint files here, and also for an empty `[lints]`
  table.
- **Section 6, "Carry findings into implementation", is not from
  BeautifulRust.** It is VisionCraft's own.

`port.md`:

- The front matter is removed and a line of credit added under the title.
- **Section 0, "Establish the benefit and boundary", is not from
  BeautifulRust.** It is VisionCraft's own.
- Section 1 gains a fifth step, "Remove only established dead paths"; the
  report gains a "Removed dead code" line; the last paragraph is extended;
  and two references to the best-practices skill point at `steering.md`.
- The clippy command in the checks gains a comment pointing to section 0 of
  `steering.md`.

### What is not carried

Upstream's Bevy digest, its evals, its benchmark, its scripts and its MCP
server are not here. Two of its five source digests are not carried either:
`effective-rust.md` and `rust-design-patterns.md`. The files of those names
under `sources/` are short notes written for this directory, with links.

## The sources of the digests

BeautifulRust's README describes its digests as "paraphrased summaries written
for this project" and licenses them under MIT. Each is still a summary of
someone else's work, so each was compared with that work on 29 December 2026,
as sequences of eight words (words taken as runs of lower-case letters and
digits):

| Digest | Source, as read | Its terms | Shared eight-word sequences | Longest shared run |
|---|---|---|---|---|
| `google-rust-style-guide.md` | `rustguide.md` of <https://github.com/google/styleguide> at `c0dac57f2c52b7ddd228d5ffdf4040436f4d8880` | Text CC BY 3.0; code samples Apache License 2.0 | 24 of 1,606 | 15 words, a documentation comment in a code sample |
| `microsoft-rust-guidelines.md` | `src/` of <https://github.com/microsoft/rust-guidelines> at `28f83063c12243ff21247bf19f7d746328b5c293` | MIT | 2 of 2,432 | 9 words, in a code sample |
| `rust-api-guidelines.md` | `src/` of <https://github.com/rust-lang/api-guidelines> at `97a0969cb07fe4cabb0eed8a56234053f47d83dc` | MIT or Apache License 2.0 | 39 of 1,611 | 20 words, a code sample |

The same comparison found 20 of 2,092 sequences of upstream's Effective Rust
digest in the book (its item titles) and 21 of 1,240 of its Rust Design
Patterns digest in that book (code samples). Those two digests are not
carried, for the reasons in the two notes.

The three that are carried are summaries, with the code fragments counted
above, and are carried on these terms:

**Google Rust Style Guide.** The digest is an adaptation, made by
BeautifulRust, of the *Rust Style Guide* published by Google at
<https://google.github.io/styleguide/rustguide.html>. That repository's README
says: "The style guides in this project are licensed under the CC-By 3.0
License", <https://creativecommons.org/licenses/by/3.0/>, and "Code samples
are licensed under the Apache 2.0 License",
<https://www.apache.org/licenses/LICENSE-2.0>. The text of that licence, for
the code samples, is [`../../LICENSE-APACHE`](../../LICENSE-APACHE). The
digest condenses and rewords the guide and leaves out its rules for
particular builds. Google has not reviewed or endorsed it.

**Pragmatic Rust Guidelines.** Published by Microsoft at
<https://microsoft.github.io/rust-guidelines/> under the MIT licence,
"Copyright (c) Microsoft Corporation." The licence file of the commit named
above is at
[sources/LICENSE-MICROSOFT-RUST-GUIDELINES](sources/LICENSE-MICROSOFT-RUST-GUIDELINES),
byte for byte.

**Rust API Guidelines.** Published by the Rust project at
<https://rust-lang.github.io/api-guidelines/> under the MIT licence or the
Apache License 2.0, at the reader's option, "Copyright (c) 2017 The Rust
Project Developers". Its MIT licence file at the commit named above is at
[sources/LICENSE-RUST-API-GUIDELINES-MIT](sources/LICENSE-RUST-API-GUIDELINES-MIT),
byte for byte.

`steering.md`, `review.md` and `port.md` as carried share no eight-word
sequence with the online edition of *Effective Rust* or with *Rust Design
Patterns*, and one with the other three sources together: `steering.md` has
the eight words of a rule in Google's guide, "Don't use traits merely to
organize code".

The digests state what their sources said when BeautifulRust wrote them.
Nobody checked each rule against its source for this directory.

## First-party files

`browser-wasm.md`, `rune.md`, the two notes under `sources/` and the sections
marked above are VisionCraft's own, under MIT OR Apache-2.0 like the rest of
the skill. The [notice of the skill](../../NOTICE) covers them.
