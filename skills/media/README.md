# Module: media

| Skill | Use it to | Needs |
|---|---|---|
| `ffmpeg-processing` | Inspect, convert, resize, cut, join and check video and audio, with notes on what goes wrong quietly and on hardware encoders | `ffmpeg`, `ffprobe` |
| `manim` | Make a precise explanatory animation with Manim Community, with a worked scene | `manim`, `ffmpeg`, `ffprobe` |
| `supersplat` | Convert, crop and compress Gaussian splats, and check a scene in the SuperSplat editor | `splat-transform`; a SuperSplat editor for the review step |
| `terracraft` | Build a Minecraft world from OpenStreetMap data for a bounded area, with optional elevation | `stratum-terrain` ([commands/local-jobs](../../commands/local-jobs/README.md)), `arnis`, `curl`; map and elevation hosts when online |
| `isaac-sim` | Inspect recorded physics motion, compare repeated runs and bake validated motion into Blender | `python3`; Blender for the import step |

`isaac-sim` checks motion files that a simulator has already written. It does not include or start a simulator, and running one needs its vendor's licence.

`ffmpeg-processing` was written for this repository in December 2026. The commands in its main file and in `recipes/gotchas.md` were run on synthetic input with FFmpeg 9.0.2 and each output was checked for content. `recipes/gpu-encoding.md` was not run, for want of a device. Recipes for subtitles, text overlays, slideshows, thumbnails, audio mixing, joining mixed clips and vertical reframing are not published: the drafts followed the order and examples of a public cheatsheet that has no licence, and they will be written again by someone who has not read it.

`supersplat` documents internal editor events of SuperSplat 3.6.0 as observed; they are not a published interface and change between versions. `manim` and `supersplat` no longer direct the reader to skills and browser tools that are not published here.

**Licence.** `AGPL-3.0-only`, as the repository; `isaac-sim` carries the licence text in its directory.
