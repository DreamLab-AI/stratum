---
name: manim
description: >-
  Creates precise explanatory animations with Manim Community: algorithms, graph
  traversal, queues, state transitions, equations and changing data. Use when
  motion teaches a mechanism, when asked for Manim, or when an explanation needs
  a reproducible Python animation clip. Exports video, section clips and static
  frames. Not for static architecture diagrams, browser interaction, cinematic
  3D or full narrated films.
---

# Manim explanatory animation

Make one mechanism understandable through ordered, precisely specified changes.
Use **Manim Community**, imported as `manim`; the separate 3b1b/ManimGL project
has different APIs. This skill authors clips and their editable sources.

## Choose the smallest useful delivery

Keep a static diagram when the question is what connects to what. Short, accessible HTML/SVG
reveals and keyboard-stepped diagrams are a diagramming task, not an animation. Select Manim when interpolation, object
identity through transformation, changing quantities or coordinated traces teach
something the static figure cannot explain clearly.

For a codebase, establish the audience, the verified revision and the claims
the clip rests on before animating. A generic teaching example must be labelled
illustrative; never imply it is a measured trace of the target system.

## Load depth when needed

| Task | Read |
|---|---|
| First render, dependency setup, preview and still export | [Rendering](references/rendering.md) |
| Import into a film, microsite or presentation | [Handoffs](references/handoffs.md) |

## Author and review

1. State the audience's question and the one change the viewer should understand.
   Start with an overview, trace one example, then explain the result. More
   detail belongs in another named section or a linked source view.
2. Preserve the evidence, data and semantic IDs separately from presentation.
   When reusing a Mermaid or draw.io diagram, record what was carried over and
   what was not. A structural digest does not contain an animation timeline; author
   the steps explicitly and preserve branches, guards and edge direction.
3. Use explicit positions, stable IDs and a fixed random seed if randomness is
   needed. Use `Text` for ordinary labels; load TeX only for formulas. Apply
   project brand tokens and available licensed fonts consistently.
4. Prefer Cairo for headless 2D rendering. Start with a low-resolution preview;
   render at the destination's exact dimensions and frame rate after review.
   Keep the scene source, configuration, dependencies and render command.
5. For narrated output, measure the speech before finalising animation timings.
   Partition time into deliberate motion and reading holds. Use `next_section`
   for meaningful boundaries; export sections only when the consumer needs them.
6. Inspect every semantic step and play the clip. Check meaning, label legibility,
   connector direction, overlap, temporal order and the final result. Rerender
   after corrections. Rendering success alone does not establish correctness.
7. Deliver the editable source, clip, complete static explanation, and a receipt
   containing versions, renderer, resolution/fps, command, timings and hashes.
   Include a transcript/captions for speech. Preserve source evidence in the
   production project; keep tooling commentary out of audience-facing copy.

The bundled [queue scene](assets/queue_demo.py) is an illustrative smoke fixture,
not a narrated film or an assertion about any repository. Its changing queue
count is the teaching content; adapt the example to verified data for real work.

## Progressive discovery and accessibility

At the reader level: overview → play a mechanism → inspect a named step → open
the explanation/source. Keep the overview useful without playback. Provide
player controls, captions when narrated, and a static alternative with text
describing the change; a final frame alone may omit its causal history.
Do not autoplay on a knowledge page. Honour reduced motion in the embedding
page; an MP4 cannot implement the browser's preference itself. Do not represent
status through colour alone. Core section export creates assets and an index,
not an interactive presentation player.

## Runtime

Run reviewed Python scenes in a workspace that has Manim Community, Cairo, Pango, Noto Sans and FFmpeg. A scene is ordinary Python and runs with the permissions of whoever runs it. Keep unrelated project files, secrets and network access out of the job. Narration and final assembly are separate work.
