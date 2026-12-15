//! The start-up splash of `stratum tui` (TU50 to TU57).
//!
//! The picture is a pure function of the frame number, the area and the
//! colour depth ([`render`]): no clock, no randomness. [`play`] is the thin
//! driver that draws those frames at about 30 a second inside the interface's
//! own terminal guard, keeps the interface's work going, and gives way to a key
//! press, a quit key, a stop signal or an error from the node.

use std::io;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::backend::Backend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::{Frame, Terminal};

use super::palette::{self, ColorDepth, Rgb, DREAMLAB_PURPLE};
use super::Runner;
use crate::error::CliError;

/// Time between frames (about 30 a second).
pub(crate) const FRAME: Duration = Duration::from_millis(33);
/// Frames in the whole splash, the exit into the tabs included.
pub(crate) const FRAMES: u16 = 21;
/// The frame on which the wipe has revealed the whole word.
pub(crate) const WIPE_DONE: u16 = 11;
/// The last frame before the exit: word, wordmark and tagline all in place.
pub(crate) const FINAL_FRAME: u16 = 16;
/// Frames of the exit (the word collapses, the horizon becomes the rule).
const EXIT_FRAMES: u16 = FRAMES - 1 - FINAL_FRAME;
/// Smallest terminal that gets a splash.
pub(crate) const MIN_WIDTH: u16 = 64;
/// Smallest terminal that gets a splash.
pub(crate) const MIN_HEIGHT: u16 = 18;

const WORD_ROWS: usize = 6;
const WORD_ROWS_U32: u32 = 6;
const WORD_WIDTH: i32 = 48;
/// The row of the screen the tab bar's rule is on (bottom border of the
/// 3-row header).
const RULE_ROW: i32 = 2;
/// Cells of motion streak behind the bright edge.
const STREAK: [char; 5] = ['▓', '▒', '░', '▒', '▓'];
/// How far the edge has to travel to finish the lowest, most delayed row.
const WIPE_TRAVEL: i32 = 69;
const WORDMARK: &str = "d r e a m l a b";
const TAGLINE: &str = "sovereign nodes";

/// STRATUM: S T R A T U M, six cells wide each, with a column between.
const LETTERS: [[&str; WORD_ROWS]; 7] = [
    ["▄█████", "██    ", "▀████▄", "    ██", "    ██", "█████▀"],
    ["██████", "  ██  ", "  ██  ", "  ██  ", "  ██  ", "  ██  "],
    ["█████▄", "██  ██", "█████▀", "██ ▀█▄", "██  ██", "██  ██"],
    [" ████ ", "██  ██", "██████", "██  ██", "██  ██", "██  ██"],
    ["██████", "  ██  ", "  ██  ", "  ██  ", "  ██  ", "  ██  "],
    ["██  ██", "██  ██", "██  ██", "██  ██", "██  ██", "▀████▀"],
    ["█▄  ▄█", "██▄▄██", "██▀▀██", "██  ██", "██  ██", "██  ██"],
];

/// The 48 cells of each of the six rows of the word.
fn word_rows() -> [Vec<char>; WORD_ROWS] {
    std::array::from_fn(|row| {
        let mut cells = Vec::new();
        for (i, letter) in LETTERS.iter().enumerate() {
            if i > 0 {
                cells.push(' ');
            }
            cells.extend(letter[row].chars());
        }
        cells
    })
}

/// Where the edge of the wipe is on `frame`, in cells: fast, then slowing
/// (a cubic ease-out in whole numbers).
fn wipe_position(frame: u16) -> i32 {
    let left = i32::from(WIPE_DONE.saturating_sub(frame));
    WIPE_TRAVEL * (1331 - left * left * left) / 1331
}

/// Where things sit for an area.
struct Layout {
    x0: i32,
    word_y: i32,
    horizon_y: i32,
    width: i32,
    height: i32,
}

impl Layout {
    fn new(area: Rect) -> Self {
        let (w, h) = (i32::from(area.width), i32::from(area.height));
        let word_y = 1 + (h - i32::from(MIN_HEIGHT)) / 3;
        Self {
            x0: (w - WORD_WIDTH) / 2,
            word_y,
            horizon_y: word_y + 10,
            width: w,
            height: h,
        }
    }
}

/// Writes cells of a buffer, ignoring any that fall outside it.
struct Painter<'a> {
    buf: &'a mut Buffer,
    area: Rect,
}

impl Painter<'_> {
    fn put(&mut self, x: i32, y: i32, ch: char, style: Style) {
        let (Ok(x), Ok(y)) = (u16::try_from(x), u16::try_from(y)) else {
            return;
        };
        if x >= self.area.width || y >= self.area.height {
            return;
        }
        let cell = &mut self.buf[(self.area.x + x, self.area.y + y)];
        cell.set_char(ch).set_style(style);
    }

    fn get(&self, x: i32, y: i32) -> char {
        let (Ok(x), Ok(y)) = (u16::try_from(x), u16::try_from(y)) else {
            return ' ';
        };
        if x >= self.area.width || y >= self.area.height {
            return ' ';
        }
        self.buf[(self.area.x + x, self.area.y + y)]
            .symbol()
            .chars()
            .next()
            .unwrap_or(' ')
    }
}

/// One frame of the splash, drawn into a fresh buffer the size of `area`.
///
/// A pure function of its arguments. An area smaller than
/// [`MIN_WIDTH`] by [`MIN_HEIGHT`], or a depth with no colour, gives an empty
/// buffer. Frames past [`FRAMES`] are the last one.
pub(crate) fn render(frame: u16, area: Rect, depth: ColorDepth) -> Buffer {
    let mut buf = Buffer::empty(area);
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT || depth == ColorDepth::None {
        return buf;
    }
    let f = frame.min(FRAMES - 1);
    let exit = f.saturating_sub(FINAL_FRAME);
    let lay = Layout::new(area);
    let mut p = Painter {
        buf: &mut buf,
        area,
    };
    if (2..=FINAL_FRAME).contains(&f) {
        draw_grid(&mut p, &lay, f, depth);
    }
    draw_horizon(&mut p, &lay, f, exit, depth);
    draw_word(&mut p, &lay, f, exit, depth);
    draw_wordmark(&mut p, &lay, f, exit, depth);
    buf
}

fn draw_grid(p: &mut Painter<'_>, lay: &Layout, f: u16, depth: ColorDepth) {
    let rows = lay.height - 1 - lay.horizon_y;
    if rows < 1 {
        return;
    }
    let cx = lay.width / 2;
    let shade = |k: i32| {
        depth.fg(palette::mix(
            palette::GRID_FAR,
            palette::GRID_NEAR,
            u32::try_from(k).unwrap_or(0),
            u32::try_from(rows).unwrap_or(1),
        ))
    };
    // Lines that run away from the viewer, spreading as they come nearer.
    for k in 1..=rows {
        for i in -12..=12_i32 {
            let x = cx + i * (k * 3 / 2 + 2);
            let ch = match i.signum() {
                -1 => '╱',
                1 => '╲',
                _ => '│',
            };
            p.put(x, lay.horizon_y + k, ch, shade(k));
        }
    }
    // Lines across, which move toward the viewer a quarter step a frame.
    let phase = i32::from(f % 4);
    let mut across: Vec<i32> = (0..5_i32)
        .map(|j| {
            let num = j * 4 + phase;
            1 + ((rows - 1) * num * num) / 400
        })
        .collect();
    across.dedup();
    for k in across {
        for x in 0..lay.width {
            let ch = if matches!(p.get(x, lay.horizon_y + k), '│' | '╱' | '╲') {
                '┼'
            } else {
                '─'
            };
            p.put(x, lay.horizon_y + k, ch, shade(k));
        }
    }
}

fn draw_horizon(p: &mut Painter<'_>, lay: &Layout, f: u16, exit: u16, depth: ColorDepth) {
    if f == 0 {
        return;
    }
    let (y, ch, rgb) = if exit == 0 {
        (lay.horizon_y, '━', palette::HORIZON)
    } else {
        let e = i32::from(exit);
        let span = i32::from(EXIT_FRAMES);
        (
            lay.horizon_y - (lay.horizon_y - RULE_ROW) * e / span,
            '─',
            palette::mix(
                palette::HORIZON,
                palette::RULE,
                u32::from(exit),
                u32::from(EXIT_FRAMES),
            ),
        )
    };
    let len = if exit == 0 {
        lay.width * i32::from(f.min(3)) / 3
    } else {
        lay.width
    };
    let start = (lay.width - len) / 2;
    let style = depth.fg(rgb);
    for x in start..start + len {
        p.put(x, y, ch, style);
    }
}

fn draw_word(paint: &mut Painter<'_>, lay: &Layout, f: u16, exit: u16, depth: ColorDepth) {
    if exit >= EXIT_FRAMES {
        return;
    }
    let rows = word_rows();
    let travel = wipe_position(f);
    let glint = if (WIPE_DONE + 1..FINAL_FRAME).contains(&f) {
        let step = i32::from(f - WIPE_DONE - 1);
        let last = i32::from(FINAL_FRAME - WIPE_DONE - 2).max(1);
        Some(lay.x0 - 2 + (WORD_WIDTH + 4) * step / last)
    } else {
        None
    };
    for (r, cells) in rows.iter().enumerate() {
        let r_i = i32::try_from(r).unwrap_or(0);
        let colour = palette::stratum(u32::try_from(r).unwrap_or(0), WORD_ROWS_U32);
        let row_y = if exit == 0 {
            lay.word_y + r_i
        } else {
            (lay.word_y + r_i) * i32::from(EXIT_FRAMES - exit) / i32::from(EXIT_FRAMES)
        };
        let edge = travel - 6 - 2 * r_i;
        for (c, &ch) in cells.iter().enumerate() {
            let c_i = i32::try_from(c).unwrap_or(0);
            let col_x = lay.x0 + c_i;
            let behind = edge - c_i;
            if ch == ' ' {
                if exit == 0 && f < WIPE_DONE && (1..=2).contains(&behind) {
                    paint.put(col_x, row_y, '░', depth.fg(palette::GRID_NEAR));
                }
                continue;
            }
            if behind < 0 {
                continue;
            }
            let (glyph, mut style) = match behind {
                0 => ('█', depth.fg(palette::EDGE).add_modifier(Modifier::BOLD)),
                1..=5 => (
                    STREAK[usize::try_from(behind - 1).unwrap_or(0)],
                    depth.fg(colour),
                ),
                _ => (ch, depth.fg(colour)),
            };
            let mut glyph = glyph;
            if exit > 0 {
                glyph = ['▓', '▒', '░'][usize::from(exit - 1).min(2)];
            }
            if let Some(g) = glint {
                let off = (lay.x0 + c_i - g).abs();
                if off <= 1 {
                    style = depth.fg(palette::EDGE).add_modifier(Modifier::BOLD);
                } else if off <= 3 {
                    style = depth.fg(palette::mix(colour, palette::EDGE, 1, 2));
                }
            }
            paint.put(col_x, row_y, glyph, style);
        }
    }
}

fn draw_wordmark(p: &mut Painter<'_>, lay: &Layout, f: u16, exit: u16, depth: ColorDepth) {
    if f <= WIPE_DONE || exit >= 2 {
        return;
    }
    let right = lay.x0 + WORD_WIDTH;
    let shown = usize::from(f - WIPE_DONE) * 6;
    let mark = depth.fg(DREAMLAB_PURPLE).add_modifier(Modifier::BOLD);
    let width = i32::try_from(WORDMARK.chars().count()).unwrap_or(0);
    for (i, ch) in WORDMARK.chars().enumerate().take(shown) {
        let x = right - width + i32::try_from(i).unwrap_or(0);
        p.put(x, lay.word_y + 7, ch, mark);
    }
    if f >= FINAL_FRAME - 1 {
        let quiet: Rgb = palette::mix(DREAMLAB_PURPLE, palette::MUTED, 1, 2);
        let tag_width = i32::try_from(TAGLINE.chars().count()).unwrap_or(0);
        for (i, ch) in TAGLINE.chars().enumerate() {
            let x = right - tag_width + i32::try_from(i).unwrap_or(0);
            p.put(x, lay.word_y + 8, ch, depth.fg(quiet));
        }
    }
}

/// Draws splash frame `frame` over the whole of `f`.
pub(crate) fn draw_frame(f: &mut Frame<'_>, frame: u16, depth: ColorDepth) {
    let area = f.area();
    let src = render(frame, area, depth);
    let dst = f.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            dst[(x, y)] = src[(x, y)].clone();
        }
    }
}

/// Draws the non-blank cells of splash frame `frame` over what is already in
/// `f`, except over the corners and sides of the tab frame, so that the rising
/// horizon lands on the rule and leaves the frame whole.
pub(crate) fn overlay_frame(f: &mut Frame<'_>, frame: u16, depth: ColorDepth) {
    let area = f.area();
    let src = render(frame, area, depth);
    let dst = f.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &src[(x, y)];
            let under = dst[(x, y)].symbol();
            if cell.symbol() != " " && !matches!(under, "└" | "┘" | "┌" | "┐" | "│") {
                dst[(x, y)] = cell.clone();
            }
        }
    }
}

/// The environment the decision to play the splash is made from.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SplashEnv<'a> {
    pub(crate) stdout_tty: bool,
    pub(crate) no_splash_flag: bool,
    pub(crate) strat_no_splash: Option<&'a std::ffi::OsStr>,
    pub(crate) no_color: Option<&'a std::ffi::OsStr>,
    pub(crate) term: Option<&'a str>,
    pub(crate) colorterm: Option<&'a str>,
    pub(crate) size: (u16, u16),
}

/// The colour depth to play the splash at, or `None` when it is skipped:
/// no terminal on standard output, `--no-splash`, a non-empty
/// `STRATUM_NO_SPLASH`, a non-empty `NO_COLOR`, `TERM=dumb`, or a terminal
/// smaller than [`MIN_WIDTH`] by [`MIN_HEIGHT`].
pub(crate) fn splash_depth(env: &SplashEnv<'_>) -> Option<ColorDepth> {
    let set = |v: Option<&std::ffi::OsStr>| v.is_some_and(|s| !s.is_empty());
    let skipped = !env.stdout_tty
        || env.no_splash_flag
        || set(env.strat_no_splash)
        || set(env.no_color)
        || env.term.is_some_and(|t| t.eq_ignore_ascii_case("dumb"))
        || env.size.0 < MIN_WIDTH
        || env.size.1 < MIN_HEIGHT;
    if skipped {
        None
    } else {
        Some(ColorDepth::from_env(env.colorterm, env.term))
    }
}

/// How the splash ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    /// It played to the end.
    Done,
    /// A key was pressed.
    Skipped,
    /// A quit key was pressed: leave the interface.
    Quit,
    /// A stop signal arrived: leave the interface.
    Stopped,
    /// The node's first answer was an error or a mismatch: the tabs show it now.
    Interrupted,
}

/// Plays the splash, then returns for the tabs to be drawn.
///
/// Each frame it also does what the interface's own loop does (finished work
/// is applied and a job is started when one is due), so the splash never holds
/// back data. A key press ends it, a quit key quits, a stop signal stops it,
/// and a disconnection or an error from the node ends it before the next frame
/// so that the tabs show it at once.
pub(crate) fn play<B: Backend>(
    terminal: &mut Terminal<B>,
    runner: &mut Runner,
    next_event: &mut dyn FnMut(Duration) -> io::Result<Option<Event>>,
    depth: ColorDepth,
) -> Result<End, CliError> {
    for frame in 0..FRAMES {
        runner.pump();
        runner.tick();
        if runner.stop.load(Ordering::Relaxed) != 0 {
            return Ok(End::Stopped);
        }
        if runner.state.disconnected
            || runner.state.host == super::HostState::Refused
            || runner.state.last_error.is_some()
        {
            return Ok(End::Interrupted);
        }
        terminal
            .draw(|f| {
                if frame > FINAL_FRAME {
                    // The exit dissolves over the real first tabs frame.
                    super::draw(f, &runner.state);
                    overlay_frame(f, frame, depth);
                } else {
                    draw_frame(f, frame, depth);
                }
            })
            .map_err(|e| CliError::Local(format!("draw error: {e}")))?;
        let event = next_event(FRAME).map_err(|e| CliError::Local(format!("event error: {e}")))?;
        if let Some(Event::Key(key)) = event {
            if key.kind == KeyEventKind::Press {
                let quit = (key.modifiers.contains(KeyModifiers::CONTROL)
                    && key.code == KeyCode::Char('c'))
                    || matches!(key.code, KeyCode::Char('q') | KeyCode::Esc);
                return Ok(if quit { End::Quit } else { End::Skipped });
            }
        }
    }
    Ok(End::Done)
}
