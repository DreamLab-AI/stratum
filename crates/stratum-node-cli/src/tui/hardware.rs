//! Read the host's Systemscape v1 feed on demand, independently of the
//! controller's version. Only numeric sensors and validated host names enter
//! the panels. No process, user, tool or prompt data is displayed.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

mod terrain;

use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use serde::Deserialize;

use super::palette::{self, ColorDepth, Rgb};
use super::{safe_text, Screen, StderrSink, TuiOptions};

const WINDOW: usize = 48;
const SLOT: u64 = 150;
// Match Systemscape’s six-minute file freshness window.
const STALE: u64 = 360;

#[derive(Debug)]
pub(super) struct Source {
    remote: Option<(PathBuf, String)>,
    sink: StderrSink,
}

impl Source {
    pub(super) fn new(options: &TuiOptions, sink: &StderrSink) -> Self {
        let destination = options.telemetry_ssh.as_ref().or(options.ssh.as_ref());
        Self {
            remote: destination.map(|dest| {
                (
                    options.ssh_program.clone().unwrap_or_else(|| "ssh".into()),
                    dest.clone(),
                )
            }),
            sink: sink.clone(),
        }
    }

    pub(super) fn read(&self, screen: Screen) -> Batch {
        let remote = self.remote.as_ref().map(|(p, d)| (p.as_path(), d.as_str()));
        let label = remote.map_or_else(|| "local machine".to_owned(), |(_, d)| safe_text(d, 38));
        match crate::ssh::hardware_read(remote, screen == Screen::Activity, &self.sink) {
            Ok(bytes) => Batch::decode(label, &bytes),
            Err(_) => Batch {
                label,
                error: Some("Telemetry unavailable. Check SSH batch access and file permissions."),
                ..Batch::default()
            },
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Gpu {
    temp: Option<f64>,
    util: Option<f64>,
    used_gib: Option<f64>,
    total_gib: Option<f64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct Snapshot {
    cpu_pct: Option<f64>,
    mem_pct: Option<f64>,
    pkg: Vec<f64>,
    core_max: Option<f64>,
    nvme: Option<f64>,
    power_w: Option<f64>,
    disk_mbps: Option<f64>,
    net_mbps: Option<f64>,
    gpus: Vec<Gpu>,
}

#[derive(Deserialize)]
struct Frame {
    v: u32,
    snapshot: Snapshot,
    activity: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
struct Counts {
    active: u32,
    error: u32,
    stuck: u32,
    tools: Option<u32>,
    failures: Option<u32>,
}

/// Systemscape records peaks, except power which is a mean.
#[derive(Debug, Clone, Default, Deserialize)]
struct Slot {
    v: u32,
    t: u64,
    secs: u64,
    cpu_pct: Option<f64>,
    mem_pct: Option<f64>,
    gpu_util: Option<f64>,
    gpu_temp: Option<f64>,
    disk_mbps: Option<f64>,
    net_mbps: Option<f64>,
    power_w: Option<f64>,
}

fn bounded(value: Option<f64>, max: f64) -> Option<f64> {
    value.filter(|v| (0.0..=max).contains(v))
}

fn hottest(values: impl Iterator<Item = f64>, max: f64) -> Option<f64> {
    values.filter(|v| (0.0..=max).contains(v)).reduce(f64::max)
}

impl Snapshot {
    fn sample(&self, t: u64) -> Slot {
        Slot {
            v: 1,
            t,
            secs: 0,
            cpu_pct: self.cpu_pct,
            mem_pct: self.mem_pct,
            gpu_util: hottest(self.gpus.iter().filter_map(|g| g.util), 100.0),
            gpu_temp: hottest(self.gpus.iter().filter_map(|g| g.temp), 200.0),
            power_w: self.power_w,
            disk_mbps: self.disk_mbps,
            net_mbps: self.net_mbps,
        }
    }

    /// Two Linux counter samples. A reset or a missing counter is a gap.
    fn linux(bytes: &[u8]) -> Option<Self> {
        fn counters(line: &str) -> Option<[f64; 7]> {
            line.split_ascii_whitespace()
                .map(str::parse)
                .collect::<Result<Vec<_>, _>>()
                .ok()?
                .try_into()
                .ok()
        }
        let mut rows = std::str::from_utf8(bytes).ok()?.lines();
        let a = counters(rows.next()?)?;
        let b = counters(rows.next()?)?;
        let elapsed = b[0] - a[0];
        let ticks = b[1] - a[1];
        let rate = |i: usize| {
            (elapsed > 0.0 && a[i] >= 0.0 && b[i] >= a[i]).then(|| (b[i] - a[i]) / elapsed / 1e6)
        };
        Some(Self {
            cpu_pct: (ticks > 0.0 && b[2] >= a[2]).then(|| 100.0 * (1.0 - (b[2] - a[2]) / ticks)),
            mem_pct: (b[3] > 0.0 && b[4] >= 0.0).then(|| 100.0 * (1.0 - b[4] / b[3])),
            disk_mbps: rate(5),
            net_mbps: rate(6),
            ..Self::default()
        })
    }
}

#[derive(Debug, Clone)]
struct Host {
    name: String,
    stamp: u64,
    current: Snapshot,
    counts: Option<Counts>,
    counts_stamp: u64,
    recorded: BTreeMap<u64, Slot>,
    samples: VecDeque<Slot>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Batch {
    label: String,
    hosts: Vec<Host>,
    error: Option<&'static str>,
    linux: bool,
    skipped: usize,
}

impl Batch {
    fn decode(label: String, bytes: &[u8]) -> Self {
        let mut batch = Self {
            label,
            ..Self::default()
        };
        let mut fields = bytes.split(|b| *b == 0);
        for _ in 0..16 {
            let Some(raw) = fields.next().filter(|s| !s.is_empty()) else {
                break;
            };
            let (Some(stamp), Some(frame), Some(history)) =
                (fields.next(), fields.next(), fields.next())
            else {
                batch.skipped += 1;
                break;
            };
            let name = std::str::from_utf8(raw).unwrap_or_default();
            let Ok(stamp) = std::str::from_utf8(stamp)
                .unwrap_or_default()
                .parse::<u64>()
            else {
                batch.skipped += 1;
                continue;
            };
            let linux = name == "@linux";
            let current = if linux {
                Snapshot::linux(frame).map(|s| (s, None))
            } else if name.len() <= 16
                && !name.starts_with('.')
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                serde_json::from_slice::<Frame>(frame)
                    .ok()
                    .filter(|f| f.v == 1)
                    .map(|f| {
                        (
                            f.snapshot,
                            f.activity.and_then(|v| serde_json::from_value(v).ok()),
                        )
                    })
            } else {
                None
            };
            let Some((current, counts)) = current else {
                batch.skipped += 1;
                continue;
            };
            let recorded = history
                .split(|b| *b == b'\n')
                .filter_map(|row| serde_json::from_slice::<Slot>(row).ok())
                .filter(|r| r.v == 1 && r.secs == SLOT && r.t % SLOT == 0)
                .map(|r| (r.t, r))
                .collect();
            batch.linux |= linux;
            batch.hosts.push(Host {
                name: if linux {
                    "Linux host".into()
                } else {
                    name.into()
                },
                stamp,
                current,
                counts,
                counts_stamp: stamp,
                recorded,
                samples: VecDeque::new(),
            });
        }
        if batch.hosts.is_empty() {
            batch.error =
                Some("No usable readings. Check the Systemscape telemetry directory on this host.");
        }
        batch
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Panels {
    batch: Batch,
    pub(super) flat: bool,
    selected: usize,
    start: Option<Instant>,
}

impl Panels {
    pub(super) fn failed(&self) -> bool {
        self.batch.error.is_some()
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "binary navigation direction"
    )]
    pub(super) fn cycle(&mut self, forward: bool) {
        let n = self.batch.hosts.len().max(1);
        self.selected = (self.selected + if forward { 1 } else { n - 1 }) % n;
    }

    pub(super) fn update(&mut self, mut next: Batch) {
        if next.error.is_some() && !self.batch.hosts.is_empty() {
            self.batch.error = next.error;
            return;
        }
        self.start.get_or_insert_with(Instant::now);
        let old_name = self.batch.hosts.get(self.selected).map(|h| &h.name);
        self.selected = old_name
            .and_then(|name| next.hosts.iter().position(|h| &h.name == name))
            .unwrap_or_else(|| {
                next.hosts
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, h)| h.stamp)
                    .map_or(0, |(i, _)| i)
            });
        for host in &mut next.hosts {
            if let Some(old) = self
                .batch
                .hosts
                .iter_mut()
                .find(|h| h.name == host.name && h.stamp <= host.stamp)
            {
                host.samples = std::mem::take(&mut old.samples);
                if host.counts.is_none() && host.stamp.saturating_sub(old.counts_stamp) <= STALE {
                    host.counts = old.counts.take();
                    host.counts_stamp = old.counts_stamp;
                }
            }
            if host.samples.back().is_none_or(|s| s.t != host.stamp) {
                host.samples.push_back(host.current.sample(host.stamp));
                if host.samples.len() > WINDOW {
                    host.samples.pop_front();
                }
            }
        }
        self.batch = next;
    }

    pub(super) fn lines(&self, screen: Screen, depth: ColorDepth) -> Vec<Line<'static>> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.render(screen, depth, now)
    }

    fn render(&self, screen: Screen, depth: ColorDepth, now: u64) -> Vec<Line<'static>> {
        let batch = &self.batch;
        if batch.label.is_empty() {
            return vec![Line::raw("Reading hardware…")];
        }
        let source = if batch.linux {
            "Linux counters"
        } else {
            "Systemscape"
        };
        let mut lines = vec![Line::styled(
            format!(" {source}  /  {}", batch.label),
            depth.fg(palette::MUTED),
        )];
        if let Some(message) = batch.error {
            lines.push(Line::raw(message));
        }
        if batch.skipped > 0 {
            lines.push(Line::raw(format!(
                " Unreadable frames skipped: {}",
                batch.skipped
            )));
        }
        if batch.linux {
            lines.push(Line::raw(
                " No federation feed here. Use --telemetry-ssh with a telemetry receiver.",
            ));
        }
        for host in batch
            .hosts
            .iter()
            .cycle()
            .skip(self.selected)
            .take(batch.hosts.len())
        {
            let age = now.saturating_sub(host.stamp);
            let (state, colour) = if host.stamp > now.saturating_add(30) {
                ("CLOCK SKEW".to_owned(), palette::HORIZON)
            } else if age >= 86400 {
                (
                    format!("STALE · {}d {}h ago", age / 86400, age / 3600 % 24),
                    palette::HORIZON,
                )
            } else if age > STALE {
                (format!("STALE · {} min ago", age / 60), palette::HORIZON)
            } else {
                (format!("{age}s ago"), palette::STRATUM_BOTTOM)
            };
            lines.push(Line::raw(""));
            lines.push(Line::styled(
                format!(" ◆ {:<16}  {state}", host.name),
                depth.fg(colour).add_modifier(Modifier::BOLD),
            ));
            if screen == Screen::System {
                host.system(&mut lines, depth);
            } else {
                host.activity(&mut lines, depth, now);
            }
        }
        lines
    }
}

fn value(v: Option<f64>, max: f64, unit: &str) -> String {
    bounded(v, max).map_or_else(|| "-".to_owned(), |v| format!("{v:.1}{unit}"))
}

fn gauge(label: &str, percentage: Option<f64>, colour: Rgb, depth: ColorDepth) -> Line<'static> {
    let mut spans = vec![Span::raw(format!(
        "   {label:<9} {:>7}   ",
        value(percentage, 100.0, "%")
    ))];
    for i in 0..32 {
        let filled = bounded(percentage, 100.0).is_some_and(|p| p * 32.0 > f64::from(i) * 100.0);
        spans.push(if filled {
            Span::styled("█", depth.fg(colour))
        } else {
            Span::styled("·", depth.fg(palette::MUTED))
        });
    }
    Line::from(spans)
}

impl Host {
    fn system(&self, lines: &mut Vec<Line<'static>>, depth: ColorDepth) {
        let s = &self.current;
        let temp = hottest(s.pkg.iter().copied().chain(s.core_max), 200.0);
        let mut cpu = gauge("CPU", s.cpu_pct, palette::STRATUM_BOTTOM, depth);
        cpu.spans
            .push(Span::raw(format!("  {}", value(temp, 200.0, "°C"))));
        lines.push(cpu);
        lines.push(gauge("Memory", s.mem_pct, palette::HORIZON, depth));
        for (i, gpu) in s.gpus.iter().take(16).enumerate() {
            let mut line = gauge(&format!("GPU {i}"), gpu.util, palette::STRATUM_MID, depth);
            line.spans
                .push(Span::raw(format!("  {}", value(gpu.temp, 200.0, "°C"))));
            lines.push(line);
            let used = bounded(gpu.used_gib, 1e6);
            let total = bounded(gpu.total_gib, 1e6);
            let mut vram = gauge(
                "VRAM",
                used.zip(total)
                    .and_then(|(u, t)| (t > 0.0).then(|| u / t * 100.0)),
                palette::HORIZON,
                depth,
            );
            vram.spans.push(Span::raw(format!(
                "  {}/{}",
                value(used, 1e6, ""),
                value(total, 1e6, " GiB")
            )));
            lines.push(vram);
        }
        lines.push(Line::raw(format!(
            "   Disk  {:>12}    Network  {:>12}",
            value(s.disk_mbps, 1e7, " MB/s"),
            value(s.net_mbps, 1e7, " MB/s")
        )));
        if s.power_w.is_some() || s.nvme.is_some() {
            lines.push(Line::raw(format!(
                "   Power {:>12}    NVMe     {:>12}",
                value(s.power_w, 1e5, " W"),
                value(s.nvme, 200.0, "°C")
            )));
        }
    }

    fn recent_counts(&self, now: u64) -> Option<&Counts> {
        self.counts.as_ref().filter(|_| {
            self.counts_stamp <= now.saturating_add(30)
                && now.saturating_sub(self.counts_stamp) <= STALE
        })
    }

    fn activity(&self, lines: &mut Vec<Line<'static>>, depth: ColorDepth, now: u64) {
        if let Some(c) = self.recent_counts(now) {
            lines.push(Line::raw(format!(
                "   Sessions ({}s ago)  {} active  {} error  {} stuck",
                now.saturating_sub(self.counts_stamp),
                c.active,
                c.error,
                c.stuck
            )));
            let display = |count: Option<u32>| count.map_or_else(|| "-".into(), |v| v.to_string());
            lines.push(Line::raw(format!(
                "   Today UTC (retained)  {} tools  {} failures",
                display(c.tools),
                display(c.failures)
            )));
        } else {
            lines.push(Line::raw(
                "   No session counts in this frame. Showing hardware activity.",
            ));
        }
        let end = now / SLOT * SLOT;
        let slots: Vec<_> = (1..=u64::try_from(WINDOW).unwrap_or(48))
            .rev()
            .map(|i| {
                end.checked_sub(i * SLOT)
                    .and_then(|t| self.recorded.get(&t))
            })
            .collect();
        if slots.iter().any(Option::is_some) {
            lines.push(Line::raw(
                "   Last 2h · 150s peaks, mean power · gaps are blank",
            ));
            chart(lines, depth, &slots);
        }
        lines.push(Line::raw(format!(
            "   Recent samples · {} of {WINDOW} · newest on right",
            self.samples.len()
        )));
        let samples: Vec<_> = self.samples.iter().map(Some).collect();
        chart(lines, depth, &samples);
    }
}

fn chart(lines: &mut Vec<Line<'static>>, depth: ColorDepth, rows: &[Option<&Slot>]) {
    let mut series =
        |label: &str, read: fn(&Slot) -> Option<f64>, limit: f64, unit: &str, colour: Rgb| {
            let data: Vec<_> = rows
                .iter()
                .map(|r| bounded(r.and_then(read), limit))
                .collect();
            let Some(peak) = data.iter().flatten().copied().reduce(f64::max) else {
                return;
            };
            let upper = if unit == "%" { 100.0 } else { peak.max(1.0) };
            let spark: String = data
                .iter()
                .map(|v| match v {
                    None => ' ',
                    Some(v) if *v == 0.0 => '·',
                    Some(v) => ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█']
                        .into_iter()
                        .zip(1..=8)
                        .find(|(_, i)| *v * 8.0 <= upper * f64::from(*i))
                        .map_or('█', |(ch, _)| ch),
                })
                .collect();
            lines.push(Line::from(vec![
                Span::raw(format!("   {label:<8}")),
                Span::styled(format!("{spark:>48}"), depth.fg(colour)),
                Span::raw(format!("  max {peak:.1}{unit}")),
            ]));
        };
    series("CPU", |s| s.cpu_pct, 100.0, "%", palette::STRATUM_BOTTOM);
    series("Memory", |s| s.mem_pct, 100.0, "%", palette::HORIZON);
    series("GPU", |s| s.gpu_util, 100.0, "%", palette::STRATUM_MID);
    series("GPU °C", |s| s.gpu_temp, 200.0, "°C", palette::EDGE);
    series(
        "Disk",
        |s| s.disk_mbps,
        1e7,
        " MB/s",
        palette::STRATUM_BOTTOM,
    );
    series("Network", |s| s.net_mbps, 1e7, " MB/s", palette::HORIZON);
    series("Power", |s| s.power_w, 1e5, "W", palette::STRATUM_TOP);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"v":1,"snapshot":{"cpu_pct":35,"mem_pct":60,"pkg":[42,48],"gpus":[{"util":72,"temp":64,"used_gib":2.5,"total_gib":10}],"power_w":124,"gpu_apps":[{"name":"private process"}]}}"#;

    fn frame(name: &str, stamp: u64, history: &str) -> String {
        format!("{name}\0{stamp}\0{SAMPLE}\0{history}\0")
    }

    fn show(panels: &Panels, screen: Screen) -> String {
        panels
            .render(screen, ColorDepth::None, 9000)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn system_handles_missing_sensors_and_rejects_control_characters() {
        let wire = format!(
            "{}{}{}{}",
            frame("alpha", 8998, ""),
            frame("old", 100, ""),
            frame("bad\x1b", 8998, ""),
            "new\x009900\0{\"v\":1,\"snapshot\":{\"cpu_pct\":-1,\"mem_pct\":220}}\0\0"
        );
        let mut panels = Panels::default();
        panels.update(Batch::decode("example".into(), wire.as_bytes()));
        let text = show(&panels, Screen::System);
        for expected in [
            "alpha",
            "2s ago",
            "STALE",
            "CLOCK SKEW",
            "GPU 0",
            "64.0°C",
            "48.0°C",
            "2.5/10.0 GiB",
            "124.0 W",
            "skipped: 1",
            "-",
        ] {
            assert!(text.contains(expected), "{text}");
        }
        for bad in ["private process", "\x1b", "220.0%", "-1.0%"] {
            assert!(!text.contains(bad), "{text}");
        }
    }

    #[test]
    fn history_has_real_gaps_and_does_not_resample_the_same_frame() {
        let history = r#"partial
{"v":1,"t":8550,"secs":150,"cpu_pct":99}
{"v":1,"t":8550,"secs":150,"cpu_pct":50}
{"v":2,"t":8700,"secs":150,"cpu_pct":80}
{"v":1,"t":8850,"secs":150,"cpu_pct":0}
{"v":1,"t":9000,"secs":150,"cpu_pct":90}
{"v":1,"t":0,"secs":150,"cpu_pct":95}"#;
        let mut panels = Panels::default();
        for t in [8998, 8998, 8999] {
            panels.update(Batch::decode(
                "example".into(),
                frame("a", t, history).as_bytes(),
            ));
        }
        let text = show(&panels, Screen::Activity);
        assert!(text.contains("▄ ·  max 50.0%"), "{text}");
        assert!(text.contains("2 of 48"), "{text}");
        for t in 9000..9100 {
            panels.update(Batch::decode(
                "example".into(),
                frame("a", t, "").as_bytes(),
            ));
        }
        assert_eq!(panels.batch.hosts[0].samples.len(), WINDOW);
    }

    #[test]
    fn a_failed_read_preserves_the_last_frame_and_recovery_keeps_the_window() {
        let mut panels = Panels::default();
        panels.update(Batch::decode(
            "example".into(),
            frame("alpha", 8980, "").as_bytes(),
        ));
        panels.update(Batch::decode("example".into(), b""));
        assert!(panels.failed());
        let text = show(&panels, Screen::System);
        assert!(text.contains("No usable") && text.contains("35.0%"));
        panels.update(Batch::decode(
            "example".into(),
            frame("alpha", 8990, "").as_bytes(),
        ));
        assert!(!panels.failed());
        assert!(show(&panels, Screen::Activity).contains("2 of 48"));
    }

    #[test]
    fn bad_optional_activity_keeps_hardware_and_last_counts_until_stale() {
        let mut panels = Panels::default();
        for (stamp, counts) in [
            (8840, r#"{"active":3,"error":1,"stuck":0}"#),
            (8990, r#"{"active":"bad"}"#),
        ] {
            let wire = frame("test", stamp, "")
                .replace(r#""v":1"#, &format!(r#""v":1,"activity":{counts}"#));
            panels.update(Batch::decode("receiver".into(), wire.as_bytes()));
        }
        assert!(show(&panels, Screen::System).contains("35.0%"));
        assert!(show(&panels, Screen::Activity).contains("160s ago)  3 active"));
        assert!(panels.batch.hosts[0].recent_counts(9300).is_none());
    }

    #[test]
    fn linux_fallback_uses_deltas_not_totals() {
        let snapshot = Snapshot::linux(
            b"101 120 40 500 50 3000000 4000000\n102 220 100 500 100 5000000 4500000\n",
        )
        .unwrap();
        assert_eq!(snapshot.cpu_pct, Some(40.0));
        assert_eq!(snapshot.mem_pct, Some(80.0));
        assert_eq!(snapshot.disk_mbps, Some(2.0));
        assert_eq!(snapshot.net_mbps, Some(0.5));
        assert!(Snapshot::linux(b"truncated").is_none());
        let missing = Snapshot::linux(b"1 50 25 80 -1 -1 300\n2 80 45 80 -1 -1 200\n").unwrap();
        assert_eq!(missing.mem_pct, None);
        assert_eq!(missing.disk_mbps, None);
        assert_eq!(missing.net_mbps, None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reader_collects_only_regular_named_frames_and_their_history() {
        use std::fs::write;
        use std::os::unix::fs::symlink;
        use std::process::Command;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let script = include_str!("hardware.sh")
            .replace("dir=/var/lib/stratum-telemetry", "dir=.")
            .replace("[ -d /run/telemetry ] && dir=/run/telemetry", "");
        let read = || {
            let output = Command::new("/bin/sh")
                .args(["-c", &script])
                .current_dir(path)
                .output()
                .unwrap();
            assert!(output.status.success());
            Batch::decode("test".into(), &output.stdout)
        };
        let linux = read();
        assert!(linux.linux);
        assert!(linux.hosts[0].current.mem_pct.is_some());
        write(path.join("a.json"), SAMPLE).unwrap();
        write(path.join("b.json"), SAMPLE).unwrap();
        write(path.join("bad name.json"), SAMPLE).unwrap();
        symlink("a.json", path.join("link.json")).unwrap();
        write(
            path.join("a.history.jsonl"),
            format!(
                "{}\n{{\"v\":1,\"t\":150,\"secs\":150,\"cpu_pct\":52}}\n",
                "x".repeat(20000)
            ),
        )
        .unwrap();
        symlink("a.history.jsonl", path.join("b.history.jsonl")).unwrap();
        let feed = read();
        assert!(!feed.linux);
        assert_eq!(feed.hosts.len(), 2);
        assert_eq!(feed.hosts[0].recorded[&150].cpu_pct, Some(52.0));
        assert!(feed.hosts[1].recorded.is_empty());
    }

    #[test]
    fn v1_only_and_host_count_is_bounded() {
        let wire = frame("a", 100, "").repeat(32);
        assert_eq!(
            Batch::decode("example".into(), wire.as_bytes()).hosts.len(),
            16
        );
        let bad = wire.replace("\"v\":1", "\"v\":2");
        assert!(Batch::decode("example".into(), bad.as_bytes())
            .error
            .is_some());
    }
}
