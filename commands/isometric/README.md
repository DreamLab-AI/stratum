# Isometric diagram check

`stratum-isometric` reads a diagram file written for the FossFLOW editor and says whether that editor's library would accept it, without the editor, Node or a network. It is the tool of the skill [`fossflow`](../../skills/diagrams/fossflow/SKILL.md), in the module [`diagrams`](../../skills/diagrams/README.md). It reads files and prints a report. It writes nothing, fetches nothing and starts no program, and it draws nothing: a file it accepts has still not been seen.

Build from this repository at a pinned revision with `cargo build --locked --release`, and stage `stratum-isometric` into the workspace image. `cargo test --locked` reads the skill's two examples, so it runs in this tree.

```sh
stratum-isometric check examples/bakery-compact.json examples/bakery-full.json
stratum-isometric check --json examples/bakery-full.json
stratum-isometric icons
```

run from the skill's directory, print

```text
examples/bakery-compact.json: accepted (compact form: 6 items, 1 view, 5 connectors)
examples/bakery-full.json: accepted (full form: 4 items, 1 view, 3 connectors)
```

then the same report for one file as JSON, then 37 icon ids.

## What it checks

The rules are those of the FossFLOW library, `packages/fossflow-lib` of <https://github.com/Abrar74774/FossFLOW> at commit `fe54c3baa3627b6b921d8787d8a819acf19e58cd` (3 December 2026), read in its source and written again here in Rust. No line of that library is carried; [`NOTICE`](NOTICE) names the files read and the licence.

A file whose `_.f` is the string `compact` is checked as the **compact form**, and any other file as the **full form**. That is the library's own test when a file is opened from its menu (`src/components/MainMenu/MainMenu.tsx`).

**Full form.** The library validates a model with the schema in `src/schemas/`, and the command restates it field for field: the types, which keys are required, the length limits (counted in UTF-16 code units, as JavaScript counts a string's length), the ranges, the fixed words for a connector's `style` and `lineType`, a label's `line` and a text box's `orientation`, and the date form of a view's `lastUpdated`. Then it follows the references, as `src/schemas/validation.ts` does: an item's `icon` to `icons`, a view item to the top-level `items`, a connector's and a rectangle's `color` to `colors`, an anchor to an item placed in the same view or to another anchor of that view, an anchor that names exactly one of `item`, `anchor` and `tile`, and at least two anchors to a connector. As in the library, the references are not followed when a value has the wrong type, is missing or is a word outside its list; a value that is only too long or out of range does not stop them.

An error has a code, a place and a sentence. For a fault of shape the code is the name the schema library gives it (`invalid_type`, `too_big`, `too_small`, `invalid_enum_value`, `invalid_union`, `invalid_string`), and the place is the path that library reports. For a fault of reference the code is the name of the issue's type in `validation.ts` (`INVALID_MODEL_TO_ICON_REF` and seven more), and the place is where the reference is written; the library reports those against the whole file.

**Compact form.** The library has no schema for it. It builds a full model from the file (`transformFromCompactFormat` in `src/utils/exportOptions.ts`) and validates that. The command states the result directly: `t` is a string of at most 100 code units; `i` is an array of items, each an array of a name (a string, at most 100), an optional icon id (a string) and an optional description (a string, at most 1,000); `v` is an array of views, each an array of two arrays: positions `[item index, x, y]` and connections `[from index, to index]`. An index is a whole number that counts items from 0, and both ends of a connection must have a position in the same view. Its own codes are `compact_type` and `compact_index`.

**Warnings.** A file can pass the schema and still not be what its author meant. The command warns, and still accepts, when:

| Code | Meaning |
|---|---|
| `unknown_key` | A key the schema does not have at that place. The library drops it without a word: a top-level `connectors`, or a `position` on an item, is dropped this way. The top-level keys `fitToView`, `fitToScreen` and `view`, which the library or its application read beside the model, are not reported |
| `no_view` | `views` is empty, so the editor opens an empty canvas whatever `items` holds |
| `unplaced_item` | An item is in no view, so it is not drawn |
| `duplicate_id` | Two entries of one list share an id; the library finds the first |
| `shared_tile` | Two items of a view stand on one tile |
| `unknown_icon` | Compact form only: an icon id that is not one of the 37 of the Isoflow collection and does not begin with `aws`, `azure`, `gcp` or `k8s`. The library gives such an id an empty picture |
| `compact_version` | Compact form only: `_.v` is not `"1.0"`. The library writes that value and does not read it |

`--deny-warnings` makes a warning fail the run. The exit status is 0 when every file is accepted, 1 when one is rejected or a denied warning was given, and 2 when a file could not be read, the command line was wrong or the output, that of `--help` and `--version` included, could not be written (a full device, or a reader that has gone away); the other files are still reported. Only a regular file is read: a directory, a device or a named pipe is refused without being opened, and one that takes a file's name just before the file is opened is refused without waiting for it. When standard error cannot be written, the messages are lost and the exit status is the same.

A message quotes no string of the file but an id, and what is printed from a file or a file name is escaped in both reports. In the text report printable ASCII is kept and every other character is written as its code point, `\u{202e}`. The JSON report is ASCII too: inside its strings every character but a space and printable ASCII is written as JSON's own `\uXXXX` escape, two of them for a character outside the Basic Multilingual Plane, so a program that parses the report reads the same strings and a terminal that prints it shows no control or direction character of the file. A file larger than 32 MiB is refused, and at most 512 files are read in one run.

## How it was compared with the library

[`tests/corpus`](tests/corpus) holds 166 made-up files, each right or wrong in one way: 108 in the full form, 54 in the compact form, three that are not JSON and one with a number no 64-bit float holds. Every file was passed through the library's own path for an opened file (the compact transform where the file says so, then `modelSchema.safeParse`) at the commit above, with the packages of its lock file installed by `npm ci --ignore-scripts` under Node 22.23.3 (zod 3.25.76, `@isoflow/isopacks` 0.0.10), by one short test file, [`tests/upstream/corpus.test.ts`](tests/upstream/corpus.test.ts), run with the library's own Jest configuration. The library declares Node 24 or newer; npm warned and installed. What the library said is kept as [`tests/golden/upstream.tsv`](tests/golden/upstream.tsv), and the tests hold the command to it without Node:

- The verdict is the same on 157 files: 46 accepted and 111 rejected by both.
- For each of the 81 full-form files that the library's schema rejects, the command reports the same issues at the same paths, no more and no fewer.
- On nine files the command rejects what the library accepts, each on purpose, listed with the reason in [`tests/golden/differences.tsv`](tests/golden/differences.tsv): in the compact form a description of `null`, `false` or `0`, an index written as a string or as a one-element array, an item written as a string or as an object with the keys `"0"` and `"1"`, and a connection written as a string, all of which the library takes by accident of JavaScript; and in either form a number such as `1e999`, which JavaScript reads as infinity and the JSON parser used here refuses.

The skill's two examples were passed through the same path and accepted ([`tests/golden/examples.upstream.tsv`](tests/golden/examples.upstream.tsv)).

To repeat it, in a scratch directory and not in a workspace that holds anything else, since it installs 1,070 packages from the npm registry and runs the library's test runner:

```sh
git clone https://github.com/Abrar74774/FossFLOW && cd FossFLOW
git checkout fe54c3baa3627b6b921d8787d8a819acf19e58cd
npm ci --ignore-scripts
mkdir packages/fossflow-lib/src/__corpus__
cp "$STRATUM/commands/isometric/tests/upstream/corpus.test.ts" packages/fossflow-lib/src/__corpus__/
cd packages/fossflow-lib
CORPUS_DIR="$STRATUM/commands/isometric/tests/corpus" CORPUS_OUT="$PWD/upstream.tsv" npx --no-install jest src/__corpus__
cmp upstream.tsv "$STRATUM/commands/isometric/tests/golden/upstream.tsv"
```

with `STRATUM` the path of this repository. That sequence was run twice on 29 December 2026, the second time in a new directory from the published test file, and `cmp` found the two tables the same, as it did for the examples' table.

Not compared, and not claimed: any file outside that corpus; a lone surrogate escape in a string, which JavaScript reads and this parser refuses; a byte-order mark, which this parser refuses; nesting deeper than 128 levels, which this parser refuses; any other commit or release of the library, the Isoflow library it began from, or any other editor that reads these files. Nothing was drawn: no file was opened in the editor, in a browser or anywhere else, so what an accepted file looks like is not known from this command. The application around the library has other ways to load a file (its own import, its saved sessions, its server storage), which fill in or replace parts of a file before the library sees it; they were read and are not modelled.

## Not here

No generator. The compact form is already the short way to write a diagram, and the library expands it when the file is opened; a program that filled a template would add nothing a copied example does not. No icon is carried: `icons` prints the 37 ids of one collection, which are the names of its files, and no artwork. No conversion between the two forms. No fixing: the command reports and does not edit.

## Check

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```
