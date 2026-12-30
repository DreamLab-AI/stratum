# Layer Stack

**Best for:** OSI model, CSS cascade, context hierarchy, tech stack, abstraction layers, memory hierarchy.

## Layout conventions
- Horizontal bands stacked vertically. Each layer is a full-width rectangle (same x, same width). 4–6 layers total.
- Layer height 56–72px, width typically 800–880px inside a 1000px viewBox.
- Each row contains (left→right):
  1. **Index tag** on the far left (`L3`, `07`, `APPLICATION`) — mono 8–9px eyebrow.
  2. **Layer name** slightly right of center-left — sans 14–16px 600.
  3. **Sublabel / note** on the far right — mono 9–10px muted.
- Hairlines: 1px `rule` (`rgba(45,49,66,0.12)`) between layers and along the top and bottom of the stack. No outline round the stack and none at its sides: only the focal layer has a stroke of its own. The hairline is faint by design, so the index tags and names must carry the order.
- Fills: either neutral shades that get darker down the stack (white, then `paper`, then `paper-2`, as in the example; two neighbours may share one) OR all `paper`. Pick one and hold it. The hairlines stay in both, and the focal layer has its tint instead.
- Direction indicator on the LEFT margin (outside the stack): small up/down arrow + mono label (`abstraction ↑`, `packets ↓`).
- Accent on **one** focal layer (stroke + subtle tint fill) — the bottleneck, the pay-rent layer, the one under discussion.

## Anti-patterns
- Layers that aren't actually hierarchical (use swimlane or architecture).
- Skipped numbering (missing L4 between L3 and L5 without explanation).
- Every layer a different color — hierarchy invisible.
- Inconsistent layer heights without reason.

## Examples
- `assets/example-layers.html` — minimal light
