# stratum-video

One command for the [`video-production` skill](../../skills/media/video-production/SKILL.md): ten tools that check the plans, clips and joins of a local video edit, assemble frame-exact cuts, and record what was checked with a hash for every file. Nothing here generates or renders a picture. The tools read and write local files under one directory, start no program except `ffmpeg` and `ffprobe`, and make no network request: every path that reaches FFmpeg is an absolute path inside that directory, and every input is restricted to local files (`-protocol_whitelist file`) in a single-file container (`-format_whitelist`, below).

```sh
cargo test --locked
cargo install --locked --path . --root "$HOME/.local"
stratum-video --help
```

Put the install directory's `bin` folder on PATH. Four tools need `ffmpeg` and `ffprobe` on PATH, with `libx264` for the two that encode: `guide-check`, `review-cut`, `stitch` (for `assemble` and `retake`) and `seam-qa`. `stitch plan-retake` and the other six tools need only the executable. Use trusted plans and media: a plan names the files to read, and the codecs are whatever your FFmpeg build decodes. `stratum-video TOOL --help` prints each tool's usage and exits 0.

## The tools

`stratum-video TOOL [ARGUMENTS]`. Each tool keeps its own exit statuses.

| Tool | Does | Exit status |
|---|---|---|
| `scene-exchange validate SCENE`, `compile SCENE OBSERVATION OUTPUT` | Checks a scene description (`video-scene/1`): unique ids, a parent tree without cycles, cameras for views, hashed assets. `compile` joins it to an observation of what each view shows and writes prompt data (`prompt-exchange/2`) | 0, or 1 with the reason |
| `prompt-lint [--film PLAN] [--performance PLAN [--scene SCENE_PLAN]] [--config F] [--annotations F] [--out NEW]` | Fourteen static rules over a film plan and a performance plan: references that are unused, duplicated, undeclared, missing or changed; a start image nothing uses; takes over the length cap; and, with annotations, look text against the cast card, emotion jumps, and a continuous transition across a change of scene or location | 0 no error finding, 1 an error finding, 2 bad input |
| `window-plan plan ...`, `diff OLD NEW` | Tiles a delivery of F frames into generation windows on a length grid, with one seed and one chained key per window. `diff` reports which windows and frames a change invalidates | 0, or 1 |
| `generation-cache key\|lookup\|store ...` | Keeps a generated file under the SHA-256 of the request that made it, and `store` appends one line to `generation-receipt.jsonl` | 0 a hit or done, 1 a miss, 2 an error |
| `guide-check VIDEO DELIVERY MODEL RATE NEW_RECEIPT` | Decodes a guide video: exactly MODEL frames at RATE, upright with square pixels, and every frame after frame DELIVERY−1 identical to it | 0, or 1 |
| `review-cut PLAN NEW_DIR` | Builds a silent diagnostic cut (`review-cut/2`) on a fixed clock from clips that each carry a record binding their file and hash; checks the frame count, rate and canvas of the result | 0, or 1 |
| `stitch assemble PLAN NEW_DIR`, `retake PLAN NEW_DIR`, `plan-retake FRAMES A..B` | Joins clips frame for frame with a linear blend over each declared overlap, in one BT.709 H.264 encode; copies the approved audio packet for packet; a retake splices a new clip into a cut and checks the frames outside it against the original. Any failed gate deletes the output | 0, or 1 |
| `seam-qa CONFIG RECEIPT` | Measures each join of a cut: a jump in frame difference, steps in saturation, lightness and contrast, a detail ratio, an audio level step and click, and the fidelity of carried overlap frames | 0 PASS, 1 FAIL, 2 BLOCKED or NOT_RUN, 3 an error |
| `render-cache --allow A..B ... PARENT REVISION PATCH WORLD NEW_DIR` | Assembles a complete directory of rendered frames after a revision that may change only the allowed frames, checking every PNG against the hash its receipt recorded | 0, or 1 |
| `contract-check [--require-pass] MANIFEST PACKAGE_ROOT` | Checks a ledger of requirements, tasks and gates: every `PASS` names a file inside the root whose SHA-256 matches | 0, 1 invalid, 2 valid but not passed with `--require-pass` |

**The production root.** All tools except `scene-exchange` and `contract-check` resolve paths against one directory: `--root DIR`, else `$STRATUM_VIDEO_ROOT`, else the working directory. That holds for the paths on the command line and for every path in a plan, inputs and outputs alike. A path that leaves the root is refused: an absolute path outside it, one with `..`, and one that passes through a symbolic link whose target is outside it. A link that stays inside the root is followed. A name shaped like a URL or beginning with a dash is a file name and nothing else. Receipts record root-relative paths only, so a production can be moved. `scene-exchange` takes paths as given, and `contract-check` takes the package root as its second argument and reads evidence inside it only.

**One file per clip.** A clip, guide, cut or audio source must be one Matroska or WebM file, or one file of the MP4 and QuickTime family (`.mp4`, `.mov`, `.m4a`, `.3gp`); the container is recognised by content, not by extension. A playlist (HLS, DASH), a concat list, an image sequence and every other container is refused, because FFmpeg would then read the files it names, which no receipt hashed and which may lie anywhere. The rule is applied twice: every `ffmpeg` and `ffprobe` call that reads a production file carries `-format_whitelist matroska,webm,mov,mp4,m4a,3gp,3g2,mj2`, and the tool checks the container name `ffprobe` reports before FFmpeg reads the file again. A QuickTime file that refers to its media in another file is not followed: FFmpeg's `enable_drefs` is off by default and never set here. Convert anything else first; the sibling FFmpeg skill shows how. This was checked with FFmpeg 9.0.2 and [NOTICE](NOTICE) says how far.

**New outputs only.** `--out` files, receipts and output directories must not exist; that is checked before any work is done, and the file is then created so that it cannot replace one that appeared meanwhile. There is one exception by design: `generation-cache store` appends a line to its ledger (`generation-receipt.jsonl`, or `--receipt FILE`), and refuses a file that exists and is not such a ledger. It never replaces a cached file. `generation-cache` is the published crate's command, and before it runs, for `key`, `lookup` and `store` alike, `stratum-video` resolves the paths it is given and its ledger as above and refuses a cache (`cache/generation/` in the root) that holds a symbolic link at any level, whether the link points out of the root or not. `seam-qa` creates the directory of its receipt if it is missing; the other tools want the parent to exist.

**Limits of those two rules.** A path is checked and then opened by name, by this program or by FFmpeg. Something that swaps a file or a link in between is not caught, so use a directory that nothing else writes to while a tool runs. `stitch` hashes its sources again after the encode and refuses if one changed. A tool that fails after it has created its output directory removes it (`stitch`) or leaves what it wrote there for inspection, without a `complete.json` (`review-cut`, `render-cache`).

**Memory.** Files are hashed in blocks. `seam-qa` decodes the whole first audio stream of the cut to mono samples in memory, which peaks near 1 GB for an hour at 48 kHz, and keeps one small set of statistics for every frame. Bounding that would mean a different design, so it is stated, not fixed. The other tools take pictures from FFmpeg a frame at a time.

**A verdict is a measurement.** Every receipt says `provisional: true`, `acceptance_backing: false` and `acceptance: "editorial"`. A threshold file that claims to be calibrated (`calibrated: true`, or a `calibration` field) is refused. A `PASS` from `seam-qa` on a static shot rests on absolute floors, because a still picture has no local motion to compare a jump with.

## File formats

The skill carries the reference, so that it is in the store beside the instructions: [formats.md](../../skills/media/video-production/references/formats.md) describes every plan, configuration and receipt the ten tools read, which of them no published tool writes, and the limits of each check.

## Tests

```sh
cargo test --locked                        # what needs no external tool
cargo test --locked -- --include-ignored   # everything; needs ffmpeg, ffprobe, sh, sha256sum and mkfifo on PATH
```

Of 161 tests, 31 drive FFmpeg and are marked ignored, so a run without it says so instead of failing or passing silently. CI runs the first form. One of the 31 gives every tool that takes media a path shaped like a URL and a path beginning with a dash, with a listening socket to show that no request is sent. Another gives them playlists, concat lists and a QuickTime reference movie that name a FIFO, inside the root and outside it, and fails if anything opens the FIFO (it needs `mkfifo` and Linux). Another runs the skill's [walkthrough](../../skills/media/video-production/examples/walkthrough.sh) from start to finish and then checks two failures it does not show. Every clip in the tests is drawn by FFmpeg's own test sources; the only fixture file is a table of retake geometry cases. Both forms passed on 28 December 2026 with FFmpeg 9.0.2. Set `STRATUM_STORE` to a built skill store to test against the installed skill instead of this repository's.

## What is not here

The source this came from holds eleven more programs, and none of them is published: the tools of the `codebase-video` skill (a narrated walkthrough compositor with captions, a programme mix and an OCR gate), which waits with that skill; a dialogue importer that needs a third-party lip-sync program; a prompt compiler for performance plans; and four artwork and mask tools that need ImageMagick. `prompt-lint` still reads a performance plan, as a documented file. The renderers, model applications and node graphs that produced the plans and receipts these tools read belong to one project's own applications and stay with it.

## Licence and origin

The code is AGPL-3.0-only ([LICENSE](LICENSE)). The seam measurements, four lint rules and the emotion table are adapted from Kinoloom, which is MIT ([LICENSE-MIT](LICENSE-MIT)); [NOTICE](NOTICE) names the commit, lists what follows it, and says where Kinoloom states the two frame grids that `window-plan` has as presets. Source only: the package is not published to crates.io.
