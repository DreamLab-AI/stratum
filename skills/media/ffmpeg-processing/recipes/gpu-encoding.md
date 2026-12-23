# Hardware encoding

## When it is worth it

A hardware encoder is several times faster than `libx264` or `libx265` and gives a larger file at the same visible quality. Use it for volume and previews. Use the software encoders for an archive master or the smallest delivery file. Use it only on a worker that has been granted the device.

Check what this build and this machine offer before writing a command:

```sh
ffmpeg -hide_banner -hwaccels
ffmpeg -hide_banner -encoders | grep -E "nvenc|qsv|vaapi"
ffmpeg -hide_banner -decoders | grep -E "cuvid|qsv"
```

An encoder in the list means the build supports it, not that the device is present. The first real encode tells you.

## NVIDIA (NVENC)

Encoders: `h264_nvenc`, `hevc_nvenc`, and `av1_nvenc` on recent cards.

```sh
# decode on CPU, encode on GPU: works with any CPU filter
ffmpeg -i in.mp4 -c:v h264_nvenc -preset p5 -rc vbr -cq 23 -b:v 0 -c:a copy out.mp4

# decode, scale and encode on the GPU: frames never leave it
ffmpeg -hwaccel cuda -hwaccel_output_format cuda -i in.mp4 \
  -vf "scale_cuda=1280:720" -c:v h264_nvenc -preset p5 -rc vbr -cq 23 -b:v 0 -c:a copy out.mp4
```

- Presets run from `p1` (fastest) to `p7` (best compression). `p4` to `p5` is a sensible default.
- `-rc vbr -cq N -b:v 0` is constant quality, lower is better; roughly comparable to CRF but not the same scale. For a bitrate target use `-rc vbr -b:v 5M -maxrate 7M -bufsize 10M`.
- `-tune hq`, `-spatial-aq 1`, `-temporal-aq 1` and `-rc-lookahead 20` improve quality at some cost in speed. `-bf 3` enables B-frames where the card supports them.
- With frames in GPU memory, CPU filters such as `drawtext` or `subtitles` need `hwdownload,format=nv12` before them and `hwupload_cuda` after.
- Consumer cards limit the number of simultaneous encode sessions.

## Intel (Quick Sync)

Encoders: `h264_qsv`, `hevc_qsv`, `av1_qsv` on recent hardware.

```sh
ffmpeg -hwaccel qsv -hwaccel_output_format qsv -i in.mp4 \
  -vf "scale_qsv=1280:720" -c:v h264_qsv -preset medium -global_quality 23 -c:a copy out.mp4
```

`-global_quality N` selects constant quality. For a bitrate target give `-b:v` and `-maxrate`.

## VAAPI (Linux: AMD and Intel)

```sh
ffmpeg -vaapi_device /dev/dri/renderD128 -i in.mp4 \
  -vf "format=nv12,hwupload,scale_vaapi=1280:720" -c:v h264_vaapi -qp 23 -c:a copy out.mp4
```

Encoders: `h264_vaapi`, `hevc_vaapi`, `av1_vaapi`. The render node path varies; list `/dev/dri`. `-qp` is constant quantiser for the H.264 and HEVC encoders (the AV1 encoder may not have it: check `ffmpeg -h encoder=av1_vaapi`); for a bitrate target use `-b:v` with `-rc_mode VBR`.

## Confirm the device did the work

A named hardware encoder that cannot open its device fails outright. Hardware decoding is different: `-hwaccel` falls back to software decoding without stopping, so a job can succeed while the device sits idle. Run once with `-loglevel verbose` and look for the decoder's and encoder's initialisation lines, and watch the device while it runs (`nvidia-smi dmon` for NVIDIA, `intel_gpu_top` for Intel, where those tools are installed).

## Choosing

| | Strength | Watch for |
|---|---|---|
| NVENC | Fast, good quality, full GPU filter chain | Session limits; driver and build must match |
| Quick Sync | Present on most Intel desktops and laptops | Features vary by processor generation |
| VAAPI | The route for AMD on Linux; also works on Intel | Fewer rate-control options; device path differs per machine |

These commands were not run when this recipe was written, for want of a device. Treat the first encode on a new machine as the test.
