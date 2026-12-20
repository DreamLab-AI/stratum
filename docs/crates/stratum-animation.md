# stratum-animation

The renderer of Stratum's terminal scenes: a capybara at a mountain hot spring, a schematic globe of federated hosts, and scrolling terrain, drawn as UTF-8 Braille rows with ANSI 256-colour escapes. Published on crates.io (it has no `publish = false`; its version is pinned exactly in the workspace `Cargo.toml`), first in a tag at `v0.1.0-alpha.30`. It has no dependencies. The one user in this repository is [`stratum-animate`](stratum-animate.md), the player.

## What it is for

A frame is a pure function of its inputs. The crate does no terminal, filesystem or clock access: the caller passes the viewport size, the scene, the elapsed seconds, any host samples and whether playback is paused, and gets the rows back. The same inputs always give the same rows, so a frame can be recorded, compared in a test, or drawn by another front end.

## What it provides

| Item | Purpose |
|---|---|
| `render(size, scene, t, hosts, playback)` | The rows of one frame for a viewport of `size` (columns, rows) at `t` seconds. The drawing is capped at 150 columns by 50 rows (and one column narrower than the viewport). Below 33 by 14 it returns one row, `Resize to 33 x 14`, cut to the width. |
| `Scene` | `Federation`, `Voice(Option<Pose>)` and `Terrain`. `Voice(None)` cycles the poses by itself; `Voice(Some(pose))` holds one. `#[non_exhaustive]`. |
| `Pose` | The capybara's eight expressions, in presentation order (`Pose::ALL`): `Idle`, `Listening`, `Thinking`, `Speaking`, `Delighted`, `Startled`, `Shy`, `Sleepy`. `Pose::automatic(t)` gives the pose of the automatic cycle, four seconds each; `next` advances with wraparound. `#[non_exhaustive]`. |
| `Host` | A host for the federation scene: `name` and an optional `sample`, the sample's age in seconds and its CPU and RAM percentages. |
| `Playback` | `Playing` shows the scene's subtitle; `Paused` shows `PAUSED` in its place. `#[non_exhaustive]`. |

## A frame

Every frame has a title row (`S T R A T U M / <scene>`), a subtitle row, the drawing, the scene's detail rows, a blank row and a key legend (`1 Federation 2 Voice 3 Terrain Space Pause Q Quit`, or a shorter one below 61 columns). Rows carry their own colour escapes and none resets the style, so the caller resets it after drawing.

- **Voice.** The capybara in the given pose, with a detail row of `AUTO` or `HOLD` and the pose's name. `Delighted` is drawn as its own four-second orbit around the hot spring.
- **Terrain.** Contour lines scrolling towards the viewer, with a ring drawn above them, with the detail row `H O R I Z O N`.
- **Federation.** A rotating wire globe with each host on an orbit around it. Up to six hosts, and fewer on a short viewport, get a detail row: name, CPU, RAM and the sample's age, or `STALE` once the sample is more than 330 seconds old, or `awaiting frame` for a host with no sample. More hosts give `+ N other hosts`; none gives `Waiting for telemetry`. Names are labelled on the globe only when there are at most four.

## Invariants it holds

- **No input reaches the terminal as a control.** A host name is reduced to ASCII letters, digits, `-`, `_` and `.`, at most 16 characters, before it is drawn, so a name cannot carry an escape sequence (tested by `telemetry_labels`).
- **A frame fits its viewport.** For sizes from 20 by 4 to 288 by 77, every scene gives no more rows than the viewport has and no row wider than it, escapes aside (`sizes`).
- **Every pose looks different.** The eight poses have distinct artwork, and the automatic cycle returns to `Idle` after 32 seconds (`cycle`).

## What it deliberately does not do

- It reads no telemetry: the caller supplies `Host` values.
- It writes nothing, clears nothing and does not reset the terminal's style.
- It keeps no state between frames; animation is the caller advancing `t`.

## Tests

`cargo test -p stratum-animation`: the three unit tests above and the documentation example.
