---
name: anatomy
description: "Create an interactive technical figure of a mechanism as SVG and HTML: an isometric illustration built from depth-sorted solid parts, with cutaway and exploded views, a readout driven by the same model as the motion, optional WebGL shaders and parts that turn in 3D. Use when someone wants an explanatory illustration of how a machine, a component or an algorithm works, for documentation or an article. Builds with Node alone; the rendered checks need a Chrome or Chromium and are skipped, and said to be, without one. Not for flowcharts or sequence diagrams, a lesson in steps, or a chart of data."
license: "AGPL-3.0-only for SKILL.md, NOTICE and .gitattributes; everything else (the kit, the examples with gallery.tsx and gallery.html, the scripts and the references) is MIT (see NOTICE and LICENSE)"
---

# Anatomy

Choose a physical mechanism that explains one idea, and draw it as a small machine: a base, structure, a mechanism, controls and one lit subject. The visible state, the caption and the numeric readout all come from one model. Start with a static SVG and add interaction only where it helps the reader.

This skill carries the Anatomy kit, an open-source project ([notice](NOTICE), [licence](LICENSE)): a geometry library, six example figures, checking scripts and the project's own guide and references, as that project published them at one commit. This page is the Stratum entry to them. It was written for Stratum and says what runs where.

## What you need

| You have | You can do |
|---|---|
| Node 22 or newer | Build figures, and run the geometry checks: the audit, the fidelity check and the timing benchmark |
| Also a Chrome or Chromium that starts headless | The rendered checks: screenshots at desktop and phone width, key presses and hover, line ends, contact sheets across a turn, depth order against a z-buffer, pops and frame timing |
| Also React, React DOM and esbuild in a project | The two React examples |

The skill's scripts fetch nothing when a figure is built or checked. A built page is one HTML file with its script and styles inline; it loads nothing from a network. The browser is another party's program: a branded Chrome may make connections of its own when it starts.

## Work in a copy

The skill store is read-only and the builders write beside their sources. Set `K` to the directory that holds this file, then:

```sh
work=$(mktemp -d)
cp -R "$K/." "$work/"
chmod -R u+w "$work"
cd "$work"
node examples/dial-indicator/build.mjs
node examples/dial-indicator/build.mjs --light
```

Each prints `wrote dial-indicator.html` or `wrote dial-indicator-light.html` and leaves the page in `examples/dial-indicator/`. A kit page takes its theme when it is built, so the light page is a second build.

For your own figure, add a directory under `examples/` in the copy with a `build.mjs` modelled on the closest example, so that its imports of `../../kit/` and `../../scripts/` resolve.

| Example | What it shows | Build |
|---|---|---|
| `dial-indicator` | The smallest whole figure: a dial gauge on a stand | Under a second |
| `ripple-tank` | Two WebGL layers registered to the drawing's planes, over a pure optics model | About a second |
| `raptor-engine` | Dense pipework, an exploded view, a WebGL plume, and the audit | Two to three minutes: it settles the depth order of 478 items |
| `turning-dial` | The optional 3D mode: 88 parts that turn, with `stress.mjs`, a 380-part scene for timing | A few seconds |
| `test-rig`, `spot-plate` | React components, built as below | |

The times are from one machine and are a guide to what to run in the background.

## Read before modelling

- [The project's guide](references/upstream-skill.md): the method, the order of work and the craft rules in short. It is that project's `SKILL.md`, unchanged, so its paths are relative to the skill root, not to `references/`.
- [Craft](references/craft.md), then the [kit API](references/kit.md). [Motion](references/motion.md), [WebGL](references/webgl.md) and [turning groups](references/3d.md) as the figure needs them, and the [worked example](references/walkthrough.md).
- [Verification](references/verify.md): every option of the checking scripts, and how to read each line of the audit.

These files are the project's and are not edited here. Read them with five things in mind.

- They tell you to capture and look at every figure. Without a browser you cannot, and the next two sections say what to do then.
- They name built pages (`page.html`, `turning-dial-verify-light.html`). No built page is carried: build it first.
- The guide lists seven examples. Six are here. `examples/desk-computer/` is not carried, and the [notice](NOTICE) says why. `references/craft.md` also names it, at line 23 and at line 317, where it is the model for a screen drawn on a face: there is no such file to open.
- The references hold a few slips against the code at this commit, an attribute and an option that do not exist among them. The [notice](NOTICE) lists those found, under "Not checked"; the code is the authority.
- The guide's sizes and time estimates (Figure, Hero, Epic) are its author's experience with that project's assistant. Give the member your own estimate, and agree the size before a long build.

## Check the geometry (Node only)

```sh
node examples/turning-dial/build.mjs
node scripts/turn-check.mjs examples/turning-dial/build.mjs --fidelity
node scripts/turn-bench.mjs examples/turning-dial/build.mjs
node examples/turning-dial/build.mjs --audit --quick
node examples/raptor-engine/build.mjs --audit
```

- **Fidelity** compares each turning part with the kit's own drawing of it at twelve angles. It first draws one prism 2° off and expects that to fail: the line `control (… drawn 2° off): fails as it should` must be there, and the run ends `fidelity passed`.
- **The benchmark** prints Node CPU time per kind of part. It measures the machine it runs on.
- **The audit** proves from recorded shapes that nothing passes through anything, that every end sits on a mount and that every overlap is drawn in depth order. A figure with pipes, cables or round parts ends its build with it. `--quick` on the turning dial took three minutes here and prints `turn audit quick: no problems in what ran`; it undersamples, and only a full run, much longer, ends `turn audit passed`. The engine's audit took ten minutes here, beside other work; it ends `audit passed` or `audit failed: n problems`, and exits non-zero on a failure. Run an audit in the background and read the result when it ends.

The audit sees shapes, not lines or pixels. A seam that stops in the middle of a face, a staircase of tones and a clipped card all pass it.

## Rendered checks (only with a browser)

The scripts start their own browser. They look for `CHROME_PATH`, then for `google-chrome`, `google-chrome-stable`, `chromium` and `chromium-browser` in `/usr/bin`, then at fixed macOS paths and, in two of the three that start a browser, one Windows path. They start it with `--headless=new`; `--remote-debugging-port=0`, a debugging port the browser picks, on the loopback address, which is Chrome's default; `--user-data-dir` set to a new directory under the temporary directory, so no profile of the member's is used; `--allow-file-access-from-files`; and `--enable-unsafe-swiftshader` with `--ignore-gpu-blocklist`, so that WebGL runs without a GPU. They pass no `--no-sandbox`. Find out first whether one starts:

```sh
mkdir -p shots
node scripts/capture.mjs examples/dial-indicator/dial-indicator.html --out shots/desk.png
```

If that prints `No Chrome found. Set CHROME_PATH to a Chrome or Chromium binary.` or `Chrome did not start`, there is no browser these scripts can use: go to the next section. Otherwise it prints `saved`, the clip, the readout and `console: clean`, and the rest applies.

```sh
node scripts/capture.mjs examples/dial-indicator/dial-indicator.html --out shots/phone.png --width 390 --reduced
node scripts/capture.mjs examples/dial-indicator/dial-indicator-light.html --out shots/keys.png --key End
node scripts/lines.mjs examples/dial-indicator/dial-indicator.html --out shots/lines.png
node scripts/lines.mjs examples/dial-indicator/dial-indicator-light.html --out shots/lines-light.png --reduced
node scripts/drive.mjs examples/turning-dial/turning-dial.html '[["turn",37],["shot","shots/a.png"],["orbit","shots/orbit.png",0,345,15]]'
```

On the dial indicator the phone shot must not scroll sideways (`scrolls sideways: no`), the End key selects block 3 and the readout says `block 3 · reads 10.0 px`, and the line check prints `line ends: 0 of 367 ends on 23 lines float`. Open every PNG and look at it: the numbers do not show a clipped label or a part drawn over the thing in front of it.

For a figure that turns, build a `--verify` page as well and run the four browser modes of `turn-check.mjs`. Three of them plant a fault first and expect it to be caught; `--perf` only measures:

```sh
node examples/turning-dial/build.mjs --light --verify
node scripts/turn-check.mjs examples/turning-dial/turning-dial-verify-light.html --order --step 15
node scripts/turn-check.mjs examples/turning-dial/turning-dial.html --lines
node scripts/turn-check.mjs examples/turning-dial/turning-dial.html --pops --no-webgl --step 30 --out shots/pops
node scripts/turn-check.mjs examples/turning-dial/turning-dial.html --perf --width 1440
```

Each ends `turn check passed` or `turn check failed: n`. The steps above are coarse so that the commands finish in minutes: here, with software rendering, about a quarter of a minute for `--order` and `--lines`, two minutes for `--perf` and nine for `--pops`, which walks a whole turn in steps of 0.1° whatever `--step` says. [Verification](references/verify.md) gives the steps a finished figure needs. `--perf` times the browser it runs in: with software rendering, or on a busy machine, its frame times say nothing about a reader's.

Things to know about these scripts as carried:

- **Give them local files, and only pages you built.** `capture.mjs`, `drive.mjs`, `lines.mjs` (which hands its page to `drive.mjs`) and `turn-check.mjs` also accept an `http` address and would load it. Nothing here needs that. Do not point them at a site unless the member asked for that page and the workspace may reach it. Because of `--allow-file-access-from-files`, script in a local page they open can read other local files the member can read: open with them only pages a builder you have read has written.
- **`drive.mjs` does not fail on everything.** A timed-out `until` prints `until: timed out waiting for …` and an unknown action prints `unknown action …`, and the run still exits 0; that was run here. Read in the code and not run: `turn` and `orbit` on a page with no turn controller do nothing and say nothing, and an `eval` whose script throws prints `eval: undefined`. Read its output; do not rely on the exit status.
- **A page that is not there is not reported as such.** `turn-check.mjs` given a missing file fails with an `Uncaught` error from inside the page, not with "no such file"; that was run here. Read in the code and not run: `capture.mjs` and `drive.mjs` do not look at the result of the navigation, so given a missing file they would capture whatever the browser shows instead. Check the path first.
- **With no browser, `turn-check.mjs` says something else.** It does not print `No Chrome found`: it stops with `TypeError [ERR_INVALID_ARG_TYPE]` and exits 1, leaving an empty `turn-check-…` directory under the temporary directory. In all three scripts a browser that fails to start leaves its temporary profile directory behind; remove those you made.
- **The browser's sandbox.** The scripts pass no `--no-sandbox`. In a container that gives the browser no usable sandbox, Chrome stops with `No usable sandbox!`, the script says only `Chrome did not start`, and the scripts cannot run as shipped. Treat that as having no browser: follow the next section and report the rendered checks as not run, with that reason.
- **Preloaded and evaluated script.** `--preload file.js` and the `eval` and `until` actions run script in the page under test. Use them on pages you built.

## Without a browser

Build the page, run the Node checks above, and stop there. Then say plainly, in the hand-over, that nobody has seen the figure rendered, and list what was not checked:

- how it looks at desktop and at phone width, and whether the card clips or scrolls sideways;
- line ends, in both themes and in every resting pose;
- pointer, keyboard and reduced-motion behaviour, and the readout after each;
- motion, pops and the shader layers, with and without WebGL;
- for a turning figure: drawn order against the z-buffer, pops across a turn, and frame timing.

Do not write that a check passed because the script that would run it could not start. If the workspace has some other tool that opens a local file in a browser and returns a picture, use it to look at the page and say that you did; the line-end, order and pop checks are done by these scripts and still count as not run.

## The React examples

`examples/test-rig/` and `examples/spot-plate/` are components, and [the React notes](references/react.md) explain their split between server and client code. `examples/gallery.tsx` mounts both on one page, each plate in its own theme. It needs React, React DOM and esbuild, which this skill does not carry. In a project that has them, bundle from there. In the working copy, and only if the workspace may reach an npm registry:

```sh
npm install --no-save --ignore-scripts react react-dom esbuild
node_modules/.bin/esbuild examples/gallery.tsx --bundle --jsx=automatic --minify --outdir=dist
cp examples/gallery.html dist/
```

That writes `dist/gallery.js`, `dist/gallery.css` and `dist/gallery.html`. With a browser, `node scripts/capture.mjs dist/gallery.html --select "#rig .iso-plate" --out shots/rig.png` shows the light test rig and `--select "#plate .iso-plate"` the dark spot plate. The readout the script prints is the first figure's on the page, whichever plate is selected. The wrapper around each plate needs the class `iso`: without it the kit's tokens are missing and SVG fills turn black.

The install is the one step in this skill that uses a network, and the packages it fetches are not reviewed here. Skip it when the member has not asked for React.

## What a builder is

A `build.mjs` is a program. It runs with the member's permissions, and the page it writes runs script in whoever opens it. Read a builder or a page from anyone else before running or opening it. The carried builders import only files of this skill and `node:fs`, `node:path` and `node:url`, and write only beside themselves.

## Hand over

Give the page's path and size, the theme or themes built, which checks ran with their last lines, which did not and why, whether a browser was present, and what the figure simplifies about the real thing. For the engine example, or any figure of a real product, say that its numbers are the example's and were not checked against a source.
