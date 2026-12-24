---
name: wardley-maps
description: Map a value chain against evolution, assess build or buy choices and produce editable Wardley maps, an interactive SVG and a vector figure for a printed report.
---

# Wardley maps

Start with one user's need and one decision. Identify the components needed to meet it. For each dependency ask what would stop working if it disappeared. Draw the link from the dependent to the capability it needs. Mark the user as an anchor.

Use observations to place each component. Visibility runs from 0 for hidden infrastructure to 1 for direct contact with the user. Evolution runs from 0 for a novel capability to 1 for a widely available utility. The renderer uses boundaries of 0.2, 0.5 and 0.8 for genesis, custom, product and commodity. These are plotting conventions. Record the evidence and uncertainty beside the source. A proprietary implementation alone does not establish that the underlying capability is novel.

## Render locally

From this skill directory choose one of e-commerce, saas-b2b, ai-startup or marketplace. These are illustrative starting points. Change the positions and dependencies to match the project.

```sh
set -eu
work=$(mktemp -d)
stratum-reports map assets/templates.json "$work/draft" --template saas-b2b
stratum-reports map "$work/draft/map.owm" "$work/review"
```

Use map.svg for local inspection. Hover over or focus a component to highlight its label and inspect the coordinates. Arrow tooltips identify the dependencies. Use map.json or map.owm for editing and map.mmd for an editor supporting wardley-beta. For a typeset report generate into a new subdirectory under figures/, load graphicx and tikz and use `\input{figures/strategy/map.tex}`. No browser service is needed.

The OWM reader supports titles, anchors, components, dependencies and full-line comments beginning with //. It rejects unsupported directives. In both JSON and OWM the order is visibility followed by evolution.

```text
title Collect a reservation
anchor Reader [0.97, 0.36]
component Collection desk [0.78, 0.46]
component Catalogue [0.22, 0.84]
Reader->Collection desk
Collection desk->Catalogue
```

In JSON use name, components and dependencies as shown in [templates](assets/templates.json). Each component has name, visibility, evolution and an optional boolean anchor. Dependencies are ordered name pairs. Use distinct short names, up to 26 characters, and a title up to 56. The printed key fits 14 entries. Split larger chains by user need and preserve the names of shared dependencies. When nodes overlap, review the positions or divide the map. Do not invent precision to clear a layout warning.

## Challenge the decision

- [Business descriptions](references/business-mapper.md) and [technical systems](references/technical-mapper.md) suggest components and relationships.
- [Competitive analysis](references/competitive-mapper.md) and [data](references/data-mapper.md) suggest evidence to test the placements.
- [Strategic patterns](references/strategic-patterns.md) outline possible actions. The scoring examples in these notes are heuristics and pseudocode.

Review one uncertain placement at a time. Describe the cheapest experiment that could change the decision. Record the owner, expected benefit, switching cost and evidence date. When proposing movement, render a second map with the same names and compare the two. Inspect the arrows and labels at delivery size. Share the editable source alongside the visual.
