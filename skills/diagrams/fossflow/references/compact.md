# The compact form

The compact form is a short way to write a diagram of items and plain connectors. FossFLOW added it to the library it forked; its two functions, `transformToCompactFormat` and `transformFromCompactFormat`, are in `packages/fossflow-lib/src/utils/exportOptions.ts` of <https://github.com/Abrar74774/FossFLOW> at commit `fe54c3baa3627b6b921d8787d8a819acf19e58cd` (3 December 2026), and first appear in that repository's history in commit `77b304c98a53cdf753172c48507ef29f4503a00f` of 17 July 2025. This page was written from those two functions. The library has no schema for the form: it turns a compact file into a [full model](format.md) and validates that.

```json
{
  "t": "Bakery orders",
  "i": [
    ["Customer", "user", "Orders at the counter or by phone"],
    ["Till", "cardterminal", "Takes the order and the payment"]
  ],
  "v": [
    [
      [[0, -3, 0], [1, 0, 0]],
      [[0, 1]]
    ]
  ],
  "_": { "f": "compact", "v": "1.0" }
}
```

[`../examples/bakery-compact.json`](../examples/bakery-compact.json) is the whole of this made-up diagram: six items and five connections.

## The keys

| Key | Holds | Rule |
|---|---|---|
| `_` | `{"f": "compact", "v": "1.0"}` | `_.f` must be exactly the string `compact`: it is how the library's "Open" tells the two forms apart, and a file without it is read as a full model and refused. The library writes `"v": "1.0"` and does not read it |
| `t` | The title | A string, required, at most 100 code units |
| `i` | The items | An array. Each item is an array of up to three strings: the name (required, at most 100), an icon id (may be left out or empty), and a description (may be left out; at most 1,000) |
| `v` | The views | An array. Each view is an array of two arrays: the positions, then the connections. Both must be there, even when the second is empty |

A **position** is `[item index, x, y]`: the index counts the items of `i` from 0, and `x` and `y` are the [tile](format.md#the-grid). A **connection** is `[from index, to index]`. Both ends of a connection must have a position **in the same view**, or the file is refused. An item with no position in any view is not drawn.

The limits are those of the full model, because that is what is validated. The numbers 30, 100 and 40 that the library's source also holds are where its own **export** cuts a name, a description and a title (`transformToCompactFormat`); a file you write may be longer and still load. Keep to them anyway if the file may be exported and read back.

## What the editor makes of it

From the source of `transformFromCompactFormat`:

- Item *n* becomes a model item with the id `item_n`, and each position a view item for it with a label height of 80.
- Each icon id used becomes an entry in `icons`. If the id, or a name equal to it, is in the collections built into the library, the entry gets that icon's picture; if not, it gets an empty `url`, and the item is drawn with no picture. No file is refused for an unknown icon id. [The icon reference](icons.md) says which ids exist.
- View *n* gets the id `view_n` and the name "View" and its number counted from 1.
- Each connection becomes a connector of two anchors, from the first item to the second, with the style `SOLID`, a width of 10 and the colour `color1`, which the transform defines as `#a5b8f3`. That is the only colour.
- The model's `version` is `"1.0"`.

So the compact form cannot say: a colour, a line style, a label, an arrow setting, a bend, a rectangle, a text box, an icon of your own, or a view's name. For any of those, write the [full form](format.md), or open the compact file in the editor and add them there.

The other direction loses the same things: the library's compact export keeps names, icon ids, descriptions, positions and the two ends of each connector, and drops the rest.

## Stricter here than in the library

`stratum-isometric check` refuses, among other accidents of JavaScript that the library lets through, a description of `null`, `false` or `0` (stored as empty); an index written as a string, such as `"0"`, or as an array, `[0]`; an item written as a string (the library takes its first three characters as name, icon and description) or as an object with the keys `"0"` and `"1"`; a connection written as a string, such as `"12"`; and, in either form, a number such as `1e999`. None is worth relying on, and these are the cases that were tried, not a complete list. [Checking](checking.md#where-the-command-is-stricter) has the list.
