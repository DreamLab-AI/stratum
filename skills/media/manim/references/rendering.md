# Rendering a shot

From a fresh writable job directory with SKILL set to the installed Manim skill directory, run

```sh
manim --version
manim --renderer cairo -ql --fps 24 --save_sections --media_dir media "$SKILL/assets/queue_demo.py" QueueDemo
VIDEO=media/videos/queue_demo/480p24/QueueDemo.mp4
ffprobe -v error -show_streams -of json "$VIDEO"
ffmpeg -v error -xerror -i "$VIDEO" -f null -
ffmpeg -n -ss 4 -i "$VIDEO" -frames:v 1 frame.png
```

The seven-second preview has 168 frames. The section index under `sections/` should describe overview, arrivals and departure with 24, 72 and 72 frames. Check the waiting count moves from zero to two and back to one. For a still of the final state use Manim's `-s` in a separate output directory. Review the scene at the intended resolution and frame rate before publication. Keep the scene, version, fonts, inputs, command, section timings and file hashes together.
