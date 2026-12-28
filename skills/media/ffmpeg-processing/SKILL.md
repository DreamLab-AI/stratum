---
name: ffmpeg-processing
description: "Transcode video and audio with FFmpeg on CPU or a granted GPU. Inspect streams, convert formats, resize, cut or join clips, package HLS segments and check the result."
---

# FFmpeg processing

Work on reviewed local files and write to a fresh output directory. Use CPU encoders unless this worker has been granted a GPU. Keep network inputs and streaming destinations out of local jobs unless the member has approved the destination.

## Look before you encode

```sh
ffprobe -v error -show_format -show_streams -of json input.mov
```

Note each stream's index, codec, frame rate, pixel format, rotation, sample rate, channel layout and language. Nearly every surprise later is visible here first: a variable frame rate, a 10-bit source, a rotated phone clip, two audio tracks.

## Naming streams

A stream is named by the input it comes from, its kind and its position, all counted from zero.

| Written as | Means |
|---|---|
| `0:v` | all video in the first input |
| `1:a:0` | the first audio track of the second input |
| `0:s:1` | the second subtitle track of the first input |
| `0:a:m:language:eng` | audio in the first input tagged English |
| `"0:a?"` | audio in the first input, if there is any |

Inside `-filter_complex` the same names go in square brackets, and each filter chain can label what it produces: `[0:v]scale=1280:-2[small]`. Pass a label to `-map "[small]"` to send it to an output. Without `-map`, FFmpeg picks one video and one audio stream for you, which is rarely what a multi-track file needs. Quote any selector that ends in `?`, or the shell may treat it as a pattern.

## Two references

- [recipes/gotchas.md](recipes/gotchas.md): seeking, stream copy, pixel formats and other things that go wrong quietly.
- [recipes/gpu-encoding.md](recipes/gpu-encoding.md): NVENC, Quick Sync and VAAPI.

## Everyday commands

**Change the container only.** No quality loss, and it takes seconds:

```sh
ffmpeg -i talk.mkv -map 0 -c copy talk.mp4
```

This fails when the new container cannot hold one of the codecs; see [when stream copy breaks](recipes/gotchas.md#when--c-copy-breaks).

**A delivery file most players accept.** H.264 video, AAC audio, 8-bit 4:2:0, index at the front for progressive download:

```sh
ffmpeg -i master.mov -c:v libx264 -preset slow -crf 21 -pix_fmt yuv420p \
  -c:a aac -b:a 160k -movflags +faststart delivery.mp4
```

`-crf` sets quality: lower is better and larger, and about 18 to 23 covers most delivery. `-preset` trades encoding time for file size at the same quality. Decide the CRF by looking at a short sample, not from a table.

**Resize.** Give one dimension and let the other follow, rounded to an even number:

```sh
ffmpeg -i master.mov -vf "scale=-2:720" -c:v libx264 -crf 21 -c:a copy 720p.mp4
```

To fit inside a fixed frame without stretching, see [fit inside a frame](recipes/gotchas.md#fit-inside-a-frame-without-distortion).

**Cut a section.**

```sh
ffmpeg -ss 00:04:12 -i lecture.mp4 -t 95 -c:v libx264 -crf 21 -c:a aac clip.mp4
```

Whether to re-encode or copy here is the subject of [input and output seeking](recipes/gotchas.md#input-vs-output-seeking).

**Take the audio out.**

```sh
ffmpeg -i lecture.mp4 -vn -c:a copy lecture.m4a      # as stored
ffmpeg -i lecture.mp4 -vn -c:a flac lecture.flac     # lossless, for editing
```

**Frames to images.**

```sh
mkdir -p frames
ffmpeg -i lecture.mp4 -vf "fps=1/30" frames/%05d.png   # one every 30 seconds
```

**Join files that already match.**

```sh
printf "file '%s'\n" part1.mp4 part2.mp4 > parts.txt
ffmpeg -f concat -safe 0 -i parts.txt -c copy whole.mp4
```

Files that differ in size, rate or audio layout are joined with the `concat` filter after normalising each one; see [what it needs](recipes/gotchas.md#the-concat-filter-needs-matching-streams).

**An animated GIF.** Build a palette from the clip, then use it:

```sh
ffmpeg -ss 3 -t 4 -i clip.mp4 -filter_complex \
  "fps=12,scale=480:-2:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse" loop.gif
```

**Segments for HTTP streaming, written to disk.**

```sh
mkdir -p hls
ffmpeg -i delivery.mp4 -c copy -f hls -hls_time 6 -hls_playlist_type vod \
  -hls_segment_filename "hls/seg_%04d.ts" hls/index.m3u8
```

With `-c copy` a segment can only end on a keyframe, so segments may be longer than `-hls_time` asks. Re-encode with a fixed keyframe interval (`-g`) for even lengths.

**A directory of files.**

```sh
mkdir -p out
for f in in/*.mov; do
  ffmpeg -n -i "$f" -c:v libx264 -crf 21 -pix_fmt yuv420p -c:a aac "out/$(basename "${f%.*}").mp4"
done
```

`-n` refuses to overwrite, so a rerun skips what is already done.

## Codecs in brief

| Codec | Encoder | Use |
|---|---|---|
| H.264 | `libx264` | Plays everywhere; the default for delivery |
| H.265 | `libx265` | Smaller at the same quality; slower; needs the `hvc1` tag for Apple players |
| AV1 | `libsvtav1` | Smallest for web delivery; slowest to encode |
| VP9 | `libvpx-vp9` | WebM delivery |
| ProRes | `prores_ks` | Editing masters |
| AAC | `aac` | Audio in MP4 |
| Opus | `libopus` | Best quality at low bitrates; WebM and speech |
| FLAC | `flac` | Lossless audio |

Run `ffmpeg -hide_banner -encoders` to see what this build has.

## Check the result

Encoders report success for files that are wrong. After each job:

```sh
ffprobe -v error -show_entries format=duration:stream=codec_name,width,height,pix_fmt,r_frame_rate,channels -of json output.mp4
ffmpeg -v error -xerror -i output.mp4 -map "0:v?" -map "0:a?" -f null -
```

The first shows whether the streams are what was asked for. The second decodes the whole file and stops at the first error. Then watch the start, a cut and the end: sync, subtitles and fades fail in ways no probe reports.

When something is wrong: a file that will not open may be repaired by rewriting it (`-c copy` into a new container, with `-fflags +genpts` for broken timestamps); audio that drifts needs the source frame rate checked for variability (`-fps_mode cfr` on a re-encode); a picture that is green or blank on one player needs `-pix_fmt yuv420p`.

For an edit whose joins must be exact to the frame, with each join measured and a receipt for every file, the sibling [video-production](../video-production/SKILL.md) skill drives `stratum-video`, where that command is installed.
