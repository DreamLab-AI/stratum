use std::f64::consts::TAU;
pub(super) type Point = (f64, f64);
pub(super) const CLEAR: usize = usize::MAX;
const COLORS: [u8; 19] = [
    60, 67, 75, 80, 122, 183, 222, 231, 24, 67, 130, 94, 114, 80, 222, 208, 230, 211, 231,
];
pub(super) fn paint(i: usize) -> String {
    format!("\x1b[38;5;{}m", COLORS[i])
}

pub(super) struct Canvas {
    w: usize,
    h: usize,
    pixels: Vec<usize>,
    tags: Vec<Option<(usize, usize, String)>>,
    pub(super) scale: f64,
}
impl Canvas {
    pub(super) fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            pixels: vec![CLEAR; 8 * w * h],
            tags: vec![None; h],
            scale: (w as f64 * 0.81).min(h as f64 * 1.87),
        }
    }
    fn pixel(&mut self, x: f64, y: f64, ink: usize) {
        let (x, y) = (x.round() + self.w as f64, y.round() + 2. * self.h as f64);
        if x >= 0. && x < (2 * self.w) as f64 && y >= 0. && y < (4 * self.h) as f64 {
            self.pixels[y as usize * 2 * self.w + x as usize] = ink;
        }
    }
    pub(super) fn dot(&mut self, (x, y): Point, ink: usize) {
        self.pixel(x * self.scale, y * self.scale, ink);
    }
    pub(super) fn ring(&mut self, (x, y): Point, r: f64, ink: usize) {
        let n = (TAU * r * self.scale).max(12.).ceil();
        for i in 0..n as usize {
            let a = TAU * i as f64 / n;
            self.dot((x + r * a.cos(), y + r * a.sin()), ink);
        }
    }
    pub(super) fn tag(&mut self, (x, y): Point, ink: usize, name: &str) {
        let edge = 1.12 * x.signum();
        let end = f64::midpoint(self.w as f64, edge * self.scale);
        let row = ((2. * self.h as f64 + y * self.scale) / 4.) as usize;
        let name: String = name.to_ascii_uppercase().chars().take(14).collect();
        if end.min(self.w as f64 - end) < name.len() as f64 + 2. {
            return;
        }
        let col = if x > 0. {
            end as usize + 2
        } else {
            end as usize - name.len() - 1
        };
        if let Some(slot) = self.tags.iter_mut().skip(row).find(|v| v.is_none()) {
            *slot = Some((col, ink, name));
            for i in 0..=60 {
                self.dot((x + (edge - x) * f64::from(i) / 60., y), 1);
            }
        }
    }
    pub(super) fn lines(&self) -> Vec<String> {
        let masks = [[1, 2, 4, 64], [8, 16, 32, 128]];
        (0..self.h)
            .map(|row| {
                let mut line = String::new();
                let mut prev = CLEAR;
                let mut col = 0;
                while col < self.w {
                    if let Some((start, ink, name)) = &self.tags[row] {
                        if *start == col && !name.is_empty() {
                            line.push_str(&paint(*ink));
                            line.push_str(name);
                            prev = *ink;
                            col += name.len();
                            continue;
                        }
                    }
                    let (mut bits, mut ink) = (0, 0);
                    for (dx, column) in masks.iter().enumerate() {
                        for (dy, bit) in column.iter().enumerate() {
                            let x = 2 * col + dx;
                            let y = 4 * row + dy;
                            let color = self.pixels[y * 2 * self.w + x];
                            if color == CLEAR
                                || (matches!(color, 8 | 10) && (x + 2 * y) % 5 != 0)
                                || (color == 11 && (x + y) % 3 != 0)
                            {
                                continue;
                            }
                            bits |= bit;
                            ink = ink.max(color);
                        }
                    }
                    if bits == 0 {
                        line.push(' ');
                    } else {
                        if ink != prev {
                            line.push_str(&paint(ink));
                            prev = ink;
                        }
                        line.push(char::from_u32(0x2800 + bits).unwrap_or(' '));
                    }
                    col += 1;
                }
                line.truncate(line.trim_end().len());
                line
            })
            .collect()
    }
    /// Sample Catmull-Rom segments, pairing scanline crossings for closed fills.
    pub(super) fn path(&mut self, ink: usize, points: &[Point], fill: Option<usize>) {
        let n = points.len();
        let mut edge = Vec::new();
        let closed = fill.is_some();
        for i in 0..if closed { n } else { n - 1 } {
            let a = points[if closed {
                (i + n - 1) % n
            } else {
                i.saturating_sub(1)
            }];
            let b = points[i];
            let c = points[(i + 1) % n];
            let d = points[if closed {
                (i + 2) % n
            } else {
                (i + 2).min(n - 1)
            }];
            let steps =
                (self.scale * 1.6 * (b.0 - c.0).abs().max((b.1 - c.1).abs())).max(3.) as usize;
            for j in 0..=steps {
                let u = j as f64 / steps as f64;
                let v = 1. - u;
                let interp = |a: f64, b: f64, c: f64, d: f64| {
                    self.scale
                        * (-a * u * v * v / 2.
                            + b * v * (1. + u - 1.5 * u * u)
                            + c * u * (1. + v - 1.5 * v * v)
                            - d * v * u * u / 2.)
                };
                edge.push((interp(a.0, b.0, c.0, d.0), interp(a.1, b.1, c.1, d.1)));
            }
        }
        if let Some(color) = fill {
            let mut rows = vec![Vec::new(); self.h * 4];
            let mid = 2 * i32::try_from(self.h).expect("viewport capped at 50 rows");
            for pair in edge.windows(2) {
                let (x, y) = pair[0];
                let (xx, yy) = pair[1];
                for row in (y.min(yy).round() as i32).max(-mid)..(y.max(yy).round() as i32).min(mid)
                {
                    let at = x + (xx - x) * (f64::from(row) + 0.5 - y) / (yy - y);
                    rows[(row + mid) as usize].push(at.round() as i32);
                }
            }
            for (row, xs) in rows.iter_mut().enumerate() {
                xs.sort_unstable();
                for pair in xs.as_chunks::<2>().0 {
                    for x in pair[0]..pair[1] {
                        self.pixel(f64::from(x), row as f64 - f64::from(mid), color);
                    }
                }
            }
        }
        for (x, y) in edge {
            self.pixel(x, y, ink);
        }
    }
    pub(super) fn oval(&mut self, ink: usize, (x, y): Point, a: f64, b: f64, fill: usize) {
        let pts: [Point; 8] = std::array::from_fn(|i| {
            let angle = i as f64 * TAU / 8.;
            (x + a * angle.cos(), y + b * angle.sin())
        });
        self.path(ink, &pts, Some(fill));
    }
}
