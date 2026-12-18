# stratum-animation

Render a capybara in a mountain hot spring, a host telemetry globe or scrolling
terrain as UTF-8 Braille rows with ANSI 256-color escapes. The renderer takes
elapsed seconds and optional host samples. It performs no I/O and has no
dependencies.

```rust
use stratum_animation::{render, Playback, Pose, Scene};
let rows = render((100, 32), Scene::Voice(Some(Pose::Thinking)), 1.5,
                  &[], Playback::Playing);
```

Pass `Scene::Voice(None)` for the automatic cycle. Use `Pose::ALL` to enumerate
poses and `pose.next()` to advance manually. Reset ANSI styling after drawing.
The sibling `stratum-animate` executable demonstrates keyboard input, terminal
cleanup, telemetry and asciicast recording.
