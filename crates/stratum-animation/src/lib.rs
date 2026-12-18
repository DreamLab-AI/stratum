//! Deterministic UTF-8 terminal frames. No terminal, filesystem or clock access.
//!
//! ```
//! use stratum_animation::{Scene, Pose, Playback, render};
//! let rows = render((100, 32), Scene::Voice(Some(Pose::Shy)), 1.5, &[], Playback::Playing);
//! assert_eq!(rows.len(), 32);
//! ```
#![expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "Rasterization converts bounded viewport coordinates and spline parameters to and from discrete dots"
)]
mod canvas;
mod voice;
use canvas::{paint, Canvas};
use std::f64::consts::{PI, TAU};

/// A manual expression or one step of the automatic four-second cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Pose {
    /// Breathing quietly.
    Idle,
    /// Ears pricked forward.
    Listening,
    /// Paw on chin.
    Thinking,
    /// Moving jaw and sound waves.
    Speaking,
    /// Bouncing with raised paws.
    Delighted,
    /// Wide-eyed recoil.
    Startled,
    /// Hiding behind paws.
    Shy,
    /// Nodding off.
    Sleepy,
}
impl Pose {
    /// Presentation order.
    pub const ALL: [Self; 8] = [
        Self::Idle,
        Self::Listening,
        Self::Thinking,
        Self::Speaking,
        Self::Delighted,
        Self::Startled,
        Self::Shy,
        Self::Sleepy,
    ];
    /// Resolve the current pose from elapsed animation time.
    pub fn automatic(seconds: f64) -> Self {
        Self::ALL[((seconds / 4.) as usize) % Self::ALL.len()]
    }
    /// Advance with wraparound.
    #[must_use]
    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }
}
/// Voice uses automatic playback when the pose is absent.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Scene {
    /// Schematic host telemetry.
    Federation,
    /// Capybara at a hot spring.
    Voice(Option<Pose>),
    /// Scrolling landscape.
    Terrain,
}
/// A host with an optional sample.
#[derive(Debug, Clone)]
pub struct Host {
    /// Alias. Non-ASCII and control characters are discarded when rendered.
    pub name: String,
    /// Age in seconds and CPU and RAM percentages.
    pub sample: Option<(u64, f64, f64)>,
}

fn federation(c: &mut Canvas, t: f64, hosts: &[Host]) {
    for i in 0..15 {
        let lon = f64::from(i) * TAU / 15. + t * 0.18;
        for j in -50..=50 {
            let lat = f64::from(j) * PI / 100.;
            let (x, y) = (lon.cos() * lat.cos(), lat.sin());
            c.dot(
                (0.64 * x + 0.18 * y, 0.64 * y - 0.18 * x),
                if lon.sin() > 0. { 2 } else { 0 },
            );
        }
    }
    for i in -5..=5 {
        let lat = f64::from(i) * PI / 12.;
        for j in 0..160 {
            let (x, y) = ((f64::from(j) * TAU / 160.).cos() * lat.cos(), lat.sin());
            c.dot(
                (0.64 * x + 0.18 * y, 0.64 * y - 0.18 * x),
                if j < 80 { 3 } else { 0 },
            );
        }
    }
    c.ring((0., 0.), 0.68, 4);
    for (i, h) in hosts.iter().enumerate() {
        let a = t * 0.24 + TAU * i as f64 / hosts.len() as f64;
        let (x, y) = (1.04 * a.cos(), 0.49 * a.sin() - 0.31 * a.cos());
        let ink = match h.sample {
            None => 1,
            Some((331.., _, _)) => 6,
            _ => 4 + i % 2,
        };
        let orbit = |u: f64| (x * u, y * u - 0.42 * (PI * u).sin());
        for j in 0..=80 {
            c.dot(orbit(f64::from(j) / 80.), 1);
        }
        c.ring((x, y), 0.045, ink);
        c.dot((x, y), 7);
        if hosts.len() <= 4 {
            c.tag((x, y), ink, &alias(h));
        }
        if let Some((0..=330, cpu, _)) = h.sample {
            c.ring(orbit((t * 0.48 + i as f64 * 0.3).fract()), 0.024, 7);
            c.ring((x, y), 0.06 + (0.1 + cpu * 0.001) * (t * 0.8).fract(), ink);
        }
    }
    c.ring((0., 0.), 0.055, 7);
}

fn alias(host: &Host) -> String {
    host.name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(16)
        .collect()
}

/// Playback indicator for the frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Playback {
    /// Show the scene description.
    Playing,
    /// Show the pause indicator.
    Paused,
}
/// Generate centered ANSI-colored rows for a viewport, capped at 150 by 50.
pub fn render(
    size: (u16, u16),
    scene: Scene,
    t: f64,
    hosts: &[Host],
    playback: Playback,
) -> Vec<String> {
    let w = usize::from(size.0.saturating_sub(1).min(150));
    let h = usize::from(size.1.min(50));
    if w < 32 || h < 14 {
        return vec!["Resize to 33 x 14".chars().take(w).collect()];
    }
    let label = |text: &str, ink| format!("{}{text:^w$.w$}", paint(ink));
    let mut details = Vec::new();
    let mut c = Canvas::new(w, h - 5);
    let (title, subtitle) = match scene {
        Scene::Voice(selected) => {
            let pose = selected.unwrap_or_else(|| Pose::automatic(t));
            voice::draw(&mut c, t, pose);
            let mode = if selected.is_some() { "HOLD" } else { "AUTO" };
            details.push(label(
                &format!(
                    "{mode} {}  [v] next [2] auto",
                    format!("{pose:?}").to_uppercase()
                ),
                5,
            ));
            ("VOICE", "Capybara  /  simulated voice")
        }
        Scene::Terrain => {
            c.ring((0.32, -0.43), 0.26, 6);
            for i in 0..22 {
                let z = (f64::from(i) + t * 1.4) % 22. / 22.;
                for j in 0..2 * w {
                    let x = (j as f64 - w as f64) / c.scale;
                    c.dot(
                        (
                            x,
                            0.04 + 0.82 * z * z
                                + 0.14 * (4. * x + 6. * z + t * 0.4).sin()
                                + 0.062 * (9. * x - 5. * z + t).cos(),
                        ),
                        (1 + (z * 5.) as usize).min(4),
                    );
                }
            }
            details.push(label("H O R I Z O N", 6));
            ("TERRAIN", "Moving contour study")
        }
        Scene::Federation => {
            let count = hosts.len().min((h / 6).min(6));
            for host in &hosts[..count] {
                let name = alias(host);
                if let Some((age, cpu, ram)) = host.sample {
                    let status = if age > 330 {
                        "STALE".to_owned()
                    } else {
                        format!("{age}s ago")
                    };
                    let mut text =
                        format!("{name:16}   CPU {cpu:5.1}%   RAM {ram:5.1}%   {status}");
                    if text.len() > w {
                        text = format!("{name:.9} {cpu:.0}% {ram:.0}% {status}");
                    }
                    details.push(label(&text, if age > 330 { 6 } else { 4 }));
                } else {
                    details.push(label(&format!("{name} / awaiting frame"), 2));
                }
            }
            if hosts.len() > count {
                details.push(label(&format!("+ {} other hosts", hosts.len() - count), 2));
            }
            if hosts.is_empty() {
                details.push(label("Waiting for telemetry", 6));
            }
            c = Canvas::new(w, h - 4 - details.len());
            federation(&mut c, t, &hosts[..count]);
            ("FEDERATION", "Host telemetry  /  schematic orbits")
        }
    };
    let keys = if w >= 61 {
        "1 Federation    2 Voice    3 Terrain    Space Pause    Q Quit"
    } else {
        "1/2/3 scene   Space pause   Q"
    };
    let mut rows = vec![
        label(&format!("S T R A T U M    /    {title}"), 4),
        label(
            if playback == Playback::Paused {
                "PAUSED"
            } else {
                subtitle
            },
            2,
        ),
    ];
    rows.extend(c.lines());
    rows.extend(details);
    rows.push(String::new());
    rows.push(label(keys, 3));
    rows
}

#[cfg(test)]
mod tests {
    use super::{render, Host, Playback, Pose, Scene};
    #[test]
    fn cycle() {
        let mut pose = Pose::Idle;
        let mut frames = std::collections::HashSet::new();
        for (n, p) in Pose::ALL.into_iter().enumerate() {
            assert_eq!(pose, p);
            assert_eq!(
                Pose::automatic(f64::from(u16::try_from(n).unwrap()) * 4.),
                pose
            );
            let rows = render(
                (100, 32),
                Scene::Voice(Some(pose)),
                0.3,
                &[],
                Playback::Playing,
            );
            assert!(
                frames.insert(rows[2..29].to_vec()),
                "every pose has distinct artwork"
            );
            pose = pose.next();
        }
        assert_eq!(pose, Pose::Idle);
        assert_eq!(Pose::automatic(32.), Pose::Idle);
    }
    #[test]
    fn sizes() {
        for size in [(20, 4), (33, 14), (80, 24), (288, 77)] {
            for scene in [Scene::Voice(None), Scene::Terrain, Scene::Federation] {
                for t in 0..32 {
                    let rows = render(size, scene, f64::from(t), &[], Playback::Playing);
                    assert!(rows.len() <= usize::from(size.1), "frame fits terminal");
                    for row in rows {
                        let chars = row
                            .split('\x1b')
                            .map(|s| {
                                s.split_once('m')
                                    .filter(|_| s.starts_with('['))
                                    .map_or(s, |(_, text)| text)
                                    .chars()
                                    .count()
                            })
                            .sum::<usize>();
                        assert!(chars < usize::from(size.0), "row fits terminal");
                    }
                }
            }
        }
    }
    #[test]
    fn telemetry_labels() {
        let hosts = [
            Host {
                name: "bad\x1b[2J".into(),
                sample: Some((331, 5., 90.)),
            },
            Host {
                name: "pending".into(),
                sample: None,
            },
        ];
        let rows = render((100, 32), Scene::Federation, 0., &hosts, Playback::Playing).join("\n");
        assert!(
            rows.contains("STALE") && rows.contains("awaiting frame"),
            "stale and missing peers are distinguished"
        );
        assert!(
            !rows.contains("\x1b[2J"),
            "host names cannot inject terminal controls"
        );
    }
}
