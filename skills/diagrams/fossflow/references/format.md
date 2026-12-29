# The full form

The full form is the model that the FossFLOW library validates before it shows a diagram. Everything on this page was read in the library's source and is cited to it:

- Repository <https://github.com/Abrar74774/FossFLOW>, commit `fe54c3baa3627b6b921d8787d8a819acf19e58cd` (3 December 2026), directory `packages/fossflow-lib`. Paths below are under that directory. It describes itself as a fork continuing `stan-smith/FossFLOW`, whose address answered "not found" on 29 December 2026; see the [notice](../NOTICE).
- The schema is in `src/schemas/`: `model.ts`, `modelItems.ts`, `views.ts`, `connector.ts`, `rectangle.ts`, `textBox.ts`, `icons.ts`, `colors.ts` and `common.ts`. It is written with the schema library zod; the lock file at that commit resolves zod 3.25.76.
- The checks between values are in `src/schemas/validation.ts`, and the defaults in `src/config.ts`.

The model began in the Isoflow library (<https://github.com/markmanx/isoflow>), from which FossFLOW was forked. At Isoflow's commit `339ff083721157dccc604861d7b22bae81d08283` (17 September 2025) the files `model.ts`, `modelItems.ts`, `views.ts`, `textBox.ts`, `colors.ts` and `common.ts` are the same as at the FossFLOW commit, and four differ: `connector.ts`, `icons.ts`, `rectangle.ts` and `validation.ts`. This page describes the FossFLOW commit and no other.

A table's **Type** column uses these words: *string*, *number* (any JSON number), *boolean*, *coords* (an object `{"x": number, "y": number}`), *id* (a string; the schema sets no pattern and no length). "Optional" means the key may be left out. It does not mean the value may be `null`: the schema refuses `null` everywhere. A length is counted in UTF-16 code units, as JavaScript counts it, so a character outside the Basic Multilingual Plane, such as most emoji, counts as two.

A key the schema does not list is dropped without an error. That is why a misspelt or misplaced key gives a file that loads and shows less than its author meant.

## The model

| Key | Type | Required | Limit and meaning |
|---|---|---|---|
| `title` | string | yes | At most 100 |
| `version` | string | no | At most 10. The schema limits its length and nothing else |
| `description` | string | no | At most 1,000 |
| `items` | array of [items](#an-item) | yes | The things in the diagram, without positions. May be empty |
| `views` | array of [views](#a-view) | yes | Each view places items and holds the connectors, rectangles and text boxes. May be empty, and then nothing is drawn |
| `icons` | array of [icons](#an-icon) | yes | Every icon an item names. May be empty |
| `colors` | array of [colours](#a-colour) | yes | Every colour a connector or a rectangle names by id. May be empty |

All four arrays are required even when empty. Beside the model, the library reads two more top-level keys from the data it is given, which the schema does not hold: `fitToView` (a boolean; fit the view to the window when it loads) and `view` (the id of the view to show; the first view otherwise) (`src/types/isoflowProps.ts`, `src/hooks/useInitialDataManager.ts`). The application writes `fitToScreen` into its own exports (`packages/fossflow-app/src/App.tsx`).

## An item

| Key | Type | Required | Limit and meaning |
|---|---|---|---|
| `id` | id | yes | Named by a view item to place it |
| `name` | string | yes | At most 100. The label |
| `description` | string | no | At most 1,000 |
| `icon` | id | no | The `id` of an entry in `icons`. If the id is not there, the file is refused. An empty string counts as no icon |

An item has no position. A `position`, a `type` or any other key on it is dropped.

## A view

| Key | Type | Required | Limit and meaning |
|---|---|---|---|
| `id` | id | yes | |
| `name` | string | yes | At most 100 |
| `description` | string | no | At most 1,000 |
| `lastUpdated` | string | no | A date and time in the form `2026-12-29T09:00:00Z`: the day must exist, the seconds and a fraction of them are optional, and the final `Z` is required. An offset such as `+01:00` is refused |
| `items` | array of view items | yes | Where each item stands |
| `connectors` | array of [connectors](#a-connector) | no | |
| `rectangles` | array of [rectangles](#a-rectangle) | no | |
| `textBoxes` | array of [text boxes](#a-text-box) | no | |

A **view item**:

| Key | Type | Required | Limit and meaning |
|---|---|---|---|
| `id` | id | yes | The `id` of an entry in the top-level `items`. If there is none, the file is refused |
| `tile` | coords | yes | The tile it stands on |
| `labelHeight` | number | no | How far the label stands above the tile. The default is 80 (`VIEW_ITEM_DEFAULTS`) |

## A connector

| Key | Type | Required | Limit and meaning |
|---|---|---|---|
| `id` | id | yes | |
| `anchors` | array of anchors | yes | At least two, or the file is refused: the first is where the connector starts and the last where it ends; any between are points it passes through |
| `color` | id | no | The `id` of an entry in `colors`. If there is none, the file is refused. An empty string counts as none |
| `customColor` | string | no | A colour written out instead of named. The source's comment says "For custom RGB colors"; the schema sets no form |
| `width` | number | no | Default 10 |
| `style` | `"SOLID"`, `"DOTTED"` or `"DASHED"` | no | Default `"SOLID"`. Capitals are required |
| `lineType` | `"SINGLE"`, `"DOUBLE"` or `"DOUBLE_WITH_CIRCLE"` | no | Default `"SINGLE"` |
| `showArrow` | boolean | no | Default `true` |
| `labels` | array of labels | no | At most 256 |
| `description`, `startLabel`, `endLabel` | string | no | At most 1,000 each. The source marks these and the three heights below "Legacy label fields (for backward compatibility)"; use `labels` |
| `startLabelHeight`, `centerLabelHeight`, `endLabelHeight` | number | no | |

An **anchor**:

| Key | Type | Required | Meaning |
|---|---|---|---|
| `id` | id | yes | |
| `ref` | object | yes | Exactly one of the three keys below, or the file is refused |
| `ref.item` | id | | The `id` of an item **placed in this view**. An item that is only in the top-level `items`, or only in another view, will not do |
| `ref.anchor` | id | | The `id` of another anchor of any connector in this view |
| `ref.tile` | coords | | A tile |

A **label**:

| Key | Type | Required | Limit and meaning |
|---|---|---|---|
| `id` | id | yes | |
| `text` | string | yes | At most 1,000 |
| `position` | number | yes | From 0 to 100: how far along the connector, as a percentage |
| `height` | number | no | The source's comment says "Vertical offset" |
| `line` | `"1"` or `"2"` | no | Which line of a double connector. A string, not a number. The source says it defaults to `"1"` |
| `showLine` | boolean | no | Whether a dotted line joins the label to the connector. The source says it defaults to `true` |

## A rectangle

| Key | Type | Required | Meaning |
|---|---|---|---|
| `id` | id | yes | |
| `from`, `to` | coords | yes | Two opposite corner tiles |
| `color` | id | no | As for a connector: it must be in `colors` |
| `customColor` | string | no | As for a connector |

## A text box

| Key | Type | Required | Limit and meaning |
|---|---|---|---|
| `id` | id | yes | |
| `tile` | coords | yes | |
| `content` | string | yes | At most 100. The key is `content`; a key named `text` is dropped and the box is then refused for having no content |
| `fontSize` | number | no | Default 0.6 |
| `orientation` | `"X"` or `"Y"` | no | Which of the two grid axes the text is projected along (`ProjectionOrientationEnum` in `src/types/common.ts`). Default `"X"` |

## An icon

| Key | Type | Required | Limit and meaning |
|---|---|---|---|
| `id` | id | yes | What an item's `icon` names |
| `name` | string | yes | At most 100 |
| `url` | string | yes | Where the picture is: in the editor's own collections a `data:` URL holding an SVG. The schema sets no form, and an empty string passes |
| `collection` | string | no | At most 100. The application treats `"imported"` as an icon the user added and keeps it with the diagram |
| `isIsometric` | boolean | no | Whether the picture is already drawn in isometric view. One that is not is laid flat onto the tile in the grid's projection (`src/hooks/useIcon.tsx` and the `NonIsometricIcon` component) |
| `scale` | number | no | From 0.1 to 3 |

## A colour

| Key | Type | Required | Limit and meaning |
|---|---|---|---|
| `id` | id | yes | What `color` names |
| `value` | string | yes | At most 7, which is the length of `#rrggbb`. The schema checks the length and nothing else |

A file must define every colour it names. The library's own default colour, with the id `__DEFAULT__`, is not added to a loaded file, so naming it without defining it is refused.

## The checks between values

After the shape, the library checks that values which name other values find them. A file is refused when:

| Type of issue in `validation.ts` | Cause |
|---|---|
| `INVALID_MODEL_TO_ICON_REF` | An item's `icon` is not the `id` of an entry in `icons` |
| `INVALID_VIEW_ITEM_TO_MODEL_ITEM_REF` | A view item's `id` is not the `id` of an entry in `items` |
| `INVALID_CONNECTOR_COLOR_REF`, `INVALID_RECTANGLE_COLOR_REF` | A `color` is not the `id` of an entry in `colors` |
| `CONNECTOR_TOO_FEW_ANCHORS` | A connector has fewer than two anchors |
| `INVALID_ANCHOR_REF` | An anchor's `ref` does not hold exactly one of `item`, `anchor` and `tile` |
| `INVALID_ANCHOR_TO_VIEW_ITEM_REF` | An anchor's `ref.item` is not placed in the same view |
| `INVALID_ANCHOR_TO_ANCHOR_REF` | An anchor's `ref.anchor` is not an anchor in the same view |

These run only when every value has its type. One wrong type anywhere and the library reports that alone.

The schema does **not** check that ids are unique, that an item is placed in some view, that two items are on different tiles, or that a colour's value is a colour. `stratum-isometric check` warns about the first three.

## The grid

A position is a tile, `{"x": …, "y": …}`. The schema takes any numbers; the editor places things on whole tiles, so write whole numbers. Either sign is allowed and there is no stated range.

The library turns a tile into a point on the screen like this (`getTilePosition` in `src/utils/renderer.ts`, with the sizes in `src/config.ts`): a tile is 141.5 units wide and 81.9 high at full zoom; the point moves right by half a width for each step of `x` and left by half a width for each step of `y`; and it moves **up** by half a height for each step of either. So:

- adding to `x` goes up and to the right;
- adding to `y` goes up and to the left;
- tiles with the same `x + y` are level across the screen, and a larger `x + y` is further up, which reads as further back.

For a flow that reads from left to right, increase `x` and decrease `y` together, or simply lay the main line along `x` and accept that it climbs to the right. This is read from the arithmetic, not seen.

## A whole file

[`../examples/bakery-full.json`](../examples/bakery-full.json) is a made-up diagram that uses each part once: four items, one icon of its own, two colours, one view with three connectors (one with a bend at a tile, one double, one dashed, two with labels), two rectangles and two text boxes. The library accepted it at the commit above ([checking](checking.md#what-the-command-was-compared-with)).

## How a file reaches the schema

The library's own menu opens a file with "Open": it parses the JSON, turns a [compact](compact.md) file into a model, and validates the result as above; on a failure it shows an alert with the words "There is an error in your model." and logs the issues to the browser's console (`src/components/MainMenu/MainMenu.tsx`, `src/hooks/useInitialDataManager.ts`). That is the path this skill describes and the command restates.

The application built around the library (`packages/fossflow-app`) has further ways in: its own import, a saved session, storage on a server. In the source they fill in or replace parts of a file before the library sees it: one keeps the editor's current icons when the file has no `icons` key, another substitutes a set of colours when `colors` is empty. They were read and not tried, and a file that passes the schema as it stands does not depend on them.
