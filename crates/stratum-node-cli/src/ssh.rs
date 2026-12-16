//! The way `stratum connect` reaches the exchange directory on the host: the
//! system `ssh`, or, with `--local`, the directory itself.
//!
//! Stratum implements no SSH. It builds one remote shell command per
//! operation, runs the operator's own `ssh` with it, and bounds what comes
//! back in size and in time. Every remote command runs as the operator's login
//! and needs no root. Every path put on a command line is checked against a
//! narrow alphabet first and double-quoted inside the remote script. The signed value travels on
//! standard input, never in an argument list.

use std::fs::{self, File};
use std::io::{IsTerminal as _, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::OFlags;
use rustix::process::geteuid;
use stratum_node_config::exchange::{
    parse_node_check_reply, MAX_NODE_CHECK_BYTES, NODE_CHECK_COMMAND,
};
use stratum_node_core::DidNostr;

use crate::error::CliError;

/// The most seconds one remote command may take, connection included.
pub(crate) const COMMAND_LIMIT: Duration = Duration::from_secs(60);

/// The remote exit status for "no such file".
const ABSENT: i32 = 3;
/// The remote exit status for "the directory cannot be entered by this login".
const NO_ACCESS: i32 = 8;
/// The remote exit status for "present but a link or not a regular file".
const REFUSED: i32 = 4;

/// What a bounded read of one exchange file found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Read {
    /// The file does not exist.
    Absent,
    /// The file's bytes, at most `max + 1` of them (so a caller can tell an
    /// over-long file from one of exactly `max`).
    Bytes(Vec<u8>),
}

/// Where the exchange directory is, and how to reach it.
#[derive(Debug, Clone)]
pub(crate) enum Remote {
    /// Over the system `ssh`.
    Ssh(SshRemote),
    /// On this machine (`--local`).
    Local(LocalRemote),
}

impl Remote {
    /// The host's clock in Unix seconds.
    pub(crate) fn clock(&self) -> Result<u64, CliError> {
        match self {
            Self::Ssh(ssh) => ssh.clock(),
            Self::Local(_) => crate::client::now().map(stratum_node_core::UnixTime::as_secs),
        }
    }

    /// Reads one file of the exchange directory, at most `max + 1` bytes of
    /// it, refusing a link or anything that is not a regular file.
    pub(crate) fn read(&self, name: &str, max: usize) -> Result<Read, CliError> {
        match self {
            Self::Ssh(ssh) => ssh.read(name, max),
            Self::Local(local) => local.read(name, max),
        }
    }

    /// Writes `authorization` by a temporary name in the directory and a
    /// rename.
    pub(crate) fn write_authorization(&self, line: &str) -> Result<(), CliError> {
        match self {
            Self::Ssh(ssh) => ssh.write_authorization(line),
            Self::Local(local) => local.write_authorization(line),
        }
    }

    /// Asks the host, now, over the authenticated channel of this run, whether
    /// the node account alone owns the loopback admin port and the node there
    /// reports `expect`: runs the host's own `stratum-deploy check-node` and
    /// reads its reply from that command's output. A file left on disk is
    /// never consulted.
    ///
    /// # Errors
    /// A refusal for anything but a strict, matching reply, naming the remedy
    /// when the host has no such command.
    pub(crate) fn check_node(
        &self,
        port: u16,
        account: &str,
        expect: DidNostr,
    ) -> Result<(), CliError> {
        check_account(account)?;
        let script = host_check_script(port, account, expect);
        let (code, bytes) = match self {
            Self::Ssh(ssh) => ssh.run(&script, b"", MAX_NODE_CHECK_BYTES)?,
            Self::Local(_) => run_local(&script)?,
        };
        let destination = match self {
            Self::Ssh(ssh) => ssh.destination.as_str(),
            Self::Local(_) => "this host",
        };
        let wording = match self {
            Self::Ssh(ssh) => ssh.wording,
            Self::Local(_) => Wording::Connect,
        };
        interpret_check(code, &bytes, expect, destination, wording)
    }
}

/// Whose screen the host check's messages are for: they name the remedy, and
/// the remedy differs (`stratum connect` is run again; the TUI reconnects).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wording {
    /// `stratum connect`.
    Connect,
    /// `stratum tui` once its screen is up: the message is on the status line.
    Tui,
    /// `stratum tui` before its screen exists: on the ordinary terminal.
    TuiStart,
}

/// The remote exit status of the host's check when it ran and did not pass.
const CHECK_REFUSED: i32 = 10;
/// The remote exit status of the host's check when it could not be made.
const CHECK_FAILED: i32 = 11;
/// The remote exit status of the host's check when it refused its own
/// arguments: a `stratum-deploy` that has the command but not this client's form of it.
const CHECK_BAD_ARGUMENTS: i32 = 12;

/// The one remote word that runs the host's check. `stratum-deploy` may be on
/// the login's `PATH` or in one of the places an administrator installs it.
/// The account and the DID are checked against narrow alphabets first, so the
/// script holds no quote, no space and no shell metacharacter of theirs.
fn host_check_script(port: u16, account: &str, expect: DidNostr) -> String {
    format!(
        "for p in stratum-deploy /usr/local/bin/stratum-deploy /usr/local/sbin/stratum-deploy \
         /usr/bin/stratum-deploy /usr/sbin/stratum-deploy; do \
         q=$(command -v \"$p\") && exec \"$q\" {NODE_CHECK_COMMAND} --admin-port {port} \
         --account {account} --expect-node {expect}; done; exit 127"
    )
}

/// The remedy for a host that has no `check-node`.
pub(crate) fn old_host(destination: &str) -> CliError {
    old_host_with(destination, None, Wording::Connect)
}

/// The same remedy, worded for `stratum tui`.
#[cfg(feature = "tui")]
pub(crate) fn old_host_tui(destination: &str) -> CliError {
    old_host_with(destination, None, Wording::TuiStart)
}

/// The same remedy, naming the exit status the host's command ended with.
fn old_host_with(destination: &str, code: Option<i32>, wording: Wording) -> CliError {
    let status = code.map_or_else(String::new, |code| {
        format!(" (it ended with status {code})")
    });
    let then = match wording {
        Wording::Connect => "run stratum connect again",
        Wording::Tui => "press c to check again (or start stratum tui again)",
        Wording::TuiStart => "run stratum tui again",
    };
    CliError::Refused(format!(
        "the host {destination} cannot check who owns the node's port for this run: its \
         stratum-deploy has no `{NODE_CHECK_COMMAND}` command, or is not installed where this \
         login can run it{status}. To fix this, upgrade stratum-deploy on the host (to the release that \
         matches this stratum), run the host flow again, then {then}. Nothing signed was sent"
    ))
}

/// Reads the host check's outcome: a pass only for exit 0 and the strict reply
/// that names `expect`.
fn interpret_check(
    code: i32,
    bytes: &[u8],
    expect: DidNostr,
    destination: &str,
    wording: Wording,
) -> Result<(), CliError> {
    let tui = wording == Wording::Tui;
    let start = wording == Wording::TuiStart;
    match code {
        0 => match parse_node_check_reply(bytes) {
            Some((did, uid)) if did == expect && uid != 0 => Ok(()),
            Some(_) => Err(CliError::Refused(
                "the host's check named another node, or the root account, as the owner of the \
                 node's port. Nothing signed was sent"
                    .to_owned(),
            )),
            None => Err(CliError::Refused(format!(
                "the host {destination} did not give the strict one-line reply its check command \
                 prints, so it is not taken as a pass (its stratum-deploy may be of another \
                 version: upgrade it on the host). Nothing signed was sent"
            ))),
        },
        255 => Err(CliError::Local(format!(
            "ssh to {destination} failed (exit 255) while the node's port was being checked. \
             Nothing signed was sent"
        ))),
        CHECK_REFUSED | CHECK_FAILED => Err(CliError::Refused(if start {
            "the host's check of the node's port did not pass (its message is shown above): \
             something other than the node account may answer it, or the node is not answering. \
             Nothing signed was sent. Run the host flow again, then stratum tui again"
                .to_owned()
        } else if tui {
            "the host's check of the node's port did not pass (its last line is on the status \
             line): something other than the node account may answer it, or the node is not \
             answering. Nothing signed was sent. Run the host flow again, then press c"
                .to_owned()
        } else {
            "the host's check of the node's port did not pass (its message is shown above): \
             something other than the node account may answer it, or the node is not answering. \
             Nothing signed was sent. Run the host flow again, then stratum connect again"
                .to_owned()
        })),
        CHECK_BAD_ARGUMENTS => {
            let shown = if tui {
                "its last line is on the status line"
            } else {
                "its message is shown above"
            };
            Err(CliError::Refused(format!(
                "the host {destination} has a `{NODE_CHECK_COMMAND}` command that refused the \
                 arguments this client gave it ({shown}), so its stratum-deploy is \
                 of another version than this stratum. Upgrade the older of the two to match the \
                 other. Nothing signed was sent"
            )))
        }
        // The host's command was ended by a signal (or killed at the bound):
        // not a sign of an older host. The TUI says so; `connect` keeps its text.
        -1 if tui || start => {
            Err(CliError::Refused(format!(
            "the host check on {destination} was ended by a signal or at its time limit, so it \
             did not pass. Nothing signed was sent. {}",
            if start { "Run stratum tui again" } else { "Press c to check again" }
        )))
        }
        other => Err(old_host_with(destination, Some(other), wording)),
    }
}

/// Runs `script` on this machine, as `--local` has no ssh.
fn run_local(script: &str) -> Result<(i32, Vec<u8>), CliError> {
    run_bounded(
        Path::new("sh"),
        &["-c".to_owned(), script.to_owned()],
        b"",
        (MAX_NODE_CHECK_BYTES, COMMAND_LIMIT),
        "sh",
        CliError::TimedOut("the host check did not finish within the time allowed".to_owned()),
        &StderrSink::terminal(),
    )
}

/// A node daemon account name as the host flow records it: a plain account name.
pub(crate) fn check_account(account: &str) -> Result<(), CliError> {
    if stratum_node_config::exchange::is_plain_account_name(account) {
        Ok(())
    } else {
        Err(CliError::Refused(
            "settled.json names a node account that is not a plain account name. Nothing signed \
             was sent"
                .to_owned(),
        ))
    }
}

/// `ssh`, a destination and the remote exchange directory.
#[derive(Debug, Clone)]
pub(crate) struct SshRemote {
    program: PathBuf,
    destination: String,
    dir: String,
    /// Whether ssh may ask a question (`BatchMode=yes` when it may not).
    prompting: Prompting,
    /// Where what ssh writes to standard error goes.
    sink: StderrSink,
    /// Whose remedies the host check's messages name.
    wording: Wording,
}

impl SshRemote {
    pub(crate) fn new(program: PathBuf, destination: &str, dir: &str) -> Result<Self, CliError> {
        check_destination(destination)?;
        check_exchange(dir)?;
        Ok(Self {
            program,
            destination: destination.to_owned(),
            dir: dir.to_owned(),
            prompting: Prompting::Allowed,
            sink: StderrSink::terminal(),
            wording: Wording::Connect,
        })
    }

    /// The same remote with its ssh's standard error sent to `sink` and its
    /// prompting set to `prompting`: for the TUI, which must never let ssh
    /// write over the screen or ask a question on it.
    #[cfg(feature = "tui")]
    pub(crate) fn on_screen(mut self, sink: StderrSink, prompting: Prompting) -> Self {
        self.sink = sink;
        self.prompting = prompting;
        self.wording = match prompting {
            Prompting::Allowed => Wording::TuiStart,
            Prompting::Never => Wording::Tui,
        };
        self
    }

    /// The `ssh` argument list for `script`: bounded connection and keepalive
    /// times, no terminal, the destination after `--` so it cannot be taken
    /// for an option.
    ///
    /// # Errors
    /// [`CliError::Local`] if `script` holds a single quote or a backslash.
    pub(crate) fn arguments(&self, script: &str) -> Result<Vec<String>, CliError> {
        command_arguments(&self.destination, self.prompting, script)
    }

    /// Runs `script` remotely with `stdin`, reading at most `max_out + 1`
    /// bytes of its output and waiting at most [`COMMAND_LIMIT`].
    fn run(&self, script: &str, stdin: &[u8], max_out: usize) -> Result<(i32, Vec<u8>), CliError> {
        run_bounded(
            &self.program,
            &self.arguments(script)?,
            stdin,
            (max_out, COMMAND_LIMIT),
            "ssh",
            CliError::TimedOut(format!(
                "ssh did not finish within {} seconds; check that `ssh {}` works from this \
                 machine and that the login can read the exchange directory",
                COMMAND_LIMIT.as_secs(),
                self.destination
            )),
            &self.sink,
        )
    }

    fn unreachable(&self) -> CliError {
        CliError::Local(format!(
            "ssh to {} failed (exit 255): the connection or the login was refused. Check that \
             `ssh {} true` works from this machine, that the host key is accepted, and that the \
             host allows the login the host flow printed. Nothing needs root",
            self.destination, self.destination
        ))
    }

    fn no_access(&self) -> CliError {
        CliError::Refused(format!(
            "this login cannot use the exchange directory {} on {}: it is missing, or owned by \
             another user. The host flow makes it for the login that ran `sudo stratum-deploy` \
             (its SUDO_USER), so --ssh must name that login. Nothing was signed",
            self.dir, self.destination
        ))
    }

    fn clock(&self) -> Result<u64, CliError> {
        let (code, bytes) = self.run("date -u +%s", b"", 1024)?;
        if code == 255 {
            return Err(self.unreachable());
        }
        let text = std::str::from_utf8(&bytes).unwrap_or("").trim();
        if code != 0 || text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(CliError::Protocol(
                "the host did not report its clock as seconds".to_owned(),
            ));
        }
        text.parse()
            .map_err(|_| CliError::Protocol("the host's clock reading is out of range".to_owned()))
    }

    fn read(&self, name: &str, max: usize) -> Result<Read, CliError> {
        // The client cannot open the file with `O_NOFOLLOW` from here; the
        // remote test refuses a link and a non-regular file, and what comes
        // back is bounded again on this side. A link swapped in between the
        // test and the read needs the login's own account or root, which the
        // exchange directory already trusts as far as the host does.
        // The directory is tested first, so a login that cannot enter it is told
        // so rather than that the file is absent. The path is within the alphabet
        // `check_exchange` allows and is double-quoted inside the script.
        let dir = &self.dir;
        let script = format!(
            "d=\"{dir}\"; f=\"{dir}/{name}\"; \
             if [ ! -d \"$d\" ] || [ ! -r \"$d\" ] || [ ! -x \"$d\" ]; then exit {NO_ACCESS}; fi; \
             if [ ! -e \"$f\" ] && [ ! -L \"$f\" ]; then exit {ABSENT}; fi; \
             if [ -L \"$f\" ] || [ ! -f \"$f\" ]; then exit {REFUSED}; fi; head -c {} < \"$f\"",
            max + 1
        );
        let (code, bytes) = self.run(&script, b"", max)?;
        match code {
            255 => Err(self.unreachable()),
            ABSENT => Ok(Read::Absent),
            NO_ACCESS => Err(self.no_access()),
            REFUSED => Err(CliError::Refused(format!(
                "{name} in the exchange directory is a link or not a regular file; nothing was read"
            ))),
            0 => Ok(Read::Bytes(bytes)),
            // `head` stopped by the kill after the bound: status unknown.
            -1 if bytes.len() > max => Ok(Read::Bytes(bytes)),
            _ => Err(CliError::Local(format!(
                "could not read {name} from the exchange directory (remote status {code}); the \
                 login needs read access to the directory the host flow created"
            ))),
        }
    }

    fn write_authorization(&self, line: &str) -> Result<(), CliError> {
        let dir = &self.dir;
        let script = format!(
            "umask 077; d=\"{dir}\"; \
             if [ ! -d \"$d\" ] || [ ! -w \"$d\" ] || [ ! -x \"$d\" ]; then exit {NO_ACCESS}; fi; \
             t=$(mktemp \"$d/.authorization.XXXXXX\") || exit 5; \
             if [ -d \"$d/authorization\" ]; then rm -f \"$t\"; exit 7; fi; \
             cat > \"$t\" && mv -f \"$t\" \"$d/authorization\" || {{ rm -f \"$t\"; exit 6; }}"
        );
        let mut data = line.as_bytes().to_vec();
        data.push(b'\n');
        // A chatty shell start-up file may print; a little output is ignored.
        let (code, _) = self.run(&script, &data, 1024)?;
        match code {
            0 => Ok(()),
            255 => Err(self.unreachable()),
            NO_ACCESS => Err(self.no_access()),
            _ => Err(CliError::Local(format!(
                "could not write the authorization into the exchange directory (remote status \
                 {code}); the login needs write access to it. Nothing was sent to the node"
            ))),
        }
    }
}

/// The exchange directory on this machine, for `--local`.
#[derive(Debug, Clone)]
pub(crate) struct LocalRemote {
    dir: PathBuf,
}

impl LocalRemote {
    pub(crate) fn new(dir: &str) -> Result<Self, CliError> {
        check_exchange(dir)?;
        Ok(Self { dir: dir.into() })
    }

    fn read(&self, name: &str, max: usize) -> Result<Read, CliError> {
        if !fs::metadata(&self.dir).is_ok_and(|m| m.is_dir()) {
            return Err(CliError::Refused(format!(
                "the exchange directory {} cannot be used by this login: it is missing, or owned \
                 by another user. Nothing was signed",
                self.dir.display()
            )));
        }
        let path = self.dir.join(name);
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let file = match rustix::fs::open(&path, flags, rustix::fs::Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(errno) if errno == rustix::io::Errno::NOENT => return Ok(Read::Absent),
            Err(_) => {
                return Err(CliError::Refused(format!(
                    "{name} in the exchange directory could not be opened without following a link"
                )))
            }
        };
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Err(CliError::Refused(format!(
                "{name} in the exchange directory is not a regular file; nothing was read"
            )));
        }
        let mut bytes = Vec::new();
        file.take(u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|err| CliError::Local(format!("reading {name} failed: {}", err.kind())))?;
        Ok(Read::Bytes(bytes))
    }

    fn write_authorization(&self, line: &str) -> Result<(), CliError> {
        let temporary = self
            .dir
            .join(format!(".authorization.{}", std::process::id()));
        let result = (|| {
            let mut file = File::from(rustix::fs::open(
                &temporary,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                rustix::fs::Mode::from_raw_mode(0o600),
            )?);
            file.write_all(line.as_bytes())?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            fs::rename(&temporary, self.dir.join("authorization"))
        })();
        if let Err(err) = result {
            let _ = fs::remove_file(&temporary);
            return Err(CliError::Local(format!(
                "could not write the authorization into the exchange directory: {}",
                err.kind()
            )));
        }
        Ok(())
    }
}

/// Checks that `dir` is a directory this client made and owns and that it is
/// private: used for the tunnel's socket directory.
pub(crate) fn private_directory_ok(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        m.is_dir() && m.uid() == geteuid().as_raw() && m.permissions().mode() & 0o777 == 0o700
    })
}

/// Single-quotes `text` for a POSIX shell.
pub(crate) fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn command_arguments(
    destination: &str,
    prompting: Prompting,
    script: &str,
) -> Result<Vec<String>, CliError> {
    // The login's own shell may not be POSIX (fish, csh): the one word the
    // remote shell sees is `sh -c '<script>'`, and a script holds no single
    // quote and no backslash, so every shell reads it the same way. This is
    // checked in every build, not asserted.
    if script.contains(['\'', '\\']) {
        return Err(CliError::Local(
            "internal error: a remote script held a quote or a backslash; nothing was run"
                .to_owned(),
        ));
    }
    // The user's own ssh configuration may forward an agent or X11, or
    // forward ports, for this host: a host that is not trusted gets none of
    // that from these short commands.
    let mut args: Vec<String> = [
        "-T",
        "-o",
        "ConnectTimeout=15",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "ClearAllForwardings=yes",
        // A user's `ControlMaster auto` with `ControlPersist` would leave a
        // connection to the host running after this command has ended.
        "-o",
        "ControlPath=none",
        "-o",
        "ControlMaster=no",
        "--",
    ]
    .map(str::to_owned)
    .into();
    // Before `--`, so it is an option and never the destination. With
    // `Never`, ssh fails instead of asking for a password, a passphrase or
    // a host-key decision, which nobody could answer over the screen.
    if prompting == Prompting::Never {
        let dashes = args.len() - 1;
        args.splice(
            dashes..dashes,
            ["-o".to_owned(), "BatchMode=yes".to_owned()],
        );
    }
    args.push(destination.to_owned());
    args.push(format!("sh -c '{script}'"));
    Ok(args)
}

/// An ssh destination: a host, `user@host`, or a name from the operator's
/// own ssh configuration. It must not begin with `-` and may use only a
/// narrow alphabet, so it cannot carry an option or a second word.
pub(crate) fn check_destination(destination: &str) -> Result<(), CliError> {
    let ok = !destination.is_empty()
        && destination.len() <= 255
        && !destination.starts_with('-')
        && destination
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@._:%[]+-".contains(&b));
    if ok {
        Ok(())
    } else {
        Err(CliError::Usage(
            "--ssh must be a host, user@host or a name from your ssh configuration, with no \
             spaces and not beginning with a dash"
                .to_owned(),
        ))
    }
}

/// The exchange directory: an absolute path of plain components whose last
/// component is an instance name (`[a-z0-9-]{1,32}`), as the host flow makes it.
pub(crate) fn check_exchange(dir: &str) -> Result<(), CliError> {
    let bad = || {
        CliError::Usage(
            "--exchange must be the absolute directory the host flow printed, such as \
             /run/stratum-deploy/<instance>"
                .to_owned(),
        )
    };
    if !dir.starts_with('/')
        || dir.len() > 200
        || !dir
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
    {
        return Err(bad());
    }
    let parts: Vec<&str> = dir[1..].split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return Err(bad());
    }
    if instance_of(dir).is_none() {
        return Err(bad());
    }
    Ok(())
}

/// The instance name: the last component of the exchange directory.
pub(crate) fn instance_of(dir: &str) -> Option<&str> {
    let name = dir.rsplit('/').next()?;
    let ok = (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    ok.then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_a_quote() {
        assert_eq!(quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn destinations_that_could_be_options_or_words_are_refused() {
        for bad in ["", "-oProxyCommand=x", "a b", "a;b", "a$(b)", "host\nx"] {
            assert!(check_destination(bad).is_err(), "{bad:?}");
        }
        for good in [
            "me@host.example",
            "stratum-host",
            "[2001:db8::1]",
            "10.0.0.1",
        ] {
            assert!(check_destination(good).is_ok(), "{good:?}");
        }
    }

    #[test]
    fn exchange_directories_must_have_the_hosts_shape() {
        for bad in [
            "run/x",
            "/run/../x",
            "/run//x",
            "/run/stratum-deploy/Up",
            "/run/it's/x",
            "/run/x y/z",
            "/",
            "/run/stratum-deploy/",
        ] {
            assert!(check_exchange(bad).is_err(), "{bad:?}");
        }
        assert!(check_exchange("/run/stratum-deploy/node-1").is_ok());
        assert_eq!(instance_of("/run/stratum-deploy/node-1"), Some("node-1"));
    }

    fn local(dir: &Path) -> LocalRemote {
        LocalRemote {
            dir: dir.to_owned(),
        }
    }

    #[test]
    fn a_local_read_refuses_a_link_and_a_directory_and_bounds_the_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let remote = local(tmp.path());
        assert_eq!(remote.read("challenge.json", 10).unwrap(), Read::Absent);
        fs::write(tmp.path().join("challenge.json"), b"0123456789abcdef").unwrap();
        // One byte more than the bound, so an over-long file is told from an exact one.
        assert_eq!(
            remote.read("challenge.json", 10).unwrap(),
            Read::Bytes(b"0123456789a".to_vec())
        );
        fs::rename(tmp.path().join("challenge.json"), tmp.path().join("real")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("real"), tmp.path().join("challenge.json"))
            .unwrap();
        assert!(matches!(
            remote.read("challenge.json", 10),
            Err(CliError::Refused(_))
        ));
        fs::create_dir(tmp.path().join("result.json")).unwrap();
        assert!(matches!(
            remote.read("result.json", 10),
            Err(CliError::Refused(_))
        ));
    }

    #[test]
    fn a_local_write_replaces_the_name_by_a_rename_and_leaves_no_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let remote = local(tmp.path());
        // A planted link at the name is replaced, never followed.
        let victim = tmp.path().join("victim");
        fs::write(&victim, b"keep").unwrap();
        std::os::unix::fs::symlink(&victim, tmp.path().join("authorization")).unwrap();
        remote.write_authorization("Nostr abc").unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        let written = tmp.path().join("authorization");
        assert!(fs::symlink_metadata(&written).unwrap().is_file());
        assert_eq!(fs::read(&written).unwrap(), b"Nostr abc\n");
        let names: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|n| !n.starts_with(".authorization.")),
            "{names:?}"
        );
    }

    #[test]
    fn s5_every_ssh_command_refuses_agent_x11_and_other_forwards_and_puts_the_destination_after_dashes(
    ) {
        let remote = SshRemote::new(
            "ssh".into(),
            "alice@host.example",
            "/run/stratum-deploy/forum",
        )
        .expect("valid");
        let args = remote.arguments("date -u +%s").expect("plain");
        for option in [
            "ForwardAgent=no",
            "ForwardX11=no",
            "ClearAllForwardings=yes",
            "ControlPath=none",
            "ControlMaster=no",
        ] {
            assert!(args.iter().any(|a| a == option), "{option} in {args:?}");
        }
        let dashes = args.iter().position(|a| a == "--").expect("--");
        assert_eq!(args[dashes + 1], "alice@host.example");
        assert_eq!(args[dashes + 2], "sh -c 'date -u +%s'");
        assert_eq!(args.len(), dashes + 3);
    }

    #[test]
    fn s5_the_forward_refuses_agent_and_x11_is_not_handed_to_a_master_and_keeps_its_own_forward() {
        let args = tunnel_arguments(
            Path::new("ssh"),
            Path::new("/run/user/1/stratum-ab/admin.sock"),
            "alice@host.example",
            7460,
            Prompting::Allowed,
        );
        assert!(
            !args.iter().any(|a| a.starts_with("BatchMode")),
            "stratum connect may still prompt on its own terminal: {args:?}"
        );
        for option in [
            "ForwardAgent=no",
            "ForwardX11=no",
            "ControlPath=none",
            "ControlMaster=no",
            "ExitOnForwardFailure=yes",
        ] {
            assert!(args.iter().any(|a| a == option), "{option} in {args:?}");
        }
        // The forward is the one thing it must keep.
        assert!(!args.iter().any(|a| a == "ClearAllForwardings=yes"));
        let l = args.iter().position(|a| a == "-L").expect("-L");
        assert_eq!(
            args[l + 1],
            "/run/user/1/stratum-ab/admin.sock:127.0.0.1:7460"
        );
        assert_eq!(args[l + 2], "--");
        assert_eq!(args[l + 3], "alice@host.example");
        // No option that weakens host-key checking is ever set.
        assert!(!args.iter().any(|a| a.contains("StrictHostKeyChecking")));
    }

    #[test]
    fn a_host_check_ended_by_a_signal_is_not_called_an_older_host_on_the_screen() {
        let node = stratum_node_core::NostrSecretKey::from_bytes(&[7; 32])
            .expect("key")
            .public();
        let tui = interpret_check(-1, b"", node, "h", Wording::Tui).expect_err("refused");
        assert!(tui.to_string().contains("signal"), "{tui}");
        assert!(!tui.to_string().contains("older"), "{tui}");
        assert!(!tui.to_string().contains("no `check-node`"), "{tui}");
        // `stratum connect` keeps its wording.
        let connect = interpret_check(-1, b"", node, "h", Wording::Connect).expect_err("refused");
        assert!(
            connect.to_string().contains("has no `check-node`"),
            "{connect}"
        );
    }

    #[test]
    fn sd_a_forward_opened_under_a_full_screen_interface_fails_instead_of_prompting() {
        let args = tunnel_arguments(
            Path::new("ssh"),
            Path::new("/run/user/1/stratum-ab/admin.sock"),
            "alice@host.example",
            7460,
            Prompting::Never,
        );
        let dashes = args.iter().position(|a| a == "--").expect("--");
        let batch = args
            .iter()
            .position(|a| a == "BatchMode=yes")
            .expect("BatchMode");
        assert!(
            batch < dashes,
            "an option, not part of the destination: {args:?}"
        );
        assert_eq!(args[batch - 1], "-o");
        assert_eq!(args[dashes + 1], "alice@host.example");
    }

    #[test]
    fn scripts_have_no_single_quote_or_backslash_and_quote_the_paths() {
        let remote = SshRemote::new("ssh".into(), "h", "/run/stratum-deploy/forum").expect("valid");
        // `arguments` refuses a quote or a backslash in every build.
        assert!(remote
            .arguments("d=\"/run/stratum-deploy/forum\"; echo \"$d\"")
            .is_ok());
        assert!(remote.arguments("echo 'x'").is_err());
        assert!(remote.arguments("echo \\x").is_err());
    }
}

/// Runs `program` with `args` and `stdin`, reads at most `max_out + 1` bytes of
/// its output and waits at most [`COMMAND_LIMIT`]; `timed_out` is the error for
/// a command that does not finish. Standard error is shown, sanitised.
fn run_bounded(
    program: &Path,
    args: &[String],
    stdin: &[u8],
    (max_out, timeout): (usize, Duration),
    what: &str,
    timed_out: CliError,
    sink: &StderrSink,
) -> Result<(i32, Vec<u8>), CliError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| {
            CliError::Local(format!(
                "could not start `{}`: {}; stratum connect needs the system {what}",
                program.display(),
                err.kind()
            ))
        })?;
    let echo = child
        .stderr
        .take()
        .map(|stderr| echo_stderr(stderr, sink.clone()));
    let mut input = child.stdin.take();
    let data = stdin.to_vec();
    let writer = thread::spawn(move || {
        if let Some(input) = input.as_mut() {
            let _ = input.write_all(&data);
        }
        drop(input);
    });
    let limit = u64::try_from(max_out).unwrap_or(u64::MAX).saturating_add(1);
    let mut output = child.stdout.take();
    let (sender, receiver) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(output) = output.as_mut() {
            let _ = output.take(limit).read_to_end(&mut bytes);
        }
        let _ = sender.send(bytes.len() > max_out);
        bytes
    });
    let started = Instant::now();
    let mut over = false;
    let code = loop {
        if let Ok(exceeded) = receiver.try_recv() {
            // The output ended or passed its bound; a command that is
            // over the bound is stopped, any other is awaited to its end.
            if exceeded {
                over = true;
                let _ = child.kill();
            }
        }
        if let Some(status) = child.try_wait().ok().flatten() {
            break if over { None } else { status.code() };
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = writer.join();
            let _ = reader.join();
            if let Some(echo) = echo {
                echo.finish(ECHO_JOIN);
            }
            return Err(timed_out);
        }
        thread::sleep(Duration::from_millis(20));
    };
    let _ = writer.join();
    if let Some(echo) = echo {
        echo.finish(ECHO_JOIN);
    }
    let bytes = reader.join().unwrap_or_default();
    Ok((code.unwrap_or(-1), bytes))
}

/// How long to wait for the thread that shows standard error to finish once
/// its child is gone. A process that inherited the pipe can hold it open; the
/// thread is then left to end by itself.
const ECHO_JOIN: Duration = Duration::from_secs(2);

/// The thread that shows a child's standard error, and a signal that it ended.
#[derive(Debug)]
struct Echo {
    handle: thread::JoinHandle<()>,
    done: mpsc::Receiver<()>,
}

impl Echo {
    /// Waits at most `within` for the thread to end, and joins it if it did.
    fn finish(self, within: Duration) {
        if self.done.recv_timeout(within).is_ok() || self.handle.is_finished() {
            let _ = self.handle.join();
        }
    }
}

/// The most of the remote side's standard error that is shown.
const STDERR_LIMIT: u64 = 64 * 1024;

/// Where the lines `ssh` writes to standard error go: the terminal (the
/// default, and what `stratum connect` uses), or, while the TUI owns the
/// screen, a channel the TUI shows in its status line.
#[derive(Debug, Clone, Default)]
pub(crate) struct StderrSink {
    channel: std::sync::Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<String>>>>,
}

impl StderrSink {
    /// A sink that writes to the terminal.
    pub(crate) fn terminal() -> Self {
        Self::default()
    }

    /// From now on, sends each sanitised line to `lines` instead of the
    /// terminal.
    #[cfg(feature = "tui")]
    pub(crate) fn route_to(&self, lines: std::sync::mpsc::Sender<String>) {
        if let Ok(mut channel) = self.channel.lock() {
            *channel = Some(lines);
        }
    }

    /// Delivers one already sanitised line.
    fn deliver(&self, text: &str) {
        let channel = self.channel.lock().ok().and_then(|guard| guard.clone());
        match channel {
            Some(lines) => {
                let _ = lines.send(text.to_owned());
            }
            None => {
                let _ = crate::output::Output::default().note(&format!("ssh: {text}"));
            }
        }
    }
}

/// Shows what the `ssh` child writes to standard error, line by line, with
/// every control character, escape sequence and bidirectional control written
/// as an escape. The host chooses these bytes, and they would otherwise reach
/// the operator's terminal ahead of the signing screen. A bounded amount is
/// shown; the rest is read and dropped so that the child never blocks on it.
fn echo_stderr(stderr: std::process::ChildStderr, sink: StderrSink) -> Echo {
    let (sender, done) = mpsc::channel();
    let handle = thread::spawn(move || {
        use std::io::BufRead as _;
        let mut shown = std::io::BufReader::new(stderr.take(STDERR_LIMIT));
        let mut line = Vec::new();
        while shown.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line);
            sink.deliver(&crate::output::sanitize(text.trim_end()));
            line.clear();
        }
        let mut rest = shown.into_inner().into_inner();
        let _ = std::io::copy(&mut rest, &mut std::io::sink());
        let _ = sender.send(());
    });
    Echo { handle, done }
}

/// The supervisor of the forward: `sh -c SUPERVISOR sh <parent> <socket> <dir>
/// <ssh program> <ssh arguments>...`.
///
/// It runs ssh in the same process group as this client, so that ssh can ask
/// for a passphrase, a password or a host-key decision on the terminal, which
/// a background group may not do. It stops ssh and cleans up when the parent
/// has gone, when the socket directory has been removed, when it is sent TERM
/// (what [`Tunnel`]'s drop does), or when ssh has ended, and exits with ssh's
/// status. The stop is a TERM and, a second later, a KILL: a process may have
/// inherited an ignored SIGTERM from whatever started this one (a CI runner
/// does).
///
/// The ignored `PIPE`, `HUP` and `INT` are inherited by ssh (an ignored signal
/// stays ignored across `exec`), so a Ctrl-C does not stop ssh directly: it
/// stops when the supervisor ends it, a second or two after the client has
/// gone.
///
/// Three things keep the clean-up alive when the client is gone: `PIPE`, `HUP`
/// and `INT` are ignored (a Ctrl-C reaches this group too, and the supervisor
/// must outlive it to remove the socket); its own standard error goes to
/// `/dev/null` once ssh holds the pipe (a write to a pipe nobody reads would
/// otherwise end it before the clean-up, and Rust starts children with `SIGPIPE`
/// at its default); and it waits on `wait`, which a trapped TERM interrupts, not
/// on a foreground `sleep`.
const SUPERVISOR: &str = r#"parent=$1; sock=$2; dir=$3; shift 3
trap '' PIPE HUP INT
stop=
trap 'stop=1' TERM
exec 3>&2
exec 2>/dev/null
"$@" 2>&3 3>&- &
p=$!
exec 3>&-
s=
while [ -z "$stop" ] && [ -d "$dir" ] && kill -0 "$parent" 2>/dev/null && kill -0 "$p" 2>/dev/null; do
  sleep 1 &
  s=$!
  wait "$s"
done
[ -n "$s" ] && kill "$s" 2>/dev/null
if kill -0 "$p" 2>/dev/null; then
  kill "$p" 2>/dev/null
  sleep 1
  if kill -0 "$p" 2>/dev/null; then kill -9 "$p" 2>/dev/null; fi
fi
wait "$p"
code=$?
rm -f "$sock"
rmdir "$dir" 2>/dev/null
exit "$code""#;

/// Whether the `ssh` that holds a forward may ask the operator something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prompting {
    /// On an ordinary terminal: a password, a passphrase, a host key question.
    Allowed,
    /// `BatchMode=yes`: ssh fails instead of asking. For a forward opened
    /// while a full-screen interface owns the terminal and its keys.
    Never,
}

/// The program and arguments of the `ssh` that holds the forward.
///
/// `ExitOnForwardFailure` covers only the local bind; whether the host allows
/// the forward is learned on the first request through it. `ControlPath=none`
/// keeps this ssh from handing the forward to a multiplexing master of the
/// user's and exiting, and `ForwardAgent=no`, `ForwardX11=no` keep the user's
/// configuration from giving the host an agent.
pub(crate) fn tunnel_arguments(
    program: &Path,
    socket: &Path,
    destination: &str,
    admin_port: u16,
    prompting: Prompting,
) -> Vec<String> {
    let mut args = vec![program.display().to_string()];
    for word in [
        "-N",
        "-T",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "ConnectTimeout=15",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "StreamLocalBindMask=0177",
        "-o",
        "StreamLocalBindUnlink=yes",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "ControlPath=none",
        "-o",
        "ControlMaster=no",
    ] {
        args.push(word.to_owned());
    }
    if prompting == Prompting::Never {
        args.push("-o".to_owned());
        args.push("BatchMode=yes".to_owned());
    }
    args.push("-L".to_owned());
    args.push(format!("{}:127.0.0.1:{admin_port}", socket.display()));
    args.push("--".to_owned());
    args.push(destination.to_owned());
    args
}

/// How long to wait for the forward's socket to appear when nobody can answer a
/// prompt.
const FORWARD_WAIT: Duration = Duration::from_secs(25);
/// The same at a terminal: ssh may be asking for a passphrase, a password or a
/// host-key decision, and the forward is not dropped in the middle of an answer.
const FORWARD_WAIT_PROMPTING: Duration = Duration::from_secs(180);

/// An `ssh -L` forward from a Unix socket in a private directory on this
/// machine to the node's loopback admin port on the host.
///
/// A TCP port on this machine's loopback can be bound first by any local user,
/// and once bound it is reachable by all of them. A socket inside a directory
/// this client made with mode 0700 is neither. The `ssh` child lives as long
/// as the value: dropping it kills the child and removes the directory.
#[derive(Debug)]
pub(crate) struct Tunnel {
    child: std::process::Child,
    reaped: bool,
    stderr_thread: Option<Echo>,
    dir: PathBuf,
    socket: PathBuf,
}

impl Tunnel {
    /// Opens the forward and waits until its socket exists and is ours,
    /// writing what `ssh` says to the terminal.
    pub(crate) fn open(
        program: &Path,
        destination: &str,
        admin_port: u16,
    ) -> Result<Self, CliError> {
        Self::open_routed(
            program,
            destination,
            admin_port,
            &StderrSink::terminal(),
            Prompting::Allowed,
        )
    }

    /// As [`open`](Self::open), sending what `ssh` says to `sink`.
    pub(crate) fn open_routed(
        program: &Path,
        destination: &str,
        admin_port: u16,
        sink: &StderrSink,
        prompting: Prompting,
    ) -> Result<Self, CliError> {
        check_destination(destination)?;
        let dir = private_run_directory()?;
        let socket = dir.join("admin.sock");
        let args = tunnel_arguments(program, &socket, destination, admin_port, prompting);
        // A small supervisor runs ssh and ends it, and removes the socket and
        // its directory, as soon as this process is gone for any reason:
        // Ctrl-C, SIGTERM or SIGKILL included, none of which this process can
        // catch without unsafe code. It stays in this process's group, the
        // terminal's foreground group, so that ssh can prompt.
        let spawned = Command::new("sh")
            .arg("-c")
            .arg(SUPERVISOR)
            .arg("sh")
            .arg(std::process::id().to_string())
            .arg(&socket)
            .arg(&dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(err) => {
                let _ = fs::remove_dir(&dir);
                return Err(CliError::Local(format!(
                    "could not start the ssh forward: {}",
                    err.kind()
                )));
            }
        };
        let stderr_thread = child
            .stderr
            .take()
            .map(|stderr| echo_stderr(stderr, sink.clone()));
        let mut tunnel = Self {
            child,
            reaped: false,
            stderr_thread,
            dir,
            socket,
        };
        let started = Instant::now();
        let wait = if std::io::stdin().is_terminal() {
            FORWARD_WAIT_PROMPTING
        } else {
            FORWARD_WAIT
        };
        loop {
            if let Some(status) = tunnel.child.try_wait().ok().flatten() {
                tunnel.reaped = true;
                return Err(CliError::Local(format!(
                    "the ssh forward to {destination} ended at once (status {}). The messages \
                     ssh printed above say why (the login, the host key, or a bind that failed). \
                     Nothing was sent to the node",
                    status
                        .code()
                        .map_or_else(|| "signal".to_owned(), |c| c.to_string())
                )));
            }
            let ours = fs::symlink_metadata(&tunnel.socket).is_ok_and(|m| {
                use std::os::unix::fs::FileTypeExt as _;
                m.file_type().is_socket() && m.uid() == geteuid().as_raw()
            });
            if ours {
                return Ok(tunnel);
            }
            if started.elapsed() >= wait {
                return Err(CliError::TimedOut(format!(
                    "the ssh forward to {destination} did not come up within {} seconds",
                    wait.as_secs()
                )));
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// The socket at the end of the forward.
    pub(crate) fn socket(&self) -> &Path {
        &self.socket
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // The socket and its directory go first. The supervisor polls for its
        // directory, so this ends it whatever signals it was started with: a
        // CI runner starts processes with SIGTERM ignored, and a shell cannot
        // trap a signal that was ignored when it started. Nothing that waits
        // can then leave them behind, either.
        let _ = fs::remove_file(&self.socket);
        let _ = fs::remove_dir(&self.dir);
        if !self.reaped {
            self.stop_supervisor();
            self.reaped = true;
        }
        if let Some(echo) = self.stderr_thread.take() {
            echo.finish(ECHO_JOIN);
        }
    }
}

impl Tunnel {
    /// Hints TERM to the supervisor (it then sends ssh TERM and, a second
    /// later, KILL) and waits for it a bounded time; the supervisor also ends by
    /// itself, within a second, now that its directory is gone. Only a
    /// supervisor that has not ended in that time is killed outright. That is
    /// the one path that can leave an ssh running, because the clean-up that
    /// would have ended it is the supervisor's own.
    fn stop_supervisor(&mut self) {
        let pid = i32::try_from(self.child.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw);
        if let Some(pid) = pid {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let started = Instant::now();
        while started.elapsed() < SUPERVISOR_STOP_WAIT {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// How long [`Tunnel`]'s drop waits for the supervisor to stop ssh and clean up.
const SUPERVISOR_STOP_WAIT: Duration = Duration::from_secs(6);

/// Makes a fresh directory for the forward's socket: mode 0700, owned by this
/// user, with a random name, under `$XDG_RUNTIME_DIR` when that is set to an
/// absolute directory, else under `$TMPDIR` or `/tmp`. The creation fails if
/// the name exists, as `mkdtemp` does, and the result is checked.
fn private_run_directory() -> Result<PathBuf, CliError> {
    let base = ["XDG_RUNTIME_DIR", "TMPDIR"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|p| p.is_absolute() && p.is_dir())
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let mut random = [0u8; 6];
    getrandom::fill(&mut random)
        .map_err(|_| CliError::Local("no random bytes for the socket directory".to_owned()))?;
    let name = hex::encode(random);
    let dir = base.join(format!("stratum-{name}"));
    // A socket path must fit in sun_path (104 bytes on macOS).
    if dir.join("admin.sock").as_os_str().len() > 100 {
        return Err(CliError::Local(
            "the socket path would be too long; set XDG_RUNTIME_DIR or TMPDIR to a shorter directory"
                .to_owned(),
        ));
    }
    std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
        .create(&dir)
        .map_err(|err| {
            CliError::Local(format!(
                "could not make the socket directory: {}",
                err.kind()
            ))
        })?;
    if !private_directory_ok(&dir) {
        let _ = fs::remove_dir(&dir);
        return Err(CliError::Local(
            "the socket directory is not private to this user; nothing was forwarded".to_owned(),
        ));
    }
    Ok(dir)
}

/// Run the fixed telemetry reader, with the same transport restrictions and
/// output bounds as the host checks. Never ask for input over the TUI.
#[cfg(feature = "tui")]
#[expect(
    clippy::fn_params_excessive_bools,
    reason = "matches the activity flag on the wire"
)]
pub(crate) fn hardware_read(
    remote: Option<(&Path, &str)>,
    activity: bool,
    sink: &StderrSink,
) -> Result<Vec<u8>, CliError> {
    const LIMIT: usize = 1024 * 1024;
    let (program, args) = match remote {
        Some((program, dest)) => {
            check_destination(dest)?;
            (
                program,
                command_arguments(dest, Prompting::Never, "exec sh -s")?,
            )
        }
        None => (Path::new("/bin/sh"), vec!["-s".to_owned()]),
    };
    let (code, bytes) = run_bounded(
        program,
        &args,
        if activity {
            concat!("activity=1\n", include_str!("tui/hardware.sh")).as_bytes()
        } else {
            concat!("activity=0\n", include_str!("tui/hardware.sh")).as_bytes()
        },
        (LIMIT, Duration::from_secs(7)),
        "telemetry reader",
        CliError::TimedOut("telemetry reader timed out".into()),
        sink,
    )?;
    if code != 0 || bytes.len() > LIMIT {
        return Err(CliError::Local("cannot read host telemetry".into()));
    }
    Ok(bytes)
}
