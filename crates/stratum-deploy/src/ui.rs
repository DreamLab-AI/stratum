//! Everything the flow prints and asks. All output passes through one
//! sanitising writer, and the three kinds of question have different rules
//! about `--yes` and the missing terminal.

use std::fmt;
use std::io::{self, BufRead, IsTerminal, Write};

use crate::error::DeployError;
use crate::sanitize::escape;

/// What a bounded wait for input came to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Read {
    /// A line, without its line ending.
    Line(String),
    /// Nothing was typed in the time given.
    TimedOut,
    /// Input ended.
    End,
}

/// Where answers come from.
pub trait Prompter {
    /// `true` when a person can answer.
    fn is_terminal(&self) -> bool;
    /// One line of input without its line ending, given the question that was
    /// just printed; `None` at end of input.
    ///
    /// # Errors
    /// When reading fails.
    fn read_line(&mut self, question: &str) -> io::Result<Option<String>>;
    /// Like [`read_line`](Self::read_line), but gives up after `secs` seconds
    /// without a line, so the caller can look at something else (a file the
    /// operator's machine writes) while a person is, or is not, typing. The
    /// default waits without a limit; a prompter on a real terminal overrides it.
    ///
    /// # Errors
    /// When reading fails.
    fn read_line_within(&mut self, question: &str, secs: u64) -> io::Result<Read> {
        let _ = secs;
        Ok(self.read_line(question)?.map_or(Read::End, Read::Line))
    }
}

/// Reads standard input. It is a terminal only when standard input and
/// standard output both are.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdinPrompter;

impl Prompter for StdinPrompter {
    fn is_terminal(&self) -> bool {
        io::stdin().is_terminal() && io::stdout().is_terminal()
    }

    fn read_line(&mut self, _question: &str) -> io::Result<Option<String>> {
        let mut line = String::new();
        if io::stdin().lock().read_line(&mut line)? == 0 {
            return Ok(None);
        }
        Ok(Some(line.trim_end_matches(['\n', '\r']).to_owned()))
    }

    fn read_line_within(&mut self, question: &str, secs: u64) -> io::Result<Read> {
        use rustix::event::{poll, PollFd, PollFlags, Timespec};
        let stdin = io::stdin();
        let timeout = Timespec {
            tv_sec: i64::try_from(secs).unwrap_or(i64::MAX),
            tv_nsec: 0,
        };
        let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
        // `poll` is interrupted by a signal and says so: that is a timeout here,
        // and the caller simply looks again.
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => Ok(Read::TimedOut),
            Ok(_) => Ok(self.read_line(question)?.map_or(Read::End, Read::Line)),
            Err(err) => Err(io::Error::from(err)),
        }
    }
}

/// Output and questions.
pub struct Ui<'a> {
    out: &'a mut dyn Write,
    prompter: &'a mut dyn Prompter,
    assume_yes: bool,
}

impl fmt::Debug for Ui<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ui")
            .field("assume_yes", &self.assume_yes)
            .finish_non_exhaustive()
    }
}

impl<'a> Ui<'a> {
    /// A UI writing to `out`, asking through `prompter`, that does not
    /// assume yes.
    pub fn new(out: &'a mut dyn Write, prompter: &'a mut dyn Prompter) -> Self {
        Self {
            out,
            prompter,
            assume_yes: false,
        }
    }

    /// Answers plain yes/no questions with yes (`--yes`). Typed
    /// confirmations, questions about drift and the public-key confirmations
    /// (which use [`Ui::strict_yes_no`]) stay unanswered.
    #[must_use]
    pub fn assuming_yes(mut self) -> Self {
        self.assume_yes = true;
        self
    }

    /// Prints one line, escaping anything unprintable first.
    ///
    /// # Errors
    /// When writing fails.
    pub fn line(&mut self, text: &str) -> Result<(), DeployError> {
        writeln!(self.out, "{}", escape(text))?;
        Ok(())
    }

    /// Prints each line of `text` indented by `indent` spaces.
    ///
    /// # Errors
    /// When writing fails.
    pub fn block(&mut self, indent: usize, text: &str) -> Result<(), DeployError> {
        for line in text.lines() {
            self.line(&format!("{}{line}", " ".repeat(indent)))?;
        }
        Ok(())
    }

    /// Prints text that came from another program (a script's output, a
    /// command's error): the last lines only, each cut, indented by at least
    /// two spaces and marked with `| `, so no line of it starts where the
    /// flow's own lines start or looks like one.
    ///
    /// # Errors
    /// When writing fails.
    pub fn external(&mut self, indent: usize, text: &str) -> Result<(), DeployError> {
        let pad = " ".repeat(indent.max(2));
        for line in crate::sanitize::capped_lines(text) {
            self.line(&format!("{pad}| {line}"))?;
        }
        Ok(())
    }

    /// `true` when a person can answer.
    #[must_use]
    pub fn interactive(&self) -> bool {
        self.prompter.is_terminal()
    }

    fn ask(&mut self, question: &str) -> Result<String, DeployError> {
        write!(self.out, "{} ", escape(question))?;
        self.out.flush()?;
        match self.prompter.read_line(question)? {
            Some(answer) => Ok(answer),
            None => Err(DeployError::stopped(
                "input ended before the question was answered; nothing further was done",
            )),
        }
    }

    /// A plain yes or no. `--yes` answers it; with no terminal and no
    /// `--yes` the flow stops.
    ///
    /// # Errors
    /// When nobody can answer.
    pub fn yes_no(&mut self, question: &str) -> Result<bool, DeployError> {
        if self.assume_yes {
            self.line(&format!("{question} yes (--yes)"))?;
            return Ok(true);
        }
        self.strict_yes_no(question)
    }

    /// A yes or no that `--yes` does not answer: it needs a person.
    ///
    /// # Errors
    /// When there is no terminal.
    pub fn strict_yes_no(&mut self, question: &str) -> Result<bool, DeployError> {
        if !self.prompter.is_terminal() {
            return Err(DeployError::stopped(format!(
                "this question needs a person at a terminal, and --yes does not answer it: {question}"
            )));
        }
        Ok(matches!(
            self.ask(&format!("{question} [yes/no]"))?
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "yes" | "y"
        ))
    }

    /// Asks the operator to type `expected` exactly. `--yes` never answers
    /// it, and without a terminal the flow stops. Returns `false` for any
    /// other answer; the answer is not repeated.
    ///
    /// # Errors
    /// When there is no terminal.
    pub fn typed(&mut self, prompt: &str, expected: &str) -> Result<bool, DeployError> {
        if !self.prompter.is_terminal() {
            return Err(DeployError::stopped(format!(
                "this step needs you to type `{expected}`, which --yes does not do for you, and there is no terminal"
            )));
        }
        Ok(self.ask(prompt)?.trim() == expected)
    }

    /// Waits up to `secs` seconds for one line, without printing a prompt (the
    /// caller has printed it once): `None` when nothing was typed in the
    /// time. It needs a terminal even with `--yes`.
    ///
    /// # Errors
    /// When there is no terminal, or input ended.
    pub fn text_within(
        &mut self,
        question: &str,
        secs: u64,
    ) -> Result<Option<String>, DeployError> {
        if !self.prompter.is_terminal() {
            return Err(DeployError::stopped(format!(
                "{question} Run the flow at a terminal"
            )));
        }
        self.out.flush()?;
        match self.prompter.read_line_within(question, secs)? {
            Read::Line(line) => Ok(Some(line)),
            Read::TimedOut => Ok(None),
            Read::End => Err(DeployError::stopped(
                "input ended before the question was answered; nothing further was done",
            )),
        }
    }

    /// Asks for one free-text value (a public key). It needs a terminal even
    /// with `--yes`. The caller validates the answer and must not print it
    /// back unless it passed.
    ///
    /// # Errors
    /// When there is no terminal.
    pub fn text(&mut self, prompt: &str) -> Result<String, DeployError> {
        if !self.prompter.is_terminal() {
            return Err(DeployError::stopped(format!(
                "{prompt} Give it as an option, or run the flow at a terminal"
            )));
        }
        self.ask(prompt)
    }
}
