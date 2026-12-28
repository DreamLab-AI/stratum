---
name: codebase-video
description: Create and verify a narrated codebase walkthrough with source evidence, reviewed audio, captions, diagrams and approved local recordings.
---

# Explain a repository on video

Start with one task the audience wants to complete. Reproduce it at the checked-out revision. Keep the editable project separate from the repository and from the delivery directory. Note the commit and whether the checkout has local changes. Cite concrete files in each scene's `evidence` list, relative to `repo_root`. Separate observed behaviour from planned work.

Five tools of `stratum-video` do the work: `explainer-narrate`, `programme-mix`, `explainer-captions`, `explainer-compose` and `render-gate`. They synthesise no speech, generate no picture, hold no credentials and make no network request. `ffmpeg`, `ffprobe` and `tesseract` are started only inside a sandbox, where each call can read the files named for it and write into one new directory; that needs Linux 6.12 or newer. The recording script, the assembly of takes and the captions need no other program. For shot-level work on footage (frame checks, stitching, seam measurements, retakes) use the sibling [video-production skill](../video-production/SKILL.md).

## Try a two-scene edit

In a fresh production directory copy [example.json](example.json) to `plan.json`. Keep the plan, reviewed local media and outputs under this directory. Run the commands there with `STRATUM_VIDEO_ROOT` unset: every path is relative to the working directory, and one that leaves it, as an absolute path, through `..` or through a symbolic link, is refused. The one exception is `repo_root`, which may name a git checkout elsewhere; evidence is then relative to it and may not be inside `.git`.

```sh
mkdir takes
stratum-video explainer-narrate --plan plan.json > script.json
```

Read `sentences` in order. Record each `spoken` line and save it under `takes/` with its exact `file` name, which is the SHA-256 of the spoken text. Use mono 16-bit PCM WAV at one common sample rate between 8 and 96 kHz. Listen to each take. Identical spoken text shares one file. A wording change needs a new take. Captions use the written text.

The takes are recordings you have made or approved; nothing here makes them for you. When audio is unavailable, use `stratum-video explainer-compose compose plan.json --preview --output preview` and label the result a silent draft.

```sh
stratum-video explainer-narrate --plan plan.json --takes takes --output edit
stratum-video programme-mix --plan edit/plan.json --timing edit/timing.json --output edit/mix.wav
stratum-video explainer-captions --plan edit/plan.json --timing edit/timing.json --vtt edit/en.vtt --srt edit/en.srt
stratum-video explainer-compose validate edit/plan.json --timing edit/timing.json --mix edit/mix.wav
stratum-video explainer-compose compose edit/plan.json --timing edit/timing.json --mix edit/mix.wav --captions-vtt edit/en.vtt --captions-srt edit/en.srt --profile web --output delivery
stratum-video render-gate delivery/explainer.mp4 --plan delivery/plan.json --out review --require-ocr
```

Every output must be new: a tool refuses to replace a file or directory, so a second run needs new names or a cleared directory. `explainer-narrate` joins the takes of each scene and sizes the scene to its speech. `programme-mix` writes one stereo mix at -16 LUFS and a receipt beside it. `explainer-compose` draws the scenes, encodes under the size budget of the profile and writes the video, poster, captions, transcript, chapters, delivered plan and a receipt into `delivery/`.

## Adapt the sequence

Replace the example with a specific question, a demonstration and a result. Set `repo_root` to the source checkout. The compositor does not run git: add `--source-commit HEX` to the `compose` line with the full commit id, and `--source-dirty` when the checkout has local changes; the receipt records both as stated by you. Text is drawn in the plan's `font_file`, or in the first DejaVu Sans, Liberation Sans, Noto Sans or FreeSans found on the system, and the receipt names the file and its digest. With no usable font the tool stops: when none is found, or when the one named does not read as a font or FFmpeg cannot draw with it, set `font_file` to a TrueType or OpenType file in the production.

Group diagram nodes into a short causal sequence. For screen evidence use an image scene with a PNG or JPEG `asset`, or a video scene with one Matroska, WebM, MP4 or QuickTime file. Remove account data before import. An existing journey needs its matching `journey-events/1` file and one beat per mark. Review the full viewport before zooming to a control. Check that the callout leaves the control visible. Request fresh footage when a hold is too short. Live browser recording is outside this workflow. Each tool prints its options for `--help`.

Review `review/contact-sheet.png` and `review/render-gate.json` privately. The review directory must be new and outside the delivery. `render-gate` exits 0 when no check failed, 1 when one did and 2 when it could not run. Its text checks need a `tesseract` program with English data on `PATH`; a wrapper script of that name is not started. Where the program and its data are installed apart, as on a Nix layout, put the real program's directory on `PATH` and set `TESSDATA_PREFIX` to the directory that holds `eng.traineddata`. Without it they are `NOT_RUN`, and with `--require-ocr` they fail. Supply `--deny FILE` for project-specific terms, one per line. A skipped check gives no assurance. Watch the full cut, listen on headphones, compare the captions and chapters with the source and check the result at the target display size. Hand over `delivery/explainer.mp4` with the poster, transcript, captions and receipt only after approval. Keep the editable project and review files private unless requested.
