---
name: video-production
description: Plan, assemble and verify local video with frame-accurate edits, guide validation, seam checks, scoped retakes and hash-backed evidence.
---

# Produce a local edit

`stratum-video` checks the plans, clips and joins of an edit, assembles frame-exact cuts with FFmpeg, and writes a receipt with a SHA-256 for every file it read. It generates no picture, holds no credentials and makes no network request. It starts the `ffmpeg` and `ffprobe` on `PATH` only inside a sandbox, where each call can read the files named for it and write into its one new directory and nothing else; that needs Linux 6.12 or newer, and on a system without it the four tools that use FFmpeg (`guide-check`, `review-cut`, `stitch`, `seam-qa`) stop with a message while the other six work as usual. A new render or generated clip comes from a separate tool that the member has approved; this workflow starts when its file is on disk.

Use a fresh writable production directory with trusted media and plans. Each clip must be one Matroska, WebM, MP4 or QuickTime file; a playlist, a concat list or an image sequence is refused. Pass `--root DIR` explicitly and keep inputs read-only. Record source hashes, delivery dimensions, the frame rate as a fraction (`25`, `30000/1001`) and the total frame count before the first cut. Keep review files in their own directory, outside what is handed over. Every output must be new: a tool refuses to replace a file or directory, and the one file that grows is the ledger `generation-cache store` appends to. A path that leaves the production directory, as an absolute path, through `..` or through a symbolic link, is refused.

## Try it on synthetic clips

```sh
sh "$SKILL/examples/walkthrough.sh" /path/to/new-production   # SKILL is this skill's installed directory
```

[The script](examples/walkthrough.sh) draws colour bars with FFmpeg, runs the commands of the four sections below in order in a new directory, and stops at the first failure. It gives real values where this page writes `HEX` and `NAME`, and it does not run `render-cache`, which needs a renderer's frames. Read it beside this page: it shows each plan file with real digests. It needs `sha256sum` as well as the three commands. `stratum-video --help` lists the tools, and [references/formats.md](references/formats.md) has every file format.

## 1. Check the plans before anything is rendered

```sh
stratum-video scene-exchange validate plans/scene.json
stratum-video prompt-lint --root . --film plans/film.json \
  --annotations plans/annotations.json --out review/prompt-lint.json
```

`scene-exchange validate` checks a scene description ([example](examples/scene.json)): unique ids, a parent tree without cycles, a camera for every view, a digest for every asset. It takes the path as given, not under `--root`. `prompt-lint` reads a film plan ([example](examples/film.json)) and, with [annotations](examples/annotations.json), compares each prompt with the cast's look card, flags an emotion that jumps three levels between appearances, and refuses a `continuous` transition across a change of scene or location. It exits 1 on an error finding. Without annotations those four rules are listed under `skipped_rules`, not passed.

```sh
stratum-video window-plan --root . plan --profile generic \
  --window-modulus 8 --window-offset 1 --history-modulus 8 --history-offset 1 \
  --frames 85 --max-window 49 --history 9 --seed 7 \
  --input-sha256 HEX --prompt-sha256 HEX --settings-sha256 HEX \
  --model models/weights.bin=HEX --out plans/windows.json
stratum-video window-plan --root . diff plans/windows.json plans/windows-reroll.json \
  --out plans/windows-diff.json
```

`window-plan plan` splits a delivery into generation windows whose lengths lie on your model's grid (here 8n+1) and gives each a seed and a key chained to the one before. Keep the keys with the clips. After a change (`--reroll 1=99` on the second plan), `diff` names the windows and frame intervals that are no longer valid and leaves the earlier ones alone. Take the grid from your model's documentation; the presets `ltx` and `h3` were not checked against any model.

```sh
stratum-video generation-cache --root . lookup --provider local --model NAME \
  --params plans/request.json --input clips/a.mkv --text "window 1"
stratum-video generation-cache --root . store --provider local --model NAME \
  --params plans/request.json --input clips/a.mkv --text "window 1" --output clips/b.mkv
```

Reuse a generated file only on a hit: `lookup` exits 1 with `miss` until `store` has kept the file under the hash of the whole request. Put everything that can change the output into the request, the seed included.

## 2. Import footage and check a guide

Import approved footage or artwork into the production directory and record each file's digest. Label generated material and keep the record of what made it. The sibling [FFmpeg skill](../ffmpeg-processing/SKILL.md) covers inspecting and converting a file. Clips for `stitch` and `seam-qa` must be upright with square pixels and carry colour tags, or the plan must declare their matrix and range; nothing is decoded on a guess.

```sh
stratum-video guide-check --root . clips/guide.mkv 45 89 25 review/guide.json
```

A guide padded to a model's length must hold its last delivery frame. The arguments are the video, the delivery frame count, the padded count, the rate and a new receipt. The check decodes every frame and fails if the count or rate differs or if any padding frame is another picture. It does not compare the guide with its source. Look at the first, last and every join frame yourself.

## 3. Cut, join, measure, retake

```sh
stratum-video review-cut --root . plans/review-cut.json review/cut
stratum-video stitch --root . assemble plans/stitch.json cut
stratum-video seam-qa --root . plans/seams.json review/seams.json
```

`review-cut` builds a silent diagnostic cut on a fixed clock. Each clip names a producer record, a JSON file that holds the clip's path and digest; the result says `production_accepted: false`. `stitch assemble` joins segments with a linear blend over each declared overlap in one H.264 encode tagged BT.709, and writes `stitched.mp4` and `complete.json`. It deletes its output if the decoded frame count, rate, size or colour tags are not what the plan implies. `seam-qa` then measures every join named in its configuration: a jump in frame difference, steps in saturation, lightness and contrast, a detail ratio, the audio level step and click, and how closely carried overlap frames match the clip before. It exits 0 on PASS, 1 on FAIL and 2 when a join could not be measured. The thresholds in the walkthrough are another project's defaults, named in the receipt; they are not calibrated for your footage, and a PASS on a still picture rests on absolute floors.

```sh
stratum-video stitch plan-retake 85 30..40
stratum-video stitch --root . retake plans/retake.json cut-r2
stratum-video seam-qa --root . plans/seams-r2.json review/seams-r2.json
```

For a failed join or a changed shot, `plan-retake` prints the frame range a new clip must cover: the retake plus at least four frames either side. `stitch retake` splices that clip into the cut with an explicit scope, copies the approved audio packet for packet (a re-encoded track is refused), and deletes its output if any frame outside the scope falls under 35 dB against the original. Measure both new joins again. Keep the parent cut and its receipt.

If a renderer of your own keeps a directory of frames with a receipt, `stratum-video render-cache --root . --allow 30..40 PARENT REVISION PATCH WORLD NEW_DIR` builds the next complete cache from a parent and a patch and refuses a change outside the allowed frames. [The reference](references/formats.md) gives the two files it needs. Nothing in this module renders frames.

## 4. Sign off

```sh
stratum-video contract-check plans/ledger.json .
ffprobe -v error -show_streams -show_format -of json cut-r2/stitched.mp4
```

`contract-check` reads a ledger of requirements, tasks and gates. A `PASS` must name a file inside the package root with a matching digest, and a viewing that has not happened is `NOT_RUN`. The report says `valid` when every claim is backed and `passed` only when nothing is failed, blocked or not run; `--require-pass` makes that the exit status. It checks that evidence exists and matches. It does not run a gate again.

Compare the probe's decoded frames, duration, audio layout and resolution with the brief. Then watch the cut at playback speed for motion, colour, dialogue sync and captions: every receipt here says `acceptance: editorial`, and no command can give that approval. Report each check that was not run. Preserve the original assets, the plans and a versioned cut for future changes.
