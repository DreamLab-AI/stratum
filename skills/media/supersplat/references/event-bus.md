# SuperSplat event bus (3.6.0)

`window.scene.events` is the editor's internal `Events` bus (`src/events.ts`). Two
kinds of call:

- `ev.invoke(name, ...args)` runs a function registered with `events.function(name, …)`
  and returns its value.
- `ev.fire(name, ...args)` triggers handlers registered with `events.on(name, …)`;
  it returns nothing, so read state back afterwards.

This is not a published API. It is pinned to SuperSplat 3.6.0 (`8c28d721`); after a
version bump, re-list the names with
`grep -rhoE "events\.(function|on)\('[a-zA-Z.]+'" src | sort -u` in the new source.

## Upstream reference observations on a disposable 3.6.0 scene

| Call | Kind | Result |
|---|---|---|
| `scene.splats` | invoke | array of loaded splats; each has `name`, `numSplats`, `numSelected`, `numDeleted` |
| `scene.dirty` | invoke | `false` after load, `true` after any edit |
| `camera.getPose` | invoke | `{ position, target, fov }` |
| `select.all` | fire | `numSelected` = `numSplats` |
| `select.delete` | fire | selected splats move to `numDeleted`; `numSplats` drops by the same |
| `edit.undo` | fire | the delete is reverted, selection restored |
| `select.none` | fire | `numSelected` = 0 |

For a selection test use a disposable copy, inspect the initial counts, then run select.all and select.none and compare counts after the next rendered frames. Keep deletion and saving separate from inspection. A failed request can have changed the selection. Read back state before continuing.

## Present in 3.6.0 source, not exercised here

Read the handler in `src/` for its argument shape before using one of these, and
check its effect through `scene.splats` counters or a screenshot.

- Selection: `select.invert`, `select.hide`, `select.unhide`, `select.byBox`,
  `select.bySphere`, `select.rect`, `select.point`, `select.colorMatch`, `select.byMask`
- Editing: `edit.redo`, `edit.duplicate`, `edit.separate`, `edit.applyColor`, `edit.resetColor`
- Camera: `camera.setPose`, `camera.focus`, `camera.reset`, `camera.setFov`, `camera.align`
- Output: `render.image`, `render.video`, `scene.write`, `scene.export`, `doc.save`

A save from the editor is a browser download. For a reproducible file, repeat the edit locally with splat-transform.
