//! Systemscape-style telemetry ridges and activity districts. Gemini projects
//! the mesh onto a 2x supersampled surface. Ratatui owns all terminal output.

use gemini_engine::{
    core::{CanDraw, Canvas, ColChar, Colour, Modifier, Vec2D},
    mesh3d::{Face, Mesh3D, Transform3D, Vec3D},
    view3d::Viewport,
};
use ratatui::{
    layout::Rect,
    text::Line,
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use super::{
    bounded, palette, value, ColorDepth, Host, Panels, Rgb, Screen, Slot, SystemTime, SLOT, STALE,
    UNIX_EPOCH,
};

const SKY: Rgb = Rgb(9, 8, 26);
const MINT: Rgb = Rgb(75, 239, 167);
const GOLD: Rgb = Rgb(255, 191, 81);
const RED: Rgb = Rgb(255, 87, 111);
const BLUE: Rgb = Rgb(98, 148, 255);

struct Surface {
    stride: usize,
    pixels: Vec<Rgb>,
}

impl Canvas for Surface {
    fn plot(&mut self, pos: Vec2D, ch: ColChar) {
        if let (Ok(x), Ok(y), Modifier::Colour(c)) =
            (usize::try_from(pos.x), usize::try_from(pos.y), ch.modifier)
        {
            if x < self.stride && y < self.pixels.len() / self.stride {
                self.pixels[y * self.stride + x] = Rgb(c.r, c.g, c.b);
            }
        }
    }
}

impl Surface {
    fn sample(&self, i: usize) -> Rgb {
        let row = |start| palette::mix(self.pixels[start], self.pixels[start + 1], 1, 2);
        palette::mix(row(i), row(i + self.stride), 1, 2)
    }

    fn draw(frame: &mut Frame<'_>, area: Rect, depth: ColorDepth, mesh: Mesh3D, time: f64) {
        let (w, h) = (area.width * 2, area.height * 4);
        let mut surface = Self {
            stride: usize::from(w),
            pixels: Vec::with_capacity(usize::from(w) * usize::from(h)),
        };
        for y in 0..h {
            let shade = palette::mix(SKY, Rgb(37, 22, 71), u32::from(y), u32::from(h));
            surface
                .pixels
                .extend(std::iter::repeat_n(shade, usize::from(w)));
        }
        // Fixed world bounds. The camera always stays well outside the mesh.
        let aspect = f64::from(h) / f64::from(w);
        let radius = 48.0 * aspect.max(1.0) * (0.48 / aspect).max(1.0);
        let yaw = 0.18 + 0.12 * (time * 0.16).sin();
        let centre = Vec3D::new(0., 3., 0.);
        let eye =
            centre + radius * Vec3D::new(yaw.sin(), 0.84 + 0.045 * (time * 0.19).sin(), yaw.cos());
        let mut view = Viewport::new(
            Transform3D::look_at_lh(eye, centre, Vec3D::NEG_Y),
            56.,
            Vec2D::new(i64::from(w / 2), i64::from(h / 2)),
        );
        view.character_width_multiplier = 1.;
        view.objects.push(mesh);
        view.draw_to(&mut surface);
        for y in 0..area.height {
            for x in 0..area.width {
                let i = usize::from(y) * 4 * surface.stride + usize::from(x) * 2;
                let top = surface.sample(i);
                let bottom = surface.sample(i + 2 * surface.stride);
                let cell = &mut frame.buffer_mut()[(area.x + x, area.y + y)];
                cell.set_char('▀').set_style(depth.fg(top));
                if let Some(bg) = depth.paint(bottom) {
                    cell.set_bg(bg);
                }
            }
        }
    }
}

/// A solid segment, with two independently measured heights. Newer is on
/// the right (-X in the camera's left-handed coordinates).
fn segment(mesh: &mut Mesh3D, x: [f64; 2], z: [f64; 2], heights: [f64; 2], tint: Rgb) {
    let base = mesh.vertices.len();
    for (edge, y) in x.into_iter().zip(heights) {
        for height in [y, 0.] {
            for depth in z {
                mesh.vertices.push(Vec3D::new(edge, height, depth));
            }
        }
    }
    for (indices, brightness) in [
        ([2, 3, 1, 0], 48),
        ([4, 5, 7, 6], 42),
        ([1, 3, 7, 5], 67),
        ([0, 1, 5, 4], 100),
    ] {
        let Rgb(red, green, blue) = palette::mix(SKY, tint, brightness, 100);
        mesh.faces.push(Face::new(
            indices.into_iter().map(|i: usize| base + i).collect(),
            ColChar::SOLID.with_mod(Modifier::Colour(Colour::rgb(red, green, blue))),
        ));
    }
}

fn ground() -> Mesh3D {
    let mut mesh = Mesh3D::new(Vec::new(), Vec::new());
    for i in -6..6 {
        for j in -2..2 {
            let x = f64::from(i) * 4.;
            let z = f64::from(j) * 4.;
            segment(
                &mut mesh,
                [x + 3.92, x],
                [z, z + 3.92],
                [0.; 2],
                if (i + j) % 2 == 0 {
                    Rgb(46, 33, 80)
                } else {
                    Rgb(58, 42, 101)
                },
            );
        }
    }
    mesh
}

struct Channel {
    label: String,
    tint: Rgb,
    read: fn(&Slot) -> Option<f64>,
    max: f64,
    unit: &'static str,
}

impl Host {
    fn channels(&self) -> Vec<Channel> {
        let mut list = Vec::new();
        let mut add = |name: &str, tint, read: fn(&Slot) -> Option<f64>, max, unit| {
            if self
                .samples
                .iter()
                .chain(self.recorded.values())
                .any(|r| bounded(read(r), max).is_some())
            {
                list.push(Channel {
                    label: name.into(),
                    tint,
                    read,
                    max,
                    unit,
                });
            }
        };
        add("CPU", palette::STRATUM_BOTTOM, |r| r.cpu_pct, 100., "%");
        add("Memory", BLUE, |r| r.mem_pct, 100., "%");
        add("GPU", MINT, |r| r.gpu_util, 100., "%");
        add("GPU temp", GOLD, |r| r.gpu_temp, 200., "°C");
        add("Disk", palette::HORIZON, |r| r.disk_mbps, 1e7, " MB/s");
        add(
            "Network",
            palette::STRATUM_MID,
            |r| r.net_mbps,
            1e7,
            " MB/s",
        );
        add("Power", RED, |r| r.power_w, 1e5, " W");
        list
    }

    fn ridges(
        &self,
        mesh: &mut Mesh3D,
        legend: &mut Vec<Line<'static>>,
        depth: ColorDepth,
        now: u64,
    ) -> &'static str {
        let channels = self.channels();
        let end = now / SLOT * SLOT;
        let mut history: Vec<_> = (1..=48)
            .rev()
            .map(|i| {
                end.checked_sub(i * SLOT)
                    .and_then(|t| self.recorded.get(&t))
            })
            .collect();
        let recorded = history.iter().any(Option::is_some);
        if recorded {
            history.push(self.samples.back());
        } else {
            history = self.samples.iter().map(Some).collect();
        }
        let len = u32::try_from(history.len()).unwrap_or(49).max(1);
        let step = 48. / f64::from(len);
        let lane = 16. / f64::from(u32::try_from(channels.len()).unwrap_or(7).max(1));
        for (idx, ch) in (0..).zip(channels) {
            let current = self.samples.back().and_then(ch.read);
            legend.push(Line::styled(
                format!(" ■ {:<8} {}", ch.label, value(current, ch.max, ch.unit)),
                depth.fg(ch.tint),
            ));
            let z = f64::from(idx) * lane - 8.;
            let normalise = |v: f64| match ch.unit {
                "%" | "°C" => v / 100.,
                " MB/s" => v.ln_1p() / 1001_f64.ln(),
                _ => v / 700.,
            };
            let mut last = None;
            for (i, row) in (0..).zip(&history) {
                let Some(v) = bounded(row.and_then(ch.read), ch.max) else {
                    last = None;
                    continue;
                };
                let x = 24. - f64::from(i) * step;
                let height = 0.22 + normalise(v).min(1.) * 6.;
                segment(
                    mesh,
                    [x, x - step],
                    [z, z + lane * 0.93],
                    [last.unwrap_or(height), height],
                    ch.tint,
                );
                last = Some(height);
            }
        }
        if recorded {
            "2h peaks + latest  /  gaps blank"
        } else {
            "recent samples  /  newest right"
        }
    }

    fn district(
        &self,
        mesh: &mut Mesh3D,
        legend: &mut Vec<Line<'static>>,
        depth: ColorDepth,
        now: u64,
    ) {
        let s = self.current.sample(self.stamp);
        let mut tower = |x: f64, z: f64, level: f64, tint| {
            segment(
                mesh,
                [x + 2.5, x - 2.5],
                [z - 2.5, z + 2.5],
                [0.3 + level.min(1.) * 10.; 2],
                tint,
            );
        };
        for (x, label, v, tint) in [
            (-1., "CPU", s.cpu_pct, palette::STRATUM_BOTTOM),
            (-9., "Memory", s.mem_pct, BLUE),
            (-17., "GPU", s.gpu_util, palette::STRATUM_MID),
        ] {
            if let Some(v) = bounded(v, 100.) {
                tower(x, 3., v / 100., tint);
                legend.push(Line::styled(
                    format!(" ■ {label:<9} {v:.1}%"),
                    depth.fg(tint),
                ));
            }
        }
        if let Some(c) = self.recent_counts(now) {
            legend.push(Line::raw(format!(
                "  SESSIONS  {}s ago",
                now.saturating_sub(self.counts_stamp)
            )));
            for (x, label, n, tint) in [
                (18., "Active", c.active, MINT),
                (11., "Error", c.error, RED),
                (4., "Stuck", c.stuck, GOLD),
            ] {
                tower(x, -3., f64::from(n).ln_1p() / 3., tint);
                legend.push(Line::styled(format!(" ■ {label:<9} {n}"), depth.fg(tint)));
            }
            legend.push(Line::raw("  TODAY UTC"));
            for (x, label, n, tint) in [
                (18., "Tools", c.tools, palette::STRATUM_TOP),
                (11., "Failures", c.failures, RED),
            ] {
                if let Some(n) = n {
                    tower(x, 3., f64::from(n).ln_1p() / 10., tint);
                    legend.push(Line::styled(format!(" ■ {label:<9} {n}"), depth.fg(tint)));
                }
            }
        } else {
            legend.extend([
                Line::raw(""),
                Line::raw("  Session counts"),
                Line::raw("  unavailable"),
            ]);
        }
    }
}

impl Panels {
    pub(in crate::tui) fn draw_3d(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        screen: Screen,
        depth: ColorDepth,
    ) -> bool {
        if self.flat
            || depth == ColorDepth::None
            || self.failed()
            || area.width < 80
            || area.height < 18
        {
            return false;
        }
        let Some(host) = self.batch.hosts.get(self.selected) else {
            return false;
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let age = now.saturating_sub(host.stamp);
        let health = if host.stamp > now + 30 {
            "CLOCK SKEW"
        } else if age > STALE {
            "STALE"
        } else {
            ""
        };
        let block = Block::default().borders(Borders::ALL).title(screen.title());
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let mut mesh = ground();
        let mut legend = vec![Line::raw("  NOW")];
        let mode = if screen == Screen::System {
            host.ridges(&mut mesh, &mut legend, depth, now)
        } else {
            host.district(&mut mesh, &mut legend, depth, now);
            if host.recent_counts(now).is_some() {
                "load %  /  log counts"
            } else {
                "hardware load  /  no agent counts"
            }
        };
        let source = if self.batch.linux {
            "Linux counters"
        } else {
            "Systemscape"
        };
        let name = format!(
            " ◆ {}  {health} {age}s   [{}/{}]  {source} / {}",
            host.name,
            self.selected + 1,
            self.batch.hosts.len(),
            self.batch.label
        );
        frame.render_widget(
            Paragraph::new(name).style(depth.fg(if health.is_empty() {
                palette::EDGE
            } else {
                GOLD
            })),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        let w = (inner.width - 24).min(240);
        let h = (inner.height - 3).min(70);
        let art = Rect::new(inner.x, inner.y + 1, w, h);
        Surface::draw(
            frame,
            art,
            depth,
            mesh,
            self.start.map_or(0., |t| t.elapsed().as_secs_f64()),
        );
        frame.render_widget(Paragraph::new(legend), Rect::new(art.right(), art.y, 24, h));
        let names = self
            .batch
            .hosts
            .iter()
            .map(|h| {
                if h.name == host.name {
                    format!("[{}]", h.name)
                } else if now.saturating_sub(h.stamp) > STALE {
                    format!("{} STALE", h.name)
                } else {
                    h.name.clone()
                }
            })
            .collect::<Vec<_>>()
            .join("  ");
        frame.render_widget(
            Paragraph::new(format!(" {mode}    f:detail   [ ]:host\n {names}"))
                .style(depth.fg(palette::HORIZON)),
            Rect::new(inner.x, inner.bottom() - 2, inner.width, 2),
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::hardware::Batch;
    use ratatui::{backend::TestBackend, style::Color, Terminal};

    #[test]
    fn both_scenes_paint_measured_colours_and_flat_mode_skips_the_mesh() {
        let mut panels = Panels::default();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let sample = r#"{"v":1,"snapshot":{"cpu_pct":67,"mem_pct":82,"gpus":[{"temp":68,"util":50}],"power_w":470},"activity":{"active":8,"error":2,"stuck":1,"tools":371,"failures":5}}"#;
        let wire = format!("test\0{now}\0{sample}\0\0");
        panels.update(Batch::decode("receiver".into(), wire.as_bytes()));
        for (width, height) in [(80, 18), (128, 33)] {
            for screen in [Screen::System, Screen::Activity] {
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                terminal
                    .draw(|f| assert!(panels.draw_3d(f, f.area(), screen, ColorDepth::True)))
                    .unwrap();
                let buf = terminal.backend().buffer();
                let colour = if screen == Screen::System {
                    palette::STRATUM_BOTTOM
                } else {
                    MINT
                };
                let target = Color::Rgb(colour.0, colour.1, colour.2);
                assert!(
                    buf.content()
                        .iter()
                        .any(|c| c.symbol() == "▀" && (c.fg == target || c.bg == target)),
                    "{screen:?}"
                );
                let text = buf
                    .content()
                    .iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>();
                assert!(text.contains("67.0%") && text.contains("receiver"));
                if screen == Screen::Activity {
                    assert!(text.contains("371"));
                }
                panels.flat = true;
                terminal
                    .draw(|f| assert!(!panels.draw_3d(f, f.area(), screen, ColorDepth::True)))
                    .unwrap();
                panels.flat = false;
            }
        }
    }
}
