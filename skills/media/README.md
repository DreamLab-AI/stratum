# Module: media

| Skill | Use it to | Needs |
|---|---|---|
| `ffmpeg-processing` | Inspect, convert, resize, cut, join and check video and audio, with notes on what goes wrong quietly and on hardware encoders | `ffmpeg`, `ffprobe` |
| `manim` | Make a precise explanatory animation with Manim Community, with a worked scene | `manim`, `ffmpeg`, `ffprobe` |
| `supersplat` | Convert, crop and compress Gaussian splats, and check a scene in the SuperSplat editor | `splat-transform`; a SuperSplat editor for the review step |
| `terracraft` | Build a Minecraft world from OpenStreetMap data for a bounded area, with optional elevation | `stratum-terrain` ([commands/local-jobs](../../commands/local-jobs/README.md)), `arnis`, `curl`; map and elevation hosts when online |
| `video-production` | Check the plans, clips and joins of a local edit, assemble frame-exact cuts and scoped retakes, and keep hash-backed receipts | `stratum-video` ([commands/video](../../commands/video/README.md)), `ffmpeg`, `ffprobe`; Linux 6.12 or newer for the four tools that start them; `sha256sum` for its walkthrough |
| `isaac-sim` | Inspect recorded physics motion, compare repeated runs and bake validated motion into Blender | `python3`; Blender for the import step |

`isaac-sim` checks motion files that a simulator has already written. It does not include or start a simulator, and running one needs its vendor's licence.

`ffmpeg-processing` was written for this repository in December 2026. The commands in its main file and in `recipes/gotchas.md` were run on synthetic input with FFmpeg 9.0.2 and each output was checked for content. `recipes/gpu-encoding.md` was not run, for want of a device. Recipes for subtitles, text overlays, slideshows, thumbnails, audio mixing, joining mixed clips and vertical reframing are not published: the drafts followed the order and examples of a public cheatsheet that has no licence, and they will be written again by someone who has not read it.

`video-production` was published on 28 December 2026 with its command. Its private text named ten separate programs and a second skill, `codebase-video`, which is not published; the text here was written again for the one published program and names nothing else. Every command in its code blocks is run by its `examples/walkthrough.sh`, which a test of the command runs on clips that FFmpeg draws, with FFmpeg 9.0.2. Three of those lines carry placeholders, `window-plan plan` with `HEX` and the two `generation-cache` lines with `NAME`, and the script runs them with real values. The one command it does not run is the `render-cache` line in the text of section 3, which has five placeholder paths; another test of the command (`a_scoped_revision_assembles_a_complete_cache_and_a_wider_one_is_refused` in `commands/video/tests/cli.rs`) runs `render-cache` on frames it writes itself. It generates nothing and renders nothing: `prompt-lint`, `scene-exchange compile` and `render-cache` read files that no published tool writes, and [its reference](video-production/references/formats.md) says which. The seam thresholds in the walkthrough are those of Kinoloom, an MIT project that the command's seam measurements are adapted from; they are not calibrated for anyone else's footage. For converting and inspecting a file it points to `ffmpeg-processing`.

`supersplat` documents internal editor events of SuperSplat 3.6.0 as observed; they are not a published interface and change between versions. `manim` and `supersplat` no longer direct the reader to skills and browser tools that are not published here.

**Licence.** `AGPL-3.0-only`, as the repository; `isaac-sim` carries the licence text in its directory. `video-production` carries Kinoloom's MIT licence as `LICENSE-MIT` with a `NOTICE`, for nine threshold values in its walkthrough.
