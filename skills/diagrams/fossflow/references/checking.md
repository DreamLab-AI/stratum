# Checking a file

## With the command

```sh
stratum-isometric check examples/bakery-compact.json
stratum-isometric check --deny-warnings examples/bakery-full.json
stratum-isometric icons
```

`check` takes any number of files, or `-` for standard input, and decides the form of each as the editor does: a file whose `_.f` is `"compact"` is compact, and every other file is full. It prints one line for a file and one for each finding:

```text
my-diagram.json: rejected (2 errors, 1 warning)
  error too_big at items.0.name: 101 UTF-16 code units, and at most 100 are allowed
  error INVALID_MODEL_TO_ICON_REF at items.1.icon: no icon with the id "server" is in `icons`
  warning unplaced_item at items.3: "spare" is placed in no view, so it is not drawn
```

The place is a path into the file: `items.1.icon` is the `icon` of the second item, counting from 0. `--json` prints the same report as one JSON document, with `files[].accepted`, `errors` and `warnings`. `--deny-warnings` makes a warning fail the run.

| Exit status | Meaning |
|---|---|
| 0 | Every file accepted |
| 1 | A file rejected, or a warning with `--deny-warnings` |
| 2 | A file could not be read, the command line was wrong, or the report could not be written |

It reads the files and writes nothing. It does not open the editor, a browser or a network connection.

### Errors

An error means the editor's library, at the commit the command was written from, would refuse the file.

| Code | Meaning |
|---|---|
| `not_json` | The bytes are not JSON. The line and column are given |
| `invalid_type` | A value has the wrong type, is `null`, or is required and missing |
| `too_big`, `too_small` | A string or a list is too long, or a number is out of its range |
| `invalid_enum_value`, `invalid_union` | A word is not one of the fixed set for that key, such as `"solid"` for `"SOLID"` |
| `invalid_string` | `lastUpdated` is not a date and time in the form required |
| `INVALID_MODEL_TO_ICON_REF` and the seven other names in capitals | A value names something that is not there. [The format reference](format.md#the-checks-between-values) lists them |
| `compact_type`, `compact_index` | Compact form: a value has the wrong type or is missing; an index is not a whole number that names an item, or names an item with no position in that view |

When the file has an `invalid_type`, `invalid_enum_value` or `invalid_union` error, the reference checks were not run, as in the library: correct those and check again.

### Warnings

A warning means the file passes and something in it is probably not what was meant.

| Code | Meaning |
|---|---|
| `unknown_key` | A key the schema does not have there. The editor drops it without a word |
| `no_view` | No view, so an empty canvas |
| `unplaced_item` | An item in no view, so not drawn |
| `duplicate_id` | Two entries of one list with the same id; the editor finds the first |
| `shared_tile` | Two items of a view on one tile |
| `unknown_icon` | Compact form: an icon id that is not in the `isoflow` collection and has no prefix of the other four |
| `compact_version` | Compact form: `_.v` is not `"1.0"` |

## What the command was compared with

The command is a second statement of the library's rules, so it was compared with the library. A corpus of 166 made-up files, each right or wrong in one way, was passed through the library's own code for an opened file (its compact transform where the file says so, then its schema) at commit `fe54c3baa3627b6b921d8787d8a819acf19e58cd` of <https://github.com/Abrar74774/FossFLOW>, on 29 December 2026 under Node 22.23.3 with zod 3.25.76. On 157 files the two agree, and for every full-form file the library's schema rejects the command reports the same issues at the same paths. The corpus, the library's answers and the tests that hold the command to them are in `commands/isometric/tests` of this repository.

The two examples of this skill were passed through the same code and accepted.

### Where the command is stricter

On nine files of the corpus the command rejects what the library accepts. They are the cases that were tried, not every accident of JavaScript the compact transform allows:

| File holds | The library | The command |
|---|---|---|
| Compact form: an item's description is `null`, `false` or `0` | Stores an empty description | `compact_type`: a description is a string or is left out |
| Compact form: an index written as a string, `"0"`, or as an array, `[0]` | Builds the item's id from its text, so it works | `compact_index`: an index is a whole number |
| Compact form: an item written as a string, `"abc"` | Reads its characters as name, icon and description | `compact_type`: an item is an array |
| Compact form: an item written as an object with the keys `"0"` and `"1"` | Reads the two values as name and icon | `compact_type`: an item is an array |
| Compact form: a connection written as a string, `"12"` | Reads its two characters as the two ends | `compact_type`: a connection is an array of two indices |
| Either form: a number such as `1e999` | JavaScript reads it as infinity and the schema takes it | `not_json`: the parser refuses a number no 64-bit float holds |

## What a passing check does not tell you

- **What the diagram looks like.** Nothing was rendered to write this skill, and the command renders nothing. Overlapping labels, a connector routed through an item, a zone that misses the things it should hold, and whether the layout reads at all are visible only in the editor.
- **Whether an icon id of a vendor collection exists.** The command knows the 37 ids of one collection and the prefixes of the others.
- **Whether another release of the editor accepts the file.** The rules are one commit's. The Isoflow library the format began in differs in four of the schema's files.
- **Whether the application's other ways of loading a file treat it the same.** [The format reference](format.md#how-a-file-reaches-the-schema) names them.

So report a file as "accepted by `stratum-isometric check`" and not as working, until someone has opened it.

## By hand, without the command

If `stratum-isometric` is not installed, check the following and say that no program checked the file.

Full form:

1. The file is one JSON object with `title`, `items`, `views`, `icons` and `colors`, the last four being arrays. Nothing is `null`.
2. Every item has an `id` and a `name`; every `icon` on an item is the `id` of an entry in `icons`, and that entry has a `name` and a `url`.
3. Every view has an `id`, a `name` and `items`; every view item has the `id` of a top-level item and a `tile` with numeric `x` and `y`.
4. Every connector has an `id` and at least two anchors; every anchor has an `id` and a `ref` with exactly one of `item`, `anchor` and `tile`; every `ref.item` is placed in that view.
5. Every `color` is the `id` of an entry in `colors`, and every colour's `value` is at most seven characters.
6. `style` is `SOLID`, `DOTTED` or `DASHED`; `lineType` is `SINGLE`, `DOUBLE` or `DOUBLE_WITH_CIRCLE`; a label's `position` is from 0 to 100; a text box has `content`, not `text`.
7. Names and titles are at most 100 characters and descriptions at most 1,000.

Compact form:

1. `_` is `{"f": "compact", "v": "1.0"}` and `t` is a string.
2. Every item is an array that starts with a name; the icon and the description, if present, are strings.
3. Every view is an array of two arrays; every position is `[index, x, y]` with an index from 0 to one less than the number of items.
4. Both ends of every connection are indices that have a position in the same view.

## Opening it in the editor

Only the editor shows the picture. The FossFLOW repository's README describes how to run it; this skill installs and starts nothing. If you have the editor open and are permitted to use it, open the file from its menu, look for missing pictures, crossed connectors and clipped labels, and say that you did. If you have not, say that the file is unopened.
