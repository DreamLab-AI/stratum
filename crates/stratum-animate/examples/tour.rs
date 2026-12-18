//! Emit deterministic README preview frames with synthetic host readings.
use std::io::{self, Write};
use stratum_animation::{render, Host, Playback, Pose, Scene};
fn main() -> io::Result<()> {
    let mut out = io::stdout().lock();
    let mut emit = |name: &str, scene: Scene, t: f64| -> io::Result<()> {
        let hosts: Vec<_> = ["cedar", "alder", "birch", "ash"]
            .into_iter()
            .zip(0..)
            .map(|(name, i)| Host {
                name: name.into(),
                sample: Some((
                    2,
                    38. + 26. * (f64::from(i * 4) + t).sin(),
                    48. + f64::from(i * 7),
                )),
            })
            .collect();
        let rows = render((113, 30), scene, t, &hosts, Playback::Playing);
        writeln!(out, "{}", serde_json::json!([name, rows]))
    };
    for i in 0..48 {
        emit("federation", Scene::Federation, f64::from(i) / 7.)?;
    }
    for (i, pose) in (0..).zip(Pose::ALL) {
        let frames = if pose == Pose::Delighted { 32 } else { 12 };
        for j in 0..frames {
            emit(
                "voice",
                Scene::Voice(None),
                f64::from(i * 4) + f64::from(j) / 8.,
            )?;
        }
    }
    for i in 0..28 {
        emit("terrain", Scene::Terrain, f64::from(i) / 8.)?;
    }
    Ok(())
}
