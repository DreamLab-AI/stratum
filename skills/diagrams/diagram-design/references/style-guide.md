# Style Guide

**The single source of truth for colors, typography, and tokens.** Every diagram draws from this — not from hex values inlined in other reference files. A project that wants its own look keeps a changed copy of this file (see [`onboarding.md`](onboarding.md)); the installed skill is not edited.

Default skin is a cool editorial palette — white-smoke paper, jet-black ink, burnt orange accent, blue-slate muted. The type references give some of these values as literals in their SVG patterns; when a project has its own values, read each literal back to its role here and use the project's.

---

## Tokens

### Semantic roles

Every token is referred to by **semantic role**, not by its hex value. Type references (`type-*.md`) and SKILL.md say `accent`, not `#b03e1b`.

| Role | Purpose | Default (light) | Default (dark) |
|---|---|---|---|
| `paper` | Page background, default node fill | `#f5f5f5` (white-smoke) | `#2d3142` (jet-black) |
| `paper-2` | Diagram container bg, secondary fill | `#ececec` | `#393e53` |
| `ink` | Primary text, primary stroke | `#2d3142` (jet-black) | `#f5f5f5` (white-smoke) |
| `muted` | Secondary text, default arrow stroke | `#4f5d75` (blue-slate) | `#bfc0c0` (silver) |
| `soft` | Sublabels, boundary labels | `#5a6580` | `#a5afc1` |
| `rule` | Hairline borders | `rgba(45,49,66,0.12)` | `rgba(245,245,245,0.12)` |
| `rule-solid` | Stronger borders, baselines | `#bfc0c0` (silver) | `rgba(191,192,192,0.25)` |
| `accent` | Focal / 1–2 max per diagram | `#b03e1b` (burnt orange) | `#f29667` |
| `accent-tint` | Fill for accent-bordered boxes | `rgba(176,62,27,0.08)` | `rgba(242,150,103,0.10)` |
| `link` | HTTP/API calls, external arrows | `#2e5aa8` | `#8bb0e6` |

> The `accent` and `soft` of both skins, the dark `link` and the light `series-3` are not the values of the source at the pinned commit, which failed the contrast thresholds below; [`NOTICE`](../NOTICE) lists each.

### Contrast

Ratios by the WCAG 2.2 definition, computed with `stratum-uiux contrast` on 29 December 2026 and cut to two decimals. A tint is composited over `paper` first. Text of the sizes used here needs 4.5:1 (success criterion 1.4.3); a line, border or mark that the reader needs in order to understand the figure needs 3:1 against what is next to it (1.4.11).

| Token | Light: `paper` | `paper-2` | `accent-tint` | `store` | `white` | Dark: `paper` | `paper-2` | `accent-tint` | `store` |
|---|---|---|---|---|---|---|---|---|---|
| `ink` | 11.82 | 10.90 | 10.49 | 10.81 | 12.88 | 11.82 | 9.68 | 9.93 | 10.19 |
| `muted` | 6.10 | 5.63 | 5.42 | 5.58 | 6.65 | 7.06 | 5.79 | 5.93 | 6.09 |
| `soft` | 5.33 | 4.92 | 4.74 | 4.88 | 5.82 | 5.83 | 4.77 | 4.90 | 5.02 |
| `accent` | 5.42 | 5.00 | 4.81 | 4.96 | 5.91 | 5.72 | 4.69 | 4.81 | 4.93 |
| `link` | 6.12 | 5.65 | 5.44 | 5.60 | 6.67 | 5.79 | 4.75 | 4.87 | 5.00 |

Series colours on `paper`, as strokes: light 3.20, 4.06, 3.48, 4.15, 5.12; dark 5.48, 4.74, 6.15, 4.10, 3.54.

- Text goes on in a full-strength token. Text in `ink` at reduced opacity fails quickly: at 0.40 it is 2.21:1 on `paper`.
- `rule`, `rule-solid`, `paper-2` and the tints are below 3:1 by design. They may decorate; they may not be the only sign of anything.
- `series-1` to `series-5` pass 3:1 as strokes and are not text colours. Name each series in `ink` beside its line or in the legend.
- A project's own values are computed again before the first diagram is drawn with them. Without the command, the arithmetic is in the definition of "contrast ratio" in WCAG 2.2.

### Inversion rule (light → dark)

Any `rgba(45,49,66, X)` in light becomes `rgba(245,245,245, X)` in dark. Same opacities, RGB flipped. The accent gets a slight hue-shift brighter to read on dark paper.

### Series palette (multi-series chart types only)

A small set of desaturated, editorial-tone colors for chart types that genuinely need to distinguish multiple overlapping entities (currently: **radar**). The "1-focal" rule still holds — `accent` is reserved for the focal series; the palette below covers the rest.

| Token | Light | Dark | Notes |
|---|---|---|---|
| `series-1` | `#7c8f6f` (sage) | `#9caf8f` | Non-focal series |
| `series-2` | `#5e7a9b` (dusty-blue) | `#82a0c0` | Non-focal series |
| `series-3` | `#a37c45` (mustard) | `#d3ad7a` | Non-focal series |
| `series-4` | `#9c6b50` (rust-brown) | `#b88670` | Non-focal series |
| `series-5` | `#6e6479` (slate) | `#8d8298` | Non-focal series |

Fills sit at `0.18` opacity light, `0.22` dark; strokes use the full color. **Don't backfill these tokens to non-chart types** — architecture, swimlane, etc. continue to use muted-ink variants. The series palette is opt-in for diagrams where overlapping shapes demand distinguishable color, not a license to add color elsewhere.

---

## Typography

| Role | Family | Size | Weight | Usage |
|---|---|---|---|---|
| `title` | serif | 1.75rem | 400 | Page H1 |
| `node-name` | sans | 12px | 600 | Human-readable labels |
| `sublabel` | mono | 9px | 400 | Port, protocol, URL, field type |
| `eyebrow` | mono | 7–8px | 500, tracked 0.18em, uppercase | Type tags, axis labels |
| `arrow-label` | mono | 8px | 400, tracked 0.06em | Arrow annotations |
| `callout` | serif *italic* | 14px | 400 | Editorial asides only |

### Font stack

| Role | Stack |
|---|---|
| sans | `system-ui, sans-serif` |
| serif | `Georgia, serif` |
| mono | `ui-monospace, monospace` |

Nothing is fetched: a diagram names fonts the reader's own system has. They differ from one system to the next, and so do the widths of the labels, so leave about a tenth of a label's width free on each side of it. A project with its own fonts puts them first in the stack; it embeds a font only where the font's licence allows it.

**Load-bearing rule:** Mono is for *technical* content (ports, commands, URLs, field types). Names go in sans. Page title is serif. Italic serif is reserved for annotation callouts (see [primitive-annotation.md](primitive-annotation.md)). Never use mono as a blanket "dev" font.

---

## Stroke, radius, spacing

| Token | Value | Use |
|---|---|---|
| `stroke-thin` | `0.8` | Tag-box outlines, leaf nodes |
| `stroke-default` | `1` | Most strokes |
| `stroke-strong` | `1.2` | Emphasis strokes |
| `radius-sm` | `4` | Small tags |
| `radius-md` | `6` | Node boxes |
| `radius-lg` | `8` | Containers, rings |
| `grid` | `4` | Every designed coordinate, box size and gap is divisible by 4. Font sizes, stroke widths, text baselines and positions computed from data are exempt |

---

## Node type → treatment

Semantic role combinations — reference these by name in type specs.

| Type | Fill | Stroke |
|---|---|---|
| `focal` (1–2 max) | `accent-tint` | `accent` |
| `backend` | `#ffffff` (white) | `ink` |
| `store` | `ink @ 0.05` | `muted` |
| `external` | `ink @ 0.03` | `ink @ 0.30` |
| `input` | `muted @ 0.10` | `soft` |
| `optional` | `ink @ 0.02` | `ink @ 0.20` dashed `4,3` |
| `security` | `accent @ 0.05` | `accent @ 0.50` dashed `4,4` |

---

## Customizing the skin

Work on a copy in the project, never on this file:

1. **From a source** the user names: see [`onboarding.md`](onboarding.md).
2. **By hand**: change the hex values in a copy of the tables above, compute the contrast again, and check that the accent still reads as focal.
3. **From design tokens**: map the project's token file to the roles above.

### Constraints (don't break these)

- **Contrast**: every token used as text reaches 4.5:1 on every surface it is drawn on, and every essential line or mark 3:1.
- **One accent**: pick one color for `accent`. Two accents erases the focal signal.
- **No rainbow palette**: if a brand has 8 colors, pick 3 (paper, ink, accent). The rest become `muted` variants.
- **Serif + sans + mono**: three families, not more. If brand typography is all sans, keep serif for `title` and `callout` anyway — the contrast is load-bearing.
- **Paper is warm-neutral, not pure white**: pure white turns the design sterile. Pick a cream, bone, or light grey with a hint of warmth.
- **Dot pattern is optional, not default**: the 22×22 dot pattern is an opt-in "dotted paper" variant (good for long-form editorial hero diagrams). The default background is a clean `paper` fill, no pattern. When the pattern is enabled, it should sit at ~10% opacity of `ink` on `paper` — visible but quiet.
- **Container is clean by default**: the diagram sits directly on the page paper, no secondary container background or border. A framed variant (`paper-2` bg + `rule` border + 8px radius + padding) is available as an opt-in for card-heavy layouts, but don't reach for it by default — the extra chrome fights the figure.
