//! Explicit hand-off to a local executable or a separately authenticated
//! member workspace. The operator's SSH session never receives keystrokes.
use std::path::PathBuf;
use std::process::Command;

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

    pub(super) fn run(&mut self) {
        self.launch = false;
        self.confirm = false;
        self.note = match self.command().and_then(|mut command| command.status()) {
            Ok(status) if status.success() => "  Returned to Stratum.".to_owned(),
            Ok(status) => format!("  Exited with {status}."),
            Err(e) => format!("  Could not launch: {e}. Check the executable is on PATH."),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
