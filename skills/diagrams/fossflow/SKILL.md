---
name: fossflow
description: "Write an isometric diagram of a network, a system or an architecture as a JSON file that the FossFLOW editor opens: items on a grid with icons, connectors, labelled zones and text. Covers the editor's compact form and its full model, how icon ids work, and a command that checks a file against the editor's schema offline. Use for an isometric infrastructure or architecture picture that someone will open and adjust in that editor. Not for flowcharts, sequence or state diagrams (use mermaid-diagrams), and not for an illustrated figure of a mechanism (use anatomy)."
license: "AGPL-3.0-only (see NOTICE)"
---
# FossFLOW diagrams

FossFLOW is an open-source editor for isometric diagrams: boxes, servers and other icons standing on a grid, joined by connectors, with coloured zones and text beside them. It opens and saves a diagram as one JSON file. This skill writes that file.

It does not draw. Nothing here renders a diagram, and nothing here has seen one rendered ([notice](NOTICE)). What you hand over is a file that the editor's own schema accepts, which `stratum-isometric check` establishes, and a plain statement that nobody has looked at the picture yet.

The format belongs to the editor, not to this skill. Everything below was read in the editor's source at one commit, named in [the format reference](references/format.md). A later release may differ.

## Choose the form

| | Compact form | Full form |
|---|---|---|
| What it holds | A title, items (name, icon id, description), and for each view where the items stand and which are joined | The editor's whole model: items, views, connectors with anchors, labels, styles and colours, rectangles, text boxes, and the icons themselves |
| Icons | Named by id. The editor fills in the picture from the icon collections built into it | Each icon used must be **in the file**, with its picture as a URL. An id with no entry in `icons` stops the file loading |
| Connectors | From one item to another, default look | Any number of anchors, bends at chosen tiles, colour, line style, double lines, any number of labels |
| Zones and text | None | Rectangles and text boxes |
| Size | The example here is 623 bytes | The example here is 4,563 bytes with one small icon. The data files of the five icon collections in the package the editor uses come to 2.5 MB, so a file that embeds them all is at least that |

Start with the **compact form** whenever the diagram is items and plain connectors. It is the only form in which you can use the editor's built-in icons without carrying their artwork. Use the **full form** when the picture needs zones, labels, coloured or dashed connectors, or text, and then either leave the items without icons, embed icons of your own, or follow [the icon reference](references/icons.md) to embed ones from the installed package.

A file written in the compact form and opened in the editor can be arranged there and saved from the editor, which is the practical way to get a full file with built-in icons.

## Write it

1. **List the items.** One per thing a reader must find: a name of at most 100 characters (the editor's compact export cuts names to 30, so keep them short) and, if it helps, a description.
2. **Pick icon ids.** `stratum-isometric icons` prints the 37 ids of the editor's general collection. [The icon reference](references/icons.md) says how ids are formed, how to list the other collections from the installed package, and whose artwork they are.
3. **Place the items.** Positions are tiles on a grid: whole numbers, `x` and `y`, either sign. Leave three or four tiles between neighbours so that labels and connectors have room; put things that belong together in a row or a block, and the flow in one direction. How the two axes fall on the screen is in [the format reference](references/format.md#the-grid).
4. **Join them.** In the compact form a connection is a pair of item indices. In the full form a connector is a list of anchors, the first and the last on items.
5. **Check the file**, below, and correct what it reports.
6. **Say what was not done.** The file has not been opened in the editor unless you opened it. Say so, and say which checks ran.

Two made-up examples of the same small system are in [`examples/`](examples): [`bakery-compact.json`](examples/bakery-compact.json) and [`bakery-full.json`](examples/bakery-full.json). Copy one and change it.

## Check it

```sh
stratum-isometric check examples/bakery-compact.json examples/bakery-full.json
```

prints one line for each accepted file:

```text
examples/bakery-compact.json: accepted (compact form: 6 items, 1 view, 5 connectors)
examples/bakery-full.json: accepted (full form: 4 items, 1 view, 3 connectors)
```

A rejected file is listed with each fault, its place in the file and what was expected; the exit status is 1. A warning marks something the schema accepts and a reader would not want, such as an item that is in no view. [The checking reference](references/checking.md) explains each code, what the command was compared with, and what it cannot tell you.

`stratum-isometric` is published in this repository, in `commands/isometric`, and the skill's catalogue entry requires it, so a store offers this skill only where the command is installed. The same reference has the rules to check by hand, for reading a file where it is not; say then that no program checked the file.

## What goes wrong

| What is seen | Likely cause |
|---|---|
| The editor says there is an error in the model and loads nothing | The file fails the schema. In the full form the usual causes are an item whose `icon` has no entry in `icons`, a `color` that is not in `colors`, a missing `views`, `icons` or `colors` (all are required, even when empty), or `null` where a key should be left out |
| A compact file is refused and shows nothing | The compact transform broke before the schema was reached: `i` or `v` is not an array, a view lacks its second array (the connections, which may be empty), or an item is `null`, or a position or a connection is a number or `null` where an array belongs. The error is not caught and the model is never loaded |
| The file loads and the canvas is empty | `views` is empty, or the items were given a `position` at the top level instead of a `tile` in a view. The schema drops keys it does not know, so such a file passes; the command warns |
| The whole file is refused for one connector | An anchor names an item that is not placed in that view, or a connector has fewer than two anchors. Either stops the file, not just the connector |
| An item is a label with no picture | Its icon id is not in the file (full form), or is not an id of a built-in collection (compact form) |

These are read from the editor's source, not observed.

## References

| Need | File |
|---|---|
| Every field of the full form, its type and limit, the grid, the defaults | [references/format.md](references/format.md) |
| The compact form, and what the editor makes of it | [references/compact.md](references/compact.md) |
| Icon ids, the collections, embedding an icon, whose the artwork is | [references/icons.md](references/icons.md) |
| The command's report, the rules by hand, what was compared and what was not | [references/checking.md](references/checking.md) |
