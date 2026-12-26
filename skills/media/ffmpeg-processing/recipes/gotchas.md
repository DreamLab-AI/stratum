# Gotchas

Checks worth making before trusting an output. Each one names the symptom first.

## Input vs output seeking

`-ss` before `-i` seeks in the input: fast, and frame-accurate when the video is re-encoded. With `-c copy` the cut can only start on a keyframe, so the clip may begin earlier than asked or open with a frozen picture.

```sh
# Fast and accurate: seek the input, re-encode
ffmpeg -ss 00:01:30 -i in.mp4 -t 20 -c:v libx264 -crf 20 -c:a aac out.mp4
# Fast, keyframe-aligned start: stream copy
ffmpeg -ss 00:01:30 -i in.mp4 -t 20 -c copy -avoid_negative_ts make_zero out.mp4
```

`-ss` after `-i` decodes and discards everything before the point. It is slow on long files and is only needed when a filter must see the earlier frames. `-t` is a duration; `-to` is an end time, measured on the output timeline once the input has been seeked.

## When `-c copy` breaks

Stream copy cannot change anything a filter or encoder would change. Re-encode when:

- the cut must land between keyframes;
- any `-vf`, `-af` or `-filter_complex` touches the stream (FFmpeg refuses the combination);
- the target container does not accept the codec (FFmpeg stops with a message naming it), or accepts it in a form few players read;
- sources being joined differ in codec, resolution, frame rate, sample rate or time base;
- timestamps are broken. Try `-fflags +genpts` first, then re-encode.

## H.265 in MP4 does not play on Apple devices

Apple players expect the `hvc1` sample entry; FFmpeg writes `hev1` by default.

```sh
ffmpeg -i in.mkv -c:v libx265 -crf 24 -tag:v hvc1 -c:a aac out.mp4
# Already encoded: retag without re-encoding
ffmpeg -i in.mp4 -c copy -tag:v hvc1 out.mp4
```

## Players show a green or blank picture

Encoders keep the source pixel format, and many players handle only 8-bit 4:2:0. Add `-pix_fmt yuv420p` (or `format=yuv420p` at the end of the filter chain) for delivery files. With `libx264`, odd dimensions also fail in 4:2:0: scale to even numbers with `scale=trunc(iw/2)*2:trunc(ih/2)*2`.

## `-vsync` has been removed

Older builds deprecated `-vsync`; FFmpeg 9 rejects it as an unrecognised option. Use `-fps_mode` per output stream: `cfr` duplicates or drops frames to hold a constant rate, `vfr` keeps timestamps, `passthrough` changes nothing. When extracting selected frames to images, `-fps_mode vfr` stops FFmpeg padding the gaps with duplicates.

## The `concat` filter needs matching streams

Every segment must have the same resolution and sample aspect ratio, or the filter refuses. Differences in pixel format, frame rate, sample rate and channel layout are converted for you without a message, so the result may not be what you meant. Normalise each input yourself first (`scale`, `setsar=1`, `fps`, `format`, `aresample`, `aformat`) and only then concatenate.

## The `concat` demuxer is stricter still

`-f concat` joins without decoding, so the files must share codec, codec parameters and time base. Paths in the list are relative to the list file; absolute paths need `-safe 0`. If the result stutters at the joins, the sources were not as alike as they looked: use the filter.

## Fit inside a frame without distortion

```sh
-vf "scale=1280:720:force_original_aspect_ratio=decrease,pad=1280:720:(ow-iw)/2:(oh-ih)/2,setsar=1"
```

`decrease` scales to fit inside the box; `pad` fills the remainder. `increase` followed by `crop=1280:720` fills the box and loses the edges instead.

## `-shortest` overshoots

With stream copy or buffered filters the output can run past the shortest input by a fraction of a second. For an exact length give `-t` explicitly, or trim inside the filter graph.

## Overwriting

`-y` overwrites without asking and `-n` never overwrites. In a batch, prefer `-n` and a fresh output directory, so a rerun cannot replace a checked file.

## A still image as video

`-loop 1 -i still.png` repeats the image for ever: bound it with `-t` or `-shortest`. Set the rate on the input (`-framerate 25`) and add `-tune stillimage` for `libx264`.

## `select` leaves gaps in the timestamps

Frames kept by `select` keep their original times. Follow it with `setpts=N/FRAME_RATE/TB` for a continuous clip, or use `-fps_mode vfr` when writing images.

## `amix` lowers the level

By default `amix` scales inputs down as it adds them. Set the gains yourself and add `normalize=0`.

## `atempo` has a limited range

One `atempo` stage accepts 0.5 to 2.0 on older builds. Chain stages for larger changes: `atempo=2.0,atempo=1.5` is three times faster.

## Text with quotes, colons or non-ASCII characters in `drawtext`

Escaping passes through the shell, the filter graph and the filter. Put the text in a UTF-8 file and use `textfile=`, and name a font that has the glyphs with `fontfile=`. A literal percent sign still stops the filter unless `expansion=none` is set.

## A `?` in a stream selector

`-map 0:a?` means "audio if there is any", but an unquoted `?` is a shell pattern, and some shells stop with "no matches found". Write `-map "0:a?"`.
