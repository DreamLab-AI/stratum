//! The one palette of the terminal interface: the start-up splash and the
//! tab chrome both take every brand colour from here, and no draw code holds a
//! colour literal of its own.
//!
//! A colour is stored once, as true colour ([`Rgb`]). [`ColorDepth::paint`]
//! turns it into what the terminal can show: the colour itself, the nearest of
//! the 256 indexed colours, the nearest of the 16 basic colours, or nothing.

use ratatui::style::{Color, Style};

/// A colour as red, green and blue, 0 to 255.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rgb(pub(crate) u8, pub(crate) u8, pub(crate) u8);

/// The `DreamLab` brand purple (the secondary motif of the splash).
///
/// PLACEHOLDER: this is `#7C3AED`, not a value read from the brand's site.
/// The site could not be reached when the splash was written, so the value is
/// to be confirmed against the brand. It is the only place the purple is
/// written; change it here.
pub(crate) const DREAMLAB_PURPLE: Rgb = Rgb(0x7C, 0x3A, 0xED);

/// Top stratum of the word: hot magenta.
pub(crate) const STRATUM_TOP: Rgb = Rgb(255, 43, 214);
/// Middle stratum of the word: purple.
pub(crate) const STRATUM_MID: Rgb = Rgb(139, 92, 246);
/// Bottom stratum of the word: cyan.
pub(crate) const STRATUM_BOTTOM: Rgb = Rgb(34, 211, 238);
/// The bright leading edge of the wipe and the glint.
pub(crate) const EDGE: Rgb = Rgb(247, 243, 255);
/// The bright horizon line.
pub(crate) const HORIZON: Rgb = Rgb(236, 110, 235);
/// The grid beneath the horizon, nearest the viewer.
pub(crate) const GRID_NEAR: Rgb = Rgb(120, 70, 190);
/// The grid beneath the horizon, nearest the horizon.
pub(crate) const GRID_FAR: Rgb = Rgb(58, 34, 100);
/// The thin rule under the tab bar and the frame lines of the chrome.
pub(crate) const RULE: Rgb = Rgb(99, 66, 170);
/// Unselected tabs and quiet text of the chrome.
pub(crate) const MUTED: Rgb = Rgb(140, 124, 186);

/// What the terminal can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorDepth {
    /// 24-bit colour.
    True,
    /// The 256 indexed colours.
    Indexed,
    /// The 16 basic colours.
    Basic,
    /// No colour at all (`NO_COLOR`).
    None,
}

impl ColorDepth {
    /// The depth from `COLORTERM` and `TERM`: true colour when `COLORTERM`
    /// says `truecolor` or `24bit`, 256 colours when `TERM` names them, else
    /// the 16 basic colours.
    pub(crate) fn from_env(colorterm: Option<&str>, term: Option<&str>) -> Self {
        let says =
            |v: Option<&str>, word: &str| v.is_some_and(|s| s.to_ascii_lowercase().contains(word));
        if says(colorterm, "truecolor") || says(colorterm, "24bit") {
            Self::True
        } else if says(term, "256color") {
            Self::Indexed
        } else {
            Self::Basic
        }
    }

    /// The colour to hand to ratatui for `rgb` at this depth. `None` for
    /// [`ColorDepth::None`].
    pub(crate) fn paint(self, rgb: Rgb) -> Option<Color> {
        match self {
            Self::True => Some(Color::Rgb(rgb.0, rgb.1, rgb.2)),
            Self::Indexed => Some(Color::Indexed(nearest_indexed(rgb))),
            Self::Basic => Some(nearest_basic(rgb)),
            Self::None => None,
        }
    }

    /// A foreground style in `rgb`, or the default style with no colour.
    pub(crate) fn fg(self, rgb: Rgb) -> Style {
        self.paint(rgb)
            .map_or_else(Style::default, |color| Style::default().fg(color))
    }
}

/// `a` moved `num / den` of the way to `b`.
pub(crate) fn mix(from: Rgb, to: Rgb, num: u32, den: u32) -> Rgb {
    let den = den.max(1);
    let num = num.min(den);
    let channel = |lo: u8, hi: u8| {
        let (lo, hi) = (i64::from(lo), i64::from(hi));
        let value = lo + (hi - lo) * i64::from(num) / i64::from(den);
        u8::try_from(value.clamp(0, 255)).unwrap_or(u8::MAX)
    };
    Rgb(
        channel(from.0, to.0),
        channel(from.1, to.1),
        channel(from.2, to.2),
    )
}

/// The colour of stratum `row` of `rows`: magenta at the top, through purple,
/// to cyan at the bottom.
pub(crate) fn stratum(row: u32, rows: u32) -> Rgb {
    let last = rows.saturating_sub(1).max(1);
    let row = row.min(last);
    // Two halves of a three-stop gradient.
    if row * 2 <= last {
        mix(STRATUM_TOP, STRATUM_MID, row * 2, last)
    } else {
        mix(STRATUM_MID, STRATUM_BOTTOM, row * 2 - last, last)
    }
}

const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];

fn dist(a: Rgb, b: Rgb) -> u32 {
    let d = |x: u8, y: u8| u32::from(x.abs_diff(y)).pow(2);
    d(a.0, b.0) + d(a.1, b.1) + d(a.2, b.2)
}

fn nearest_indexed(rgb: Rgb) -> u8 {
    let level = |v: u8| -> usize {
        (0..6)
            .min_by_key(|&i| u32::from(CUBE[i].abs_diff(v)))
            .unwrap_or(0)
    };
    let (red, green, blue) = (level(rgb.0), level(rgb.1), level(rgb.2));
    let cube = Rgb(CUBE[red], CUBE[green], CUBE[blue]);
    let mut best = (
        dist(rgb, cube),
        u8::try_from(16 + 36 * red + 6 * green + blue).unwrap_or(16),
    );
    for step in 0..24_u8 {
        let grey = 8 + 10 * step;
        let gap = dist(rgb, Rgb(grey, grey, grey));
        if gap < best.0 {
            best = (gap, 232 + step);
        }
    }
    best.1
}

const BASIC: [(Rgb, Color); 16] = [
    (Rgb(0, 0, 0), Color::Black),
    (Rgb(170, 0, 0), Color::Red),
    (Rgb(0, 170, 0), Color::Green),
    (Rgb(170, 85, 0), Color::Yellow),
    (Rgb(0, 0, 170), Color::Blue),
    (Rgb(170, 0, 170), Color::Magenta),
    (Rgb(0, 170, 170), Color::Cyan),
    (Rgb(170, 170, 170), Color::Gray),
    (Rgb(85, 85, 85), Color::DarkGray),
    (Rgb(255, 85, 85), Color::LightRed),
    (Rgb(85, 255, 85), Color::LightGreen),
    (Rgb(255, 255, 85), Color::LightYellow),
    (Rgb(85, 85, 255), Color::LightBlue),
    (Rgb(255, 85, 255), Color::LightMagenta),
    (Rgb(85, 255, 255), Color::LightCyan),
    (Rgb(255, 255, 255), Color::White),
];

fn nearest_basic(rgb: Rgb) -> Color {
    BASIC
        .iter()
        .min_by_key(|(c, _)| dist(rgb, *c))
        .map_or(Color::White, |(_, color)| *color)
}
