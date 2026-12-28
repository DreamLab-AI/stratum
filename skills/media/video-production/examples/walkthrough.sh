#!/bin/sh
# A complete edit on synthetic clips: every command of the video-production
# skill, in order, in a new production directory.
#
#   sh walkthrough.sh NEW_DIR
#
# Needs stratum-video, ffmpeg, ffprobe and sha256sum on PATH. The clips are
# colour bars that ffmpeg draws, so nothing here is anyone's footage. The
# script stops at the first command that fails.
set -eu

[ $# -eq 1 ] || { echo "usage: sh walkthrough.sh NEW_DIR" >&2; exit 2; }
[ ! -e "$1" ] || { echo "$1 exists; name a new directory" >&2; exit 2; }
examples=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1"
cd "$1"
unset STRATUM_VIDEO_ROOT
mkdir clips models plans review

sha() { sha256sum "$1" | cut -d' ' -f1; }
text_sha() { printf '%s' "$1" | sha256sum | cut -d' ' -f1; }
ff() { ffmpeg -nostdin -v error "$@"; }
# Lossless clips with complete BT.709 tags: the tools refuse to guess a matrix.
# -bitexact leaves out the random identifier and the encoder version, so the
# same FFmpeg build writes the same bytes, and the same digests, every time.
tag="setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv"
bars="smptebars=s=320x180:r=25:d=3.4"

# 1. Plans, before anything is rendered.
cp "$examples/scene.json" "$examples/film.json" "$examples/annotations.json" plans/
stratum-video scene-exchange validate plans/scene.json
stratum-video prompt-lint --root . --film plans/film.json \
  --annotations plans/annotations.json --out review/prompt-lint.json
printf 'stand-in for a weights file\n' > models/weights.bin
window_plan() {
  out=$1
  shift
  stratum-video window-plan --root . plan --profile generic \
    --window-modulus 8 --window-offset 1 --history-modulus 8 --history-offset 1 \
    --frames 85 --max-window 49 --history 9 --seed 7 "$@" \
    --input-sha256 "$(sha plans/scene.json)" \
    --prompt-sha256 "$(sha plans/film.json)" \
    --settings-sha256 "$(text_sha 'steps=20')" \
    --model "models/weights.bin=$(sha models/weights.bin)" --out "$out"
}
window_plan plans/windows.json
window_plan plans/windows-reroll.json --reroll 1=99
stratum-video window-plan --root . diff plans/windows.json plans/windows-reroll.json \
  --out plans/windows-diff.json

# 2. Footage. Two clips cut from one source, so they agree where they overlap.
ff -f lavfi -i "$bars" -vf "trim=end_frame=45,$tag" -c:v ffv1 -bitexact clips/a.mkv
ff -f lavfi -i "$bars" -vf "trim=start_frame=40,setpts=PTS-STARTPTS,$tag" -c:v ffv1 -bitexact clips/b.mkv
for clip in a b; do
  printf '{"note":"synthetic colour bars","outputs":[{"path":"clips/%s.mkv","sha256":"%s"}]}\n' \
    "$clip" "$(sha "clips/$clip.mkv")" > "clips/$clip.receipt.json"
done

# Keep a generated file under the hash of the request that made it.
printf '{"seed":8,"window":1}\n' > plans/request.json
request="--provider local --model stand-in --params plans/request.json --input clips/a.mkv"
# shellcheck disable=SC2086
stratum-video generation-cache --root . lookup $request --text "window 1" && {
  echo "expected a miss in a new directory" >&2; exit 1; }
# shellcheck disable=SC2086
stratum-video generation-cache --root . store $request --text "window 1" --output clips/b.mkv
# shellcheck disable=SC2086
stratum-video generation-cache --root . lookup $request --text "window 1"

# A guide for a model that wants 89 frames: the 45 frames of clip a, then
# the last one held 44 times.
ff -i clips/a.mkv -vf "tpad=stop_mode=clone:stop=44" -c:v ffv1 -bitexact clips/guide.mkv
stratum-video guide-check --root . clips/guide.mkv 45 89 25 review/guide.json

# 3. A diagnostic cut on a fixed clock, then the windowed sequence.
cat > plans/review-cut.json <<EOF
{"schema":"review-cut/2","clock":{"rate":25,"frames":60},
 "resolution":{"width":320,"height":180},"status":"diagnostic",
 "clips":[
  {"id":"a","delivery":[0,30],"source_start":0,"status":"imported",
   "media":{"path":"clips/a.mkv","sha256":"$(sha clips/a.mkv)"},
   "producer":{"path":"clips/a.receipt.json","sha256":"$(sha clips/a.receipt.json)"}},
  {"id":"b","delivery":[30,60],"source_start":10,"status":"imported",
   "media":{"path":"clips/b.mkv","sha256":"$(sha clips/b.mkv)"},
   "producer":{"path":"clips/b.receipt.json","sha256":"$(sha clips/b.receipt.json)"}}]}
EOF
stratum-video review-cut --root . plans/review-cut.json review/cut

cat > plans/stitch.json <<EOF
{"schema":"stitch/1","rate":25,
 "segments":[
  {"id":"a","media":{"path":"clips/a.mkv","sha256":"$(sha clips/a.mkv)"},"keep":[0,45]},
  {"id":"b","media":{"path":"clips/b.mkv","sha256":"$(sha clips/b.mkv)"},"keep":[0,45]}],
 "overlaps":[5]}
EOF
stratum-video stitch --root . assemble plans/stitch.json cut

thresholds='{"provenance":"kinoloom-seam-qa-uncalibrated","pop_ratio":1.3,"d_sat":2.0,"d_l":1.5,
  "d_contrast":1.5,"detail_lo":0.85,"detail_hi":1.15,"audio_step_db":1.5,"audio_click":3.0,
  "overlap_psnr":32.0}'
cat > plans/seams.json <<EOF
{"schema":"seam-qa/1",
 "cut":{"path":"cut/stitched.mp4","sha256":"$(sha cut/stitched.mp4)"},
 "seams":[{"frame":40,"overlap":{"frames":5,
   "reference":{"path":"clips/a.mkv","sha256":"$(sha clips/a.mkv)"}}}],
 "thresholds":$thresholds}
EOF
stratum-video seam-qa --root . plans/seams.json review/seams.json

# The approved sound: here a tone, muxed with the cut so that one file holds
# the stream. Its packets are hashed as stored; the retake must copy them.
ff -i cut/stitched.mp4 -f lavfi -i "sine=f=440:r=48000:d=3.4" -map 0:v:0 -map 1:a:0 \
  -c:v copy -c:a aac -b:a 96k -shortest -bitexact clips/mix.mp4
packets() {
  printf '%s' "$(ffmpeg -nostdin -v error -protocol_whitelist file -i "$1" -map 0:a:0 \
    -c copy -f framehash -hash sha256 - | grep -v '^#' | sed 's/.*, *//')" |
    sha256sum | cut -d' ' -f1
}

# A scoped retake of frames 30 to 40: plan the range, bring the new clip,
# splice it with the approved sound, then measure both new joins.
stratum-video stitch plan-retake 85 30..40 > plans/retake-geometry.json
ff -f lavfi -i "$bars" -vf "trim=start_frame=26:end_frame=44,setpts=PTS-STARTPTS,$tag" \
  -c:v ffv1 -bitexact clips/retake.mkv
cat > plans/retake.json <<EOF
{"schema":"retake-plan/1","rate":25,"frames":85,"retake":[30,40],"generation":[26,44],"overlap":4,
 "original":{"path":"cut/stitched.mp4","sha256":"$(sha cut/stitched.mp4)"},
 "generated":{"path":"clips/retake.mkv","sha256":"$(sha clips/retake.mkv)"},
 "audio":{"source":{"path":"clips/mix.mp4","sha256":"$(sha clips/mix.mp4)"},
  "approved_packets_sha256":"$(packets clips/mix.mp4)"}}
EOF
stratum-video stitch --root . retake plans/retake.json cut-r2
cat > plans/seams-r2.json <<EOF
{"schema":"seam-qa/1",
 "cut":{"path":"cut-r2/stitched.mp4","sha256":"$(sha cut-r2/stitched.mp4)"},
 "seams":[{"frame":26},{"frame":40}],
 "thresholds":$thresholds}
EOF
stratum-video seam-qa --root . plans/seams-r2.json review/seams-r2.json

# 4. The ledger: every PASS names a file and its digest; the viewing is not run yet.
cat > plans/ledger.json <<EOF
{"schema":"contract-check/1",
 "artifacts":[{"id":"CUT","path":"cut-r2/stitched.mp4","status":"ready"}],
 "requirements":[{"id":"R1","expectations":["E1"],"tasks":["T1"],"gates":["G-SEAMS","G-VIEWING"]}],
 "expectations":[{"id":"E1","requirement":"R1","category":"picture","regression_critical":false,
   "verification":"PASS","tests":["seam-qa"],"reason":null,
   "evidence":{"path":"review/seams-r2.json","sha256":"$(sha review/seams-r2.json)"}}],
 "tasks":[{"id":"T1","requires":[],"status":"implemented",
   "implementation_paths":["plans/retake.json"],"checks":["stitch retake"]}],
 "gates":[
  {"id":"G-SEAMS","kind":"measurement","automated":true,"verdict":"PASS","reason":null,
   "evidence":{"path":"review/seams-r2.json","sha256":"$(sha review/seams-r2.json)"}},
  {"id":"G-VIEWING","kind":"editorial","automated":false,"verdict":"NOT_RUN",
   "evidence":null,"reason":null}],
 "adr":null}
EOF
stratum-video contract-check plans/ledger.json . > review/ledger-report.json

ffprobe -v error -show_streams -show_format -of json cut-r2/stitched.mp4 > review/probe.json
echo "walkthrough complete in $(pwd)"
