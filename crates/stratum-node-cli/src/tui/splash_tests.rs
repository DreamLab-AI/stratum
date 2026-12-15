//! Tests of the start-up splash (TU50 to TU57): the picture as a pure
//! function, the skip conditions, and the driver against a test backend.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ratatui::Terminal;
use stratum_node_core::NostrSecretKey;

use super::palette::{self, ColorDepth, Rgb};
use super::splash::{
    self, play, render, splash_depth, End, SplashEnv, FINAL_FRAME, FRAME, FRAMES, MIN_HEIGHT,
    MIN_WIDTH,
};
use super::worker::{Msg, Outcome};
use super::*;

const AREA: Rect = Rect::new(0, 0, 100, 30);
/// Where the word starts at 100 by 30: column (100 - 48) / 2, row 1 + (30 - 18) / 3.
const X0: u16 = 26;
const Y0: u16 = 5;

fn did(byte: u8) -> DidNostr {
    NostrSecretKey::from_bytes(&[byte; 32]).unwrap().public()
}

fn at(buf: &Buffer, x: u16, y: u16) -> (String, Color) {
    let cell = &buf[(x, y)];
    (cell.symbol().to_owned(), cell.fg)
}

fn rgb(c: Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

fn row_text(buf: &Buffer, y: u16, x0: u16, x1: u16) -> String {
    (x0..x1).map(|x| buf[(x, y)].symbol()).collect()
}

fn text(buf: &Buffer) -> String {
    let a = buf.area;
    (a.top()..a.bottom())
        .map(|y| row_text(buf, y, a.left(), a.right()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Frame `frame` as drawn through the real `draw_frame` on a test backend.
fn shown(frame: u16) -> Buffer {
    let mut term = terminal();
    term.draw(|f| splash::draw_frame(f, frame, ColorDepth::True))
        .expect("draw");
    term.backend().buffer().clone()
}

fn runner() -> Runner {
    let mut state = TuiState::new("node", ColorMode::Color);
    state.pin(did(1), PinSource::ExpectNode);
    let (_ssh_tx, ssh_lines) = mpsc::channel();
    let url: LoopbackUrl = "http://127.0.0.1:9".parse().expect("url");
    Runner::new(RunnerParts {
        state,
        session: Session::new(url, None, Output::default()),
        tunnel: None,
        pinned: did(1),
        reconnect: None,
        ssh_lines,
        stop: Arc::new(AtomicUsize::new(0)),
        log: None,
    })
}

fn press(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

fn terminal() -> Terminal<TestBackend> {
    Terminal::new(TestBackend::new(100, 30)).expect("terminal")
}

// ------------------------------------------------------------------ picture

#[test]
fn tu50_frame_zero_is_empty() {
    let buf = shown(0);
    assert!(
        text(&buf).chars().all(|c| c == ' ' || c == '\n'),
        "{}",
        text(&buf)
    );
}

#[test]
fn tu50_an_early_frame_has_a_slanted_bright_edge_with_a_streak_behind_it() {
    // Frame 1: the edge is at 17, less 6 and 2 a row. Row 0 is at column 11
    // (the last cell of the first T), row 3 at column 5 (the last of the S).
    let buf = shown(1);
    let edge = rgb(palette::EDGE);
    assert_eq!(at(&buf, X0 + 11, Y0), ("█".into(), edge));
    assert_eq!(at(&buf, X0 + 5, Y0 + 3), ("█".into(), edge));
    // Behind the edge: the first shade of the streak, in the stratum colour.
    assert_eq!(
        at(&buf, X0 + 10, Y0),
        ("▓".into(), rgb(palette::stratum(0, 6)))
    );
    assert_eq!(at(&buf, X0 + 9, Y0).0, "▒");
    // Ahead of the edge: nothing.
    assert_eq!(at(&buf, X0 + 12, Y0).0, " ");
    assert_eq!(at(&buf, X0 + 14, Y0).0, " ");
}

#[test]
fn tu50_a_mid_frame_has_solid_letters_behind_a_streak_and_the_horizon() {
    // Frame 3: the edge of row 0 is at column 36 (the second cell of the U).
    let buf = shown(3);
    assert_eq!(at(&buf, X0 + 36, Y0), ("█".into(), rgb(palette::EDGE)));
    assert_eq!(at(&buf, X0 + 35, Y0).0, "▓");
    assert_eq!(
        at(&buf, X0 + 30, Y0),
        ("█".into(), rgb(palette::stratum(0, 6)))
    );
    assert_eq!(at(&buf, X0 + 40, Y0).0, " ");
    // The horizon is across the whole width, below the word.
    assert_eq!(
        at(&buf, 0, 15),
        ("━".into(), rgb(palette::HORIZON)),
        "{}",
        text(&buf)
    );
    assert_eq!(at(&buf, 99, 15).0, "━");
    // The wordmark is not there yet.
    assert!(!text(&buf).contains("d r e a m l a b"));
}

#[test]
fn tu50_the_final_frame_has_the_word_the_wordmark_and_the_horizon() {
    let buf = shown(FINAL_FRAME);
    // Each row of the word is the six letters' row, in order.
    for (r, expect) in [
        "▄█████ ██████ █████▄  ████  ██████ ██  ██ █▄  ▄█",
        "██       ██   ██  ██ ██  ██   ██   ██  ██ ██▄▄██",
        "▀████▄   ██   █████▀ ██████   ██   ██  ██ ██▀▀██",
        "    ██   ██   ██ ▀█▄ ██  ██   ██   ██  ██ ██  ██",
        "    ██   ██   ██  ██ ██  ██   ██   ██  ██ ██  ██",
        "█████▀   ██   ██  ██ ██  ██   ██   ▀████▀ ██  ██",
    ]
    .iter()
    .enumerate()
    {
        let r = u16::try_from(r).unwrap();
        assert_eq!(row_text(&buf, Y0 + r, X0, X0 + 48), *expect, "row {r}");
    }
    // Strata: magenta at the top, cyan at the bottom.
    assert_eq!(at(&buf, X0 + 1, Y0).1, rgb(palette::STRATUM_TOP));
    assert_eq!(at(&buf, X0 + 1, Y0 + 5).1, rgb(palette::STRATUM_BOTTOM));
    // The wordmark, lower right of the word, in the DreamLab purple, and the
    // tagline under it.
    assert_eq!(row_text(&buf, Y0 + 7, 59, 74), "d r e a m l a b");
    assert_eq!(
        at(&buf, 59, Y0 + 7),
        ("d".into(), rgb(palette::DREAMLAB_PURPLE))
    );
    assert_eq!(row_text(&buf, Y0 + 8, 59, 74), "sovereign nodes");
    // The horizon, and a grid under it.
    assert_eq!(at(&buf, 50, 15).0, "━");
    let grid = row_text(&buf, 16, 0, 100);
    assert!(grid.contains('─') && grid.contains('┼'), "{grid}");
    assert!((16..30).any(|y| {
        let r = row_text(&buf, y, 0, 100);
        r.contains('╲') && r.contains('╱')
    }));
}

#[test]
fn tu50_the_wordmark_is_the_brand_purple_from_the_one_constant() {
    assert_eq!(palette::DREAMLAB_PURPLE, Rgb(0x7C, 0x3A, 0xED));
    let buf = shown(FINAL_FRAME);
    assert_eq!(at(&buf, 61, Y0 + 7).1, Color::Rgb(0x7C, 0x3A, 0xED));
}

#[test]
fn tu50_a_glint_passes_over_the_finished_word() {
    // Frame 13 is the middle of the glint: some cell of the word is the
    // bright edge colour, and on the final frame none is.
    let glint = shown(13);
    let bright =
        |b: &Buffer| (0..48).any(|c| (0..6).any(|r| b[(X0 + c, Y0 + r)].fg == rgb(palette::EDGE)));
    assert!(bright(&glint));
    assert!(!bright(&shown(FINAL_FRAME)));
}

#[test]
fn tu50_the_last_frame_is_the_horizon_as_the_rule_under_the_tab_bar() {
    let buf = shown(FRAMES - 1);
    assert_eq!(at(&buf, 0, 2).0, "─");
    assert_eq!(at(&buf, 99, 2).1, rgb(palette::RULE));
    for y in 3..30 {
        assert!(
            row_text(&buf, y, 0, 100).chars().all(|c| c == ' '),
            "row {y} is not empty"
        );
    }
    assert!(!text(&buf).contains('█'));
    // Halfway through the exit the word has started to fade and rise.
    let mid = render(FINAL_FRAME + 2, AREA, ColorDepth::True);
    assert!(text(&mid).contains('▒'));
    assert!(row_text(&mid, 8, 0, 100).contains('─') || row_text(&mid, 9, 0, 100).contains('─'));
}

#[test]
fn tu50_the_test_backend_shows_what_render_makes() {
    for f in 0..FRAMES {
        assert_eq!(shown(f), render(f, AREA, ColorDepth::True), "frame {f}");
    }
}

#[test]
fn tu50_the_picture_is_a_pure_function() {
    for f in 0..FRAMES {
        assert_eq!(
            render(f, AREA, ColorDepth::True),
            render(f, AREA, ColorDepth::True)
        );
    }
}

#[test]
fn tu50_no_area_below_the_bound_ever_panics() {
    for f in 0..=FRAMES + 2 {
        for w in 0..=MIN_WIDTH {
            for h in 0..=MIN_HEIGHT {
                let buf = render(f, Rect::new(0, 0, w, h), ColorDepth::True);
                if w < MIN_WIDTH || h < MIN_HEIGHT {
                    assert!(text(&buf).chars().all(|c| c == ' ' || c == '\n'));
                }
            }
        }
        // The bound itself, a large area, and an area off the origin.
        for area in [
            Rect::new(0, 0, MIN_WIDTH, MIN_HEIGHT),
            Rect::new(0, 0, 300, 90),
            Rect::new(5, 3, 70, 20),
        ] {
            let _ = render(f, area, ColorDepth::Basic);
        }
    }
    // At the bound the wordmark and the tagline are inside the area.
    let buf = render(
        FINAL_FRAME,
        Rect::new(0, 0, MIN_WIDTH, MIN_HEIGHT),
        ColorDepth::True,
    );
    assert!(text(&buf).contains("d r e a m l a b"));
    assert!(text(&buf).contains("sovereign nodes"));
}

#[test]
fn tu50_every_row_of_every_letter_is_six_cells_wide() {
    let buf = shown(FINAL_FRAME);
    // 7 letters of 6 and 6 gaps: the word is 48 cells and nothing is drawn
    // past it on its rows.
    for r in 0..6 {
        assert_eq!(row_text(&buf, Y0 + r, 0, X0).trim(), "");
        assert_eq!(row_text(&buf, Y0 + r, X0 + 48, 100).trim(), "");
    }
}

// ------------------------------------------------------------------- colour

#[test]
fn tu57_the_depth_comes_from_colorterm_then_term() {
    use ColorDepth::{Basic, Indexed, True};
    assert_eq!(ColorDepth::from_env(Some("truecolor"), Some("xterm")), True);
    assert_eq!(ColorDepth::from_env(Some("24bit"), None), True);
    assert_eq!(ColorDepth::from_env(None, Some("xterm-256color")), Indexed);
    assert_eq!(
        ColorDepth::from_env(Some(""), Some("screen-256color")),
        Indexed
    );
    assert_eq!(ColorDepth::from_env(None, Some("xterm")), Basic);
    assert_eq!(ColorDepth::from_env(None, None), Basic);
}

#[test]
fn tu57_one_colour_maps_to_each_depth() {
    let p = palette::DREAMLAB_PURPLE;
    assert_eq!(
        ColorDepth::True.paint(p),
        Some(Color::Rgb(0x7C, 0x3A, 0xED))
    );
    assert_eq!(ColorDepth::Indexed.paint(p), Some(Color::Indexed(99)));
    assert_eq!(ColorDepth::Basic.paint(p), Some(Color::LightBlue));
    assert_eq!(ColorDepth::None.paint(p), None);
    // Black and white come out as themselves at the lower depths.
    assert_eq!(
        ColorDepth::Indexed.paint(Rgb(255, 255, 255)),
        Some(Color::Indexed(231))
    );
    assert_eq!(ColorDepth::Basic.paint(Rgb(0, 0, 0)), Some(Color::Black));
    // The same frame at the three depths differs only in colour.
    let t = shown(FINAL_FRAME);
    let i = render(FINAL_FRAME, AREA, ColorDepth::Indexed);
    let b = render(FINAL_FRAME, AREA, ColorDepth::Basic);
    assert_eq!(text(&t), text(&i));
    assert_eq!(text(&t), text(&b));
    assert!(matches!(i[(X0 + 1, Y0)].fg, Color::Indexed(_)));
    assert!(!matches!(
        b[(X0 + 1, Y0)].fg,
        Color::Rgb(..) | Color::Indexed(_)
    ));
}

#[test]
fn tu57_the_strata_run_from_the_top_colour_to_the_bottom_colour() {
    assert_eq!(palette::stratum(0, 6), palette::STRATUM_TOP);
    assert_eq!(palette::stratum(5, 6), palette::STRATUM_BOTTOM);
    assert_ne!(palette::stratum(2, 6), palette::stratum(3, 6));
}

// -------------------------------------------------------------------- skips

fn env<'a>() -> SplashEnv<'a> {
    SplashEnv {
        stdout_tty: true,
        no_splash_flag: false,
        strat_no_splash: None,
        no_color: None,
        term: Some("xterm-256color"),
        colorterm: Some("truecolor"),
        size: (100, 30),
    }
}

#[test]
fn tu51_every_skip_condition_skips_and_the_plain_case_plays() {
    assert_eq!(splash_depth(&env()), Some(ColorDepth::True));
    let off = |e: SplashEnv<'_>| assert_eq!(splash_depth(&e), None, "{e:?}");
    off(SplashEnv {
        stdout_tty: false,
        ..env()
    });
    off(SplashEnv {
        no_splash_flag: true,
        ..env()
    });
    off(SplashEnv {
        strat_no_splash: Some(OsStr::new("1")),
        ..env()
    });
    off(SplashEnv {
        no_color: Some(OsStr::new("1")),
        ..env()
    });
    off(SplashEnv {
        term: Some("dumb"),
        ..env()
    });
    off(SplashEnv {
        term: Some("DUMB"),
        ..env()
    });
    off(SplashEnv {
        size: (MIN_WIDTH - 1, 30),
        ..env()
    });
    off(SplashEnv {
        size: (100, MIN_HEIGHT - 1),
        ..env()
    });
    // The bound itself plays; empty variables are not a request to skip.
    let ok = |e: SplashEnv<'_>| assert!(splash_depth(&e).is_some(), "{e:?}");
    ok(SplashEnv {
        size: (MIN_WIDTH, MIN_HEIGHT),
        ..env()
    });
    ok(SplashEnv {
        strat_no_splash: Some(OsStr::new("")),
        ..env()
    });
    ok(SplashEnv {
        no_color: Some(OsStr::new("")),
        ..env()
    });
    // Without COLORTERM the depth falls back.
    let e = SplashEnv {
        colorterm: None,
        ..env()
    };
    assert_eq!(splash_depth(&e), Some(ColorDepth::Indexed));
}

#[test]
fn tu51_the_flag_is_in_the_options_and_off_by_default() {
    assert!(!TuiOptions::default().no_splash);
}

// ------------------------------------------------------------------- driver

#[test]
fn tu52_the_splash_is_bounded_in_time_and_draws_every_frame() {
    assert!(FRAME * u32::from(FRAMES) <= Duration::from_millis(700));
    assert!(FRAME >= Duration::from_millis(30) && FRAME <= Duration::from_millis(40));
    let mut runner = runner();
    let mut term = terminal();
    let mut waited = Duration::ZERO;
    let mut calls = 0_u16;
    let end = play(
        &mut term,
        &mut runner,
        &mut |t| {
            waited += t;
            calls += 1;
            Ok(None)
        },
        ColorDepth::True,
    )
    .expect("play");
    assert_eq!(end, End::Done);
    assert_eq!(calls, FRAMES);
    assert!(waited <= Duration::from_millis(700), "{waited:?}");
    // The last thing drawn is the first tabs frame, with the horizon as its rule.
    let mut tabs = terminal();
    tabs.draw(|f| draw(f, &runner.state)).expect("draw");
    assert_eq!(text(term.backend().buffer()), text(tabs.backend().buffer()));
}

#[test]
fn tu53_a_key_press_skips_and_a_release_does_not() {
    let mut runner = runner();
    let mut term = terminal();
    let mut n = 0;
    let end = play(
        &mut term,
        &mut runner,
        &mut |_| {
            n += 1;
            Ok((n == 4).then(|| press(KeyCode::Char('x'), KeyModifiers::NONE)))
        },
        ColorDepth::True,
    )
    .expect("play");
    assert_eq!(end, End::Skipped);
    assert_eq!(n, 4, "it stopped at the key, not after it");
    // A key release is not a press.
    let mut release = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
    release.kind = KeyEventKind::Release;
    let end = play(
        &mut term,
        &mut runner,
        &mut |_| Ok(Some(Event::Key(release))),
        ColorDepth::True,
    )
    .expect("play");
    assert_eq!(end, End::Done);
    // The key pressed to skip is not applied to the interface.
    assert_eq!(runner.state.screen, Screen::Status);
}

#[test]
fn tu53_a_quit_key_quits() {
    for (code, mods) in [
        (KeyCode::Char('q'), KeyModifiers::NONE),
        (KeyCode::Esc, KeyModifiers::NONE),
        (KeyCode::Char('c'), KeyModifiers::CONTROL),
    ] {
        let mut runner = runner();
        let mut term = terminal();
        let end = play(
            &mut term,
            &mut runner,
            &mut |_| Ok(Some(press(code, mods))),
            ColorDepth::True,
        )
        .expect("play");
        assert_eq!(end, End::Quit, "{code:?}");
    }
}

#[test]
fn tu53_a_stop_signal_stops_the_splash() {
    let mut runner = runner();
    runner.stop.store(15, Ordering::SeqCst);
    let mut term = terminal();
    let end = play(&mut term, &mut runner, &mut |_| Ok(None), ColorDepth::True).expect("play");
    assert_eq!(end, End::Stopped);
}

#[test]
fn tu54_an_error_result_during_the_splash_is_shown_at_once() {
    let mut runner = runner();
    let (tx, rx) = mpsc::channel();
    runner.msgs = rx;
    let mut term = terminal();
    let mut n = 0;
    let end = play(
        &mut term,
        &mut runner,
        &mut |_| {
            n += 1;
            if n == 3 {
                tx.send(Msg::Done {
                    screen: Screen::Status,
                    outcome: Outcome::Failed(CliError::Unreachable {
                        url: "http://127.0.0.1:9".to_owned(),
                        message: "refused".to_owned(),
                    }),
                })
                .expect("send");
            }
            Ok(None)
        },
        ColorDepth::True,
    )
    .expect("play");
    assert_eq!(end, End::Interrupted);
    assert_eq!(n, 3, "no frame was drawn after the error arrived");
    assert!(runner.state.disconnected);
    // The very next frame is the tabs, with the error in it.
    term.draw(|f| draw(f, &runner.state)).expect("draw");
    let shown = text(term.backend().buffer());
    assert!(shown.contains("DISCONNECTED"), "{shown}");
    assert!(shown.contains("ERROR:"), "{shown}");
}

#[test]
fn tu54_a_mismatch_and_an_error_already_there_end_it_before_the_first_frame() {
    let mut runner = runner();
    runner.state.apply_outcome(
        Screen::Status,
        Outcome::Mismatch {
            pinned: did(1),
            observed: did(2),
        },
    );
    let mut term = terminal();
    let mut drew = false;
    let end = play(
        &mut term,
        &mut runner,
        &mut |_| {
            drew = true;
            Ok(None)
        },
        ColorDepth::True,
    )
    .expect("play");
    assert_eq!(end, End::Interrupted);
    assert!(!drew);
    assert_eq!(text(term.backend().buffer()).trim(), "");
}

#[test]
fn tu52_the_splash_keeps_the_interfaces_work_going() {
    // A finished job that arrives while the splash plays is applied by the
    // splash's own frames, not held until it ends.
    let mut runner = runner();
    let (tx, rx) = mpsc::channel();
    runner.msgs = rx;
    tx.send(Msg::Done {
        screen: Screen::Status,
        outcome: Outcome::Fetched(super::worker::Fetched::Lines(vec!["fresh".to_owned()])),
    })
    .expect("send");
    let mut term = terminal();
    let mut n = 0;
    let _ = play(
        &mut term,
        &mut runner,
        &mut |_| {
            n += 1;
            Ok((n == 2).then(|| press(KeyCode::Char('x'), KeyModifiers::NONE)))
        },
        ColorDepth::True,
    )
    .expect("play");
    assert_eq!(runner.state.status_lines, vec!["fresh".to_owned()]);
}

#[test]
fn tu53_after_a_quit_or_a_stop_the_loop_never_runs() {
    use super::after_splash;
    let loop_ran = std::cell::Cell::new(false);
    let run = || {
        loop_ran.set(true);
        Ok(true)
    };
    assert!(matches!(after_splash(Ok(End::Quit), run), Ok(true)));
    assert!(!loop_ran.get());
    assert!(matches!(after_splash(Ok(End::Stopped), run), Ok(false)));
    assert!(!loop_ran.get());
    for end in [End::Done, End::Skipped, End::Interrupted] {
        loop_ran.set(false);
        assert!(matches!(after_splash(Ok(end), run), Ok(true)), "{end:?}");
        assert!(loop_ran.get(), "{end:?}");
    }
    loop_ran.set(false);
    let err = after_splash(Err(CliError::Local("x".to_owned())), run);
    assert!(err.is_err() && !loop_ran.get());
}

// -------------------------------------------------------------------- chrome

fn drawn(state: &TuiState, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).expect("terminal");
    term.draw(|f| draw(f, state)).expect("draw");
    term.backend().buffer().clone()
}

fn find(buf: &Buffer, word: &str) -> Option<(u16, u16)> {
    for y in 0..buf.area.height {
        let line = row_text(buf, y, 0, buf.area.width);
        if let Some(i) = line.find(word) {
            return Some((u16::try_from(line[..i].chars().count()).unwrap(), y));
        }
    }
    None
}

#[test]
fn tu55_the_selected_tab_is_purple_and_bold_and_the_others_are_muted() {
    let state = TuiState::new("node", ColorMode::Color);
    let buf = drawn(&state, 100, 28);
    let (x, y) = find(&buf, "1:Status").expect("selected tab");
    assert_eq!(buf[(x, y)].fg, rgb(palette::DREAMLAB_PURPLE));
    assert!(buf[(x, y)].modifier.contains(Modifier::BOLD));
    let (x, y) = find(&buf, "2:Members").expect("other tab");
    assert_eq!(buf[(x, y)].fg, rgb(palette::MUTED));
    assert!(!buf[(x, y)].modifier.contains(Modifier::BOLD));
    // The name at the left of the bar, one stratum colour a letter.
    let (x, y) = find(&buf, "STRATUM").expect("name");
    assert_eq!((x, y), (1, 0));
    assert_eq!(buf[(x, y)].fg, rgb(palette::stratum(0, 7)));
    assert_eq!(buf[(x + 6, y)].fg, rgb(palette::stratum(6, 7)));
    // The rule is the palette's rule colour.
    assert_eq!(buf[(5, 2)].fg, rgb(palette::RULE));
}

#[test]
fn tu55_with_no_color_the_tabs_use_bold_and_reverse_only() {
    let state = TuiState::new("node", ColorMode::NoColor);
    let buf = drawn(&state, 100, 28);
    let (x, y) = find(&buf, "1:Status").expect("selected tab");
    assert!(buf[(x, y)]
        .modifier
        .contains(Modifier::BOLD | Modifier::REVERSED));
    let (x, y) = find(&buf, "2:Members").expect("other tab");
    assert!(!buf[(x, y)].modifier.contains(Modifier::REVERSED));
    assert!(buf
        .content()
        .iter()
        .all(|c| c.fg == Color::Reset && c.bg == Color::Reset));
}

#[test]
fn tu55_disconnected_and_errors_stay_bold_red() {
    let mut state = TuiState::new("node", ColorMode::Color);
    state.disconnected = true;
    state.last_error = Some("boom".to_owned());
    let buf = drawn(&state, 100, 28);
    let (x, y) = find(&buf, "DISCONNECTED").expect("word");
    assert_eq!(buf[(x, y)].fg, Color::Red);
    assert!(buf[(x, y)].modifier.contains(Modifier::BOLD));
    let (x, y) = find(&buf, "ERROR: boom").expect("error");
    assert_eq!(buf[(x, y)].fg, Color::Red);
    assert!(buf[(x, y)].modifier.contains(Modifier::BOLD));
}

// ------------------------------------------------------------------ preview

fn ansi(buf: &Buffer) -> String {
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let c = &buf[(x, y)];
            match c.fg {
                Color::Rgb(r, g, b) => {
                    let _ = write!(out, "\x1b[38;2;{r};{g};{b}m");
                }
                _ => out.push_str("\x1b[39m"),
            }
            if c.modifier.contains(Modifier::BOLD) {
                out.push_str("\x1b[1m");
            }
            out.push_str(c.symbol());
            out.push_str("\x1b[0m");
        }
        out.push('\n');
    }
    out
}

/// Writes the five preview frames to `STRATUM_SPLASH_PREVIEW_DIR` when it is
/// set, and does nothing otherwise. Run with `--ignored`.
#[test]
#[ignore = "writes preview files when STRATUM_SPLASH_PREVIEW_DIR is set"]
fn preview_frames() {
    let Some(dir) = std::env::var_os("STRATUM_SPLASH_PREVIEW_DIR") else {
        return;
    };
    let mut state = TuiState::new("127.0.0.1:7460", ColorMode::Color);
    state.pin(did(1), PinSource::ExpectNode);
    state.status_word = "READY".to_owned();
    let tabs = drawn(&state, 100, 30);
    let frames = [
        ("frame 0: start", shown(0)),
        ("frame 1: early wipe", shown(1)),
        ("frame 3: mid wipe", shown(3)),
        ("frame 16: final splash", shown(FINAL_FRAME)),
        ("first tabs frame", tabs),
    ];
    let (mut plain, mut colour) = (String::new(), String::new());
    for (caption, buf) in &frames {
        let _ = writeln!(plain, "=== {caption} ===");
        let _ = writeln!(colour, "=== {caption} ===");
        for y in 0..buf.area.height {
            plain.push_str(row_text(buf, y, 0, buf.area.width).trim_end());
            plain.push('\n');
        }
        colour.push_str(&ansi(buf));
        plain.push('\n');
        colour.push('\n');
    }
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join("splash-frames.txt"), plain).expect("txt");
    std::fs::write(dir.join("splash-frames.ans"), colour).expect("ans");
}

#[test]
fn tu54_an_error_that_is_not_a_disconnection_also_ends_it() {
    let mut runner = runner();
    runner.state.last_error = Some("node said no".to_owned());
    assert!(!runner.state.disconnected);
    let mut term = terminal();
    let end = play(&mut term, &mut runner, &mut |_| Ok(None), ColorDepth::True).expect("play");
    assert_eq!(end, End::Interrupted);
}

#[test]
fn tu50_the_exit_dissolves_over_the_real_first_tabs_frame() {
    let mut runner = runner();
    let mut term = terminal();
    let mut seen: Vec<Buffer> = Vec::new();
    let mut n = 0;
    let end = play(
        &mut term,
        &mut runner,
        &mut |_| {
            n += 1;
            Ok(None)
        },
        ColorDepth::True,
    )
    .expect("play");
    assert_eq!(end, End::Done);
    // Last frame: the tab bar is under the splash, and the rising horizon is
    // its rule (row 2), with the frame's corners intact.
    let last = term.backend().buffer().clone();
    let tabs = {
        let mut t = terminal();
        t.draw(|f| draw(f, &runner.state)).expect("draw");
        t.backend().buffer().clone()
    };
    assert_eq!(text(&last), text(&tabs));
    assert!(text(&last).contains("1:Status"));
    assert_eq!(last[(0, 2)].symbol(), "└");
    // Mid exit: tabs and a fading word are both on screen.
    let mut t = terminal();
    t.draw(|f| {
        super::draw(f, &runner.state);
        splash::overlay_frame(f, FINAL_FRAME + 2, ColorDepth::True);
    })
    .expect("draw");
    seen.push(t.backend().buffer().clone());
    let mid = text(&seen[0]);
    assert!(mid.contains("1:Status") && mid.contains('▒'), "{mid}");
}

#[test]
fn tu54_a_host_refusal_during_the_splash_ends_it_and_shows_refused() {
    let mut runner = runner();
    let (tx, rx) = mpsc::channel();
    runner.msgs = rx;
    let mut term = terminal();
    let mut n = 0;
    let end = play(
        &mut term,
        &mut runner,
        &mut |_| {
            n += 1;
            if n == 2 {
                tx.send(Msg::Done {
                    screen: Screen::Status,
                    outcome: Outcome::HostRefused(CliError::Refused("wrong account".to_owned())),
                })
                .expect("send");
            }
            Ok(None)
        },
        ColorDepth::True,
    )
    .expect("play");
    assert_eq!(end, End::Interrupted);
    assert_eq!(n, 2);
    let mut tabs = Terminal::new(TestBackend::new(120, 30)).expect("terminal");
    tabs.draw(|f| draw(f, &runner.state)).expect("draw");
    let shown = text(tabs.backend().buffer());
    assert!(shown.contains("REFUSED"), "{shown}");
    let buf = tabs.backend().buffer();
    let (x, y) = find(buf, "REFUSED").expect("word");
    assert_eq!(buf[(x, y)].fg, Color::Red);
    assert!(buf[(x, y)].modifier.contains(Modifier::BOLD));
}
