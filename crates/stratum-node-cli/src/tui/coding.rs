//! Explicit hand-off to a local executable or a separately authenticated
//! member workspace. The operator's SSH session never receives keystrokes.
use std::io;
use std::os::unix::{
    fs::MetadataExt,
    process::{CommandExt, ExitStatusExt},
};
use std::path::PathBuf;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use nix::sys::signal::{SigSet, SigmaskHow, Signal as MaskSignal};
use rustix::process::{kill_process_group, waitpid, Pid, Signal, WaitOptions};
use rustix::termios::{tcgetattr, tcgetpgrp, tcsetattr, tcsetpgrp, OptionalActions};

use super::{safe_text, TuiOptions};

const LOCAL: [(&str, &str); 4] = [
    ("Codex", "codex"),
    ("Claude Code", "claude"),
    ("OpenCode", "opencode"),
    ("Antigravity", "agy"),
];
const WORKSPACE: usize = LOCAL.len();

#[derive(Debug, Clone, Default)]
pub(super) struct Menu {
    member: Option<(crate::CanonicalOrigin, PathBuf)>,
    selected: usize,
    pub(super) confirm: bool,
    pub(super) launch: bool,
    note: String,
}

impl Menu {
    pub(super) fn configure(&mut self, options: &TuiOptions) {
        self.member = options
            .member_origin
            .clone()
            .zip(options.member_key_file.clone());
    }

    #[expect(
        clippy::fn_params_excessive_bools,
        reason = "binary navigation direction"
    )]
    pub(super) fn select(&mut self, forward: bool) {
        self.confirm = false;
        self.note.clear();
        self.selected = (self.selected + if forward { 1 } else { WORKSPACE }) % (WORKSPACE + 1);
    }

    pub(super) fn enter(&mut self) {
        if self.selected == WORKSPACE && self.member.is_none() {
            self.note =
                "Supply --member-origin and --member-key-file when starting the TUI.".into();
        } else {
            self.confirm = true;
        }
    }

    pub(super) fn lines(&self) -> Vec<String> {
        let mut rows = vec![
            "  LOCAL  /  current directory".into(),
            format!(
                "  {}",
                std::env::current_dir()
                    .map_or_else(|_| "?".into(), |p| safe_text(&p.to_string_lossy(), 68))
            ),
        ];
        let pointer = |i| if self.selected == i { "  ▶" } else { "   " };
        for (i, (label, executable)) in LOCAL.iter().enumerate() {
            rows.push(format!("{}  {label:<20} {executable}", pointer(i)));
        }
        rows.extend([
            String::new(),
            "  STRATUM  /  private member workspace".into(),
            format!("{}  Attach via member gate", pointer(WORKSPACE)),
            self.member.as_ref().map_or_else(
                || "     Needs --member-origin and --member-key-file".into(),
                |(origin, _)| format!("     {origin}"),
            ),
            "     Run codex, claude, opencode or agy in a work shell.".into(),
            "     Detach with Ctrl-b then d to return here.".into(),
            String::new(),
            if self.confirm {
                if self.selected == WORKSPACE {
                    "  Attach to the member workspace?  y:yes  Esc:cancel".into()
                } else {
                    format!(
                        "  Run {} locally in this directory?  y:yes  Esc:cancel",
                        LOCAL[self.selected].1
                    )
                }
            } else {
                "  j/k:select   Enter:review   Exit the tool to return to Stratum.".into()
            },
            self.note.clone(),
        ]);
        rows
    }

    fn command(&self) -> std::io::Result<Command> {
        let mut command = if let Some((_, bin)) = LOCAL.get(self.selected) {
            Command::new(bin)
        } else {
            let (origin, key) = self
                .member
                .as_ref()
                .ok_or_else(|| std::io::Error::other("missing member credentials"))?;
            let mut child = Command::new(std::env::current_exe()?);
            child
                .arg("attach")
                .arg("--origin")
                .arg(origin.to_string())
                .arg("--key-file")
                .arg(key);
            child
        };
        for var in [
            "STRATUM_KEY_FILE",
            "STRATUM_ORIGIN",
            "STRATUM_CONNECT",
            "STRATUM_URL",
            "STRATUM_CA_FILE",
        ] {
            command.env_remove(var);
        }
        Ok(command)
    }

    pub(super) fn run(&mut self, stop: &AtomicUsize) {
        self.launch = false;
        self.confirm = false;
        self.note = match self.command().and_then(|command| foreground(command, stop)) {
            Ok(status) if status.success() => "  Returned to Stratum.".to_owned(),
            Ok(status) => format!("  Exited with {status}."),
            Err(e) => format!("  Could not launch: {e}. Check the executable is on PATH."),
        };
    }
}

/// Compare public identities as well as file aliases. Loading follows the
/// CLI's normal owner, symlink and mode checks. No key bytes are retained.
pub(super) fn same_key(a: &std::path::Path, b: &std::path::Path) -> Result<bool, crate::CliError> {
    if a == b
        || matches!((a.metadata(), b.metadata()), (Ok(x),Ok(y)) if x.dev()==y.dev() && x.ino()==y.ino())
    {
        return Ok(true);
    }
    let public = |path: &std::path::Path| {
        crate::key::load_key_file(path)
            .map(|key| key.public())
            .map_err(|source| crate::CliError::KeyFile {
                path: path.to_owned(),
                source,
            })
    };
    Ok(public(a)? == public(b)?)
}

/// Give the tool its own foreground group. Ctrl-C while it is in cooked
/// mode then reaches the tool without killing the client or SSH supervisor.
fn foreground(mut command: Command, stop: &AtomicUsize) -> io::Result<ExitStatus> {
    let tty = io::stdin();
    let parent = tcgetpgrp(&tty)?;
    let saved = tcgetattr(&tty)?;
    let mut child = command.process_group(0).spawn()?;
    let group = Pid::from_child(&child);
    if let Err(err) = tcsetpgrp(&tty, group) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(err.into());
    }
    let result = wait_tool(group, stop);
    // A background process may only reclaim the terminal while SIGTTOU
    // is blocked. Block it on this thread only, after spawning the tool.
    let mut mask = SigSet::empty();
    mask.add(MaskSignal::SIGTTOU);
    let previous = mask.thread_swap_mask(SigmaskHow::SIG_BLOCK)?;
    let reclaim = tcsetpgrp(&tty, parent);
    let restore = tcsetattr(&tty, OptionalActions::Now, &saved);
    previous.thread_set_mask()?;
    reclaim?;
    restore?;
    result
}

fn wait_tool(group: Pid, stop: &AtomicUsize) -> io::Result<ExitStatus> {
    // Only an external stop of Stratum comes through this flag. Give the
    // child group time to clean up, even if the leader ignores hangups.
    let mut stopping = None;
    let mut escalation = [(1, Signal::TERM), (3, Signal::KILL)]
        .into_iter()
        .peekable();
    loop {
        if stopping.is_none() && stop.load(Ordering::Relaxed) != 0 {
            stopping = Some(Instant::now());
            let _ = kill_process_group(group, Signal::HUP);
            let _ = kill_process_group(group, Signal::CONT);
        }
        if let Some(start) = stopping {
            let elapsed = start.elapsed().as_secs();
            if let Some((_, signal)) = escalation.next_if(|(secs, _)| elapsed >= *secs) {
                let _ = kill_process_group(group, signal);
            }
            if elapsed >= 4 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "coding tool did not stop",
                ));
            }
        }
        match waitpid(Some(group), WaitOptions::UNTRACED | WaitOptions::NOHANG) {
            Ok(Some((_, status))) if status.stopped() => {
                // Includes a fast startup read (SIGTTIN) before tcsetpgrp.
                // There is no background job list in the operator UI.
                let _ = kill_process_group(group, Signal::CONT);
            }
            Ok(Some((_, status))) => return Ok(ExitStatus::from_raw(status.as_raw())),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operator_key_aliases_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("operator");
        let link = dir.path().join("member");
        crate::key::generate_key_file(&key).unwrap();
        std::fs::hard_link(&key, &link).unwrap();
        assert!(same_key(&key, &link).unwrap());
        assert!(same_key(&key, &key).unwrap());
        let copy = dir.path().join("copy");
        std::fs::copy(&key, &copy).unwrap();
        assert!(same_key(&key, &copy).unwrap());
        let distinct = dir.path().join("distinct");
        crate::key::generate_key_file(&distinct).unwrap();
        assert!(!same_key(&key, &distinct).unwrap());
    }

    #[test]
    #[expect(
        clippy::zombie_processes,
        reason = "wait_tool reaps the child with waitpid"
    )]
    fn stopping_stratum_reaps_a_tool_that_ignores_hangup() {
        use std::io::Read as _;
        use std::process::Stdio;
        let mut child = Command::new("sh")
            .args(["-c", "trap '' HUP; printf R; exec sleep 15"])
            .process_group(0)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let group = Pid::from_child(&child);
        let mut ready = [0];
        child.stdout.take().unwrap().read_exact(&mut ready).unwrap();
        let result = wait_tool(group, &AtomicUsize::new(1)).unwrap();
        assert_eq!(result.signal(), Some(signal_hook::consts::SIGTERM));
    }

    #[test]
    fn coding_only_launches_named_tools_or_an_explicit_member_attach() {
        let mut menu = Menu::default();
        for (_, bin) in LOCAL {
            let command = menu.command().unwrap();
            assert_eq!(command.get_program(), bin);
            assert_eq!(command.get_args().len(), 0);
            menu.select(true);
        }
        menu.enter();
        assert!(!menu.confirm);
        assert!(menu.command().is_err());
        menu.member = Some((
            "https://member.example".parse().unwrap(),
            "member.nsec".into(),
        ));
        menu.enter();
        assert!(menu.confirm);
        let command = menu.command().unwrap();
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "attach",
                "--origin",
                "https://member.example",
                "--key-file",
                "member.nsec"
            ]
        );
        assert!(command
            .get_envs()
            .any(|(k, v)| k == "STRATUM_KEY_FILE" && v.is_none()));
        menu.select(true);
        assert!(!menu.confirm);
    }
}
