//! Interactive terminal and asciicast frontend for stratum-animation.
use anyhow::{ensure, Result};
use clap::{Parser, ValueEnum};
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    terminal,
};
use serde_json::json;
use signal_hook::{
    consts::{SIGHUP, SIGTERM},
    flag,
};
use std::{
    fs::File,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use stratum_animation::{render, Host, Playback, Pose, Scene};

mod telemetry;

#[derive(Clone, Copy, Debug, ValueEnum)]
enum View {
    Federation,
    Voice,
    Terrain,
}

#[derive(Parser, Debug)]
#[command(
    about = "Stratum terminal animation. Press 1/2/3 for scenes, v for poses, space to pause, q to quit."
)]
struct Args {
    #[arg(value_enum, default_value = "federation")]
    scene: View,
    #[arg(long, default_value = "/run/telemetry")]
    telemetry: PathBuf,
    /// Include a pending peer when its snapshot is absent.
    #[arg(long,value_parser=telemetry::alias,value_name="HOST")]
    expect: Vec<String>,
    #[arg(long,default_value_t=10,value_parser=clap::value_parser!(u8).range(1..=24))]
    fps: u8,
    /// Write a new asciicast v2 recording.
    #[arg(long, value_name = "FILE")]
    cast: Option<PathBuf>,
    #[arg(long,default_value_t=16,value_parser=clap::value_parser!(u16).range(1..=300))]
    seconds: u16,
}

fn scene(view: View) -> Scene {
    match view {
        View::Voice => Scene::Voice(None),
        View::Terrain => Scene::Terrain,
        View::Federation => Scene::Federation,
    }
}

fn frame(size: (u16, u16), lines: &[String], previous: &[String]) -> String {
    use std::fmt::Write;
    let x = usize::from(size.0.saturating_sub(150)) / 2 + 1;
    let y = usize::from(size.1.saturating_sub(50)) / 2 + 1;
    let full = previous.len() != lines.len();
    let mut out = String::new();
    if full {
        out.push_str("\x1b[2J");
    }
    for (i, line) in lines.iter().enumerate() {
        if full || previous.get(i) != Some(line) {
            let _ = write!(out, "\x1b[{};{x}H\x1b[2K{line}", y + i);
        }
    }
    out.push_str("\x1b[0m");
    out
}

fn record(args: &Args, mut file: File) -> Result<()> {
    let view = scene(args.scene);
    let hosts = if matches!(view, Scene::Federation) {
        telemetry::read(args)
    } else {
        vec![]
    };
    let size = (100, 32);
    writeln!(
        file,
        "{}",
        json!({"version":2,"width":size.0,"height":size.1})
    )?;
    let mut previous = Vec::new();
    for i in 0..args.seconds * u16::from(args.fps) {
        let t = f64::from(i) / f64::from(args.fps);
        let lines = render(size, view, t, &hosts, Playback::Playing);
        writeln!(file, "{}", json!([t, "o", frame(size, &lines, &previous)]))?;
        previous = lines;
    }
    Ok(())
}

fn watching() -> bool {
    let Ok(pane) = std::env::var("TMUX_PANE") else {
        return true;
    };
    Command::new("timeout")
        .args([
            "1",
            "tmux",
            "display-message",
            "-p",
            "-t",
            &pane,
            "#{window_active} #{session_attached}",
        ])
        .output()
        .map_or(true, |out| {
            !out.status.success()
                || (out.stdout.starts_with(b"1 ") && !out.stdout.starts_with(b"1 0"))
        })
}

struct Screen;
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = io::stdout().write_all(b"\x1b[0m\x1b[?25h\x1b[?1049l");
        let _ = io::stdout().flush();
        let _ = terminal::disable_raw_mode();
    }
}

fn advance_pose(view: &mut Scene, t: &mut f64) {
    if let Scene::Voice(pose) = *view {
        let next = pose.unwrap_or_else(|| Pose::automatic(*t)).next();
        if next == Pose::Delighted {
            *t = 0.;
        }
        *view = Scene::Voice(Some(next));
    }
}

fn run(args: &Args) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "use a terminal or --cast FILE"
    );
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGTERM, SIGHUP] {
        flag::register(signal, Arc::clone(&stop))?;
    }
    terminal::enable_raw_mode()?;
    let _screen = Screen;
    let mut out = io::stdout().lock();
    out.write_all(b"\x1b[?1049h\x1b[?25l")?;
    let mut view = scene(args.scene);
    let mut playback = Playback::Playing;
    let mut t = 0.;
    let mut last = Instant::now();
    let mut check = last;
    let mut refresh = last;
    let mut visible = true;
    let mut previous = Vec::new();
    let mut hosts = Vec::new();
    let mut size = (0, 0);
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= check {
            visible = watching();
            check = now + Duration::from_secs(1);
        }
        let playing = playback == Playback::Playing;
        if visible && playing {
            t += now.duration_since(last).as_secs_f64().min(0.25);
        }
        last = now;
        if visible || previous.is_empty() {
            let current = terminal::size()?;
            if current != size {
                size = current;
                previous.clear();
            }
            if matches!(view, Scene::Federation) && now >= refresh && playing {
                hosts = telemetry::read(args);
                refresh = now + Duration::from_secs(2);
            }
            if playing || previous.is_empty() {
                let lines = render(size, view, t, &hosts, playback);
                out.write_all(frame(size, &lines, &previous).as_bytes())?;
                out.flush()?;
                previous = lines;
            }
        }
        let delay = if visible && playing {
            Duration::from_secs_f64(1. / f64::from(args.fps))
        } else {
            Duration::from_millis(300)
        };
        if !event::poll(delay.saturating_sub(now.elapsed()))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let KeyCode::Char(ch) = key.code else {
            continue;
        };
        match ch.to_ascii_lowercase() {
            'q' => break,
            'c' if key.modifiers.contains(KeyModifiers::CONTROL) => break,
            '1' | '2' | '3' => {
                view = match ch {
                    '1' => Scene::Federation,
                    '2' => Scene::Voice(None),
                    _ => Scene::Terrain,
                };
                t = 0.;
                refresh = now;
            }
            ' ' => {
                playback = if playing {
                    Playback::Paused
                } else {
                    Playback::Playing
                }
            }
            'v' => advance_pose(&mut view, &mut t),
            _ => continue,
        }
        previous.clear();
        check = now;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    if let Some(path) = &args.cast {
        return record(&args, File::create_new(path)?);
    }
    run(&args)
}

#[test]
fn manual_celebration_starts_at_the_pullback() {
    let mut view = Scene::Voice(None);
    let mut elapsed = 14.6;
    advance_pose(&mut view, &mut elapsed);
    assert!(
        matches!(view, Scene::Voice(Some(Pose::Delighted))),
        "speaking advances to delighted"
    );
    assert!(elapsed.abs() < f64::EPSILON, "the orbit starts at zero");
}
