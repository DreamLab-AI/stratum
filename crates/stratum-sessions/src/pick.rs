//! `pick`: a numbered list of the session's windows, and a prompt.
//!
//! There is no terminal UI: the list is printed, a line is read, and the
//! window chosen becomes the session's current window (`select-window`),
//! which is what pressing the prefix and the window's number does. Every
//! client attached to the session sees the change, as with that key.
//! Nothing else is done to any window.

use std::io::{self, BufRead as _};

use anyhow::Result;

use crate::plan::Window;
use crate::tmux::Tmux;

/// What a line typed at the prompt asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Choice {
    /// Select the window at this position in the list, from 0.
    Window(usize),
    /// Print the list again.
    Refresh,
    /// Leave.
    Quit,
    /// Not a number in the list.
    Unknown,
}

/// Reads one line typed at the prompt against a list of `count` windows.
pub(crate) fn choice(line: &str, count: usize) -> Choice {
    match line.trim() {
        "q" | "quit" => Choice::Quit,
        "" | "r" => Choice::Refresh,
        other => match other.parse::<usize>() {
            Ok(number) if (1..=count).contains(&number) => Choice::Window(number - 1),
            _ => Choice::Unknown,
        },
    }
}

/// The numbered list. Names and commands come from tmux, so control
/// characters in them are replaced.
pub(crate) fn render(windows: &[Window]) -> String {
    let mut out = String::new();
    for (position, window) in windows.iter().enumerate() {
        let running = window
            .target_pane()
            .map_or("-", |pane| pane.command.as_str());
        let line = format!(
            "{:>2}{} {:<16} {:<16} {}\n",
            position + 1,
            if window.active { "*" } else { " " },
            window.slug.as_deref().unwrap_or("-"),
            crate::one_line(&window.name, 16),
            crate::one_line(running, 40),
        );
        out.push_str(&line);
    }
    out
}

/// Prints the list and, on a terminal, asks which window to select.
///
/// # Errors
///
/// Fails when tmux cannot be asked, or the terminal cannot be read.
pub(crate) fn run(tmux: &Tmux, session: &str) -> Result<()> {
    let stdin = io::stdin();
    loop {
        let Some(observed) = tmux.observe(session)? else {
            crate::say(&format!("session `{session}` is not running\n"));
            return Ok(());
        };
        crate::say(&render(&observed.windows));
        if !crate::interactive() {
            return Ok(());
        }
        crate::say("window number, r to refresh, q to quit > ");
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            return Ok(());
        }
        match choice(&line, observed.windows.len()) {
            Choice::Quit => return Ok(()),
            Choice::Refresh => {}
            Choice::Unknown => crate::say("that is not a number in the list\n"),
            Choice::Window(position) => match tmux.select(&observed.windows[position].id) {
                Ok(()) => return Ok(()),
                // The window closed while the list was shown.
                Err(error) => crate::say(&format!("cannot select it: {error:#}\n")),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Pane;

    #[test]
    fn t22_a_typed_line_selects_only_a_number_in_the_list() {
        for (line, want) in [
            ("3\n", Choice::Window(2)),
            (" 1 ", Choice::Window(0)),
            ("0", Choice::Unknown),
            ("4", Choice::Unknown),
            ("-1", Choice::Unknown),
            ("@2", Choice::Unknown),
            ("1; kill-server", Choice::Unknown),
            ("", Choice::Refresh),
            ("r", Choice::Refresh),
            ("q\n", Choice::Quit),
            ("quit", Choice::Quit),
        ] {
            assert_eq!(choice(line, 3), want, "choice({line:?})");
        }
    }

    #[test]
    fn t22_the_list_numbers_every_window_and_hides_control_characters() {
        let window = |index: u32, name: &str, slug: Option<&str>, active: bool| Window {
            id: format!("@{index}"),
            index,
            name: name.to_owned(),
            active,
            slug: slug.map(str::to_owned),
            fingerprint: None,
            panes: vec![Pane {
                id: format!("%{index}"),
                dead: false,
                status: None,
                active: true,
                command: "fish".to_owned(),
            }],
        };
        let text = render(&[
            window(0, "System", Some("system"), false),
            window(4, "odd\u{1b}[2Jname", None, true),
        ]);
        assert_eq!(
            text,
            " 1  system           System           fish\n 2* -                odd [2Jname      fish\n",
            "the list"
        );
    }
}
