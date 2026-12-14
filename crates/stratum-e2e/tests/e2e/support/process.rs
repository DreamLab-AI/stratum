//! Child processes whose output goes to files and which are killed on
//! drop, whatever the test's outcome.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use rustix::process::{kill_process, Pid, Signal};

static SPAWNED: AtomicU32 = AtomicU32::new(0);

/// Which output file to read.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Stream {
    Stdout,
    Stderr,
}

/// A running child. Standard output and error go to files, so a child
/// that writes a lot (the gate's request log) never blocks on a full pipe.
#[derive(Debug)]
pub(crate) struct Proc {
    name: String,
    child: Option<Child>,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl Proc {
    /// Starts `command` with its output in `logs/<name>-<n>.{out,err}`.
    pub(crate) fn spawn(name: &str, mut command: Command, logs: &Path) -> Self {
        let n = SPAWNED.fetch_add(1, Ordering::Relaxed);
        let stdout = logs.join(format!("{name}-{n}.out"));
        let stderr = logs.join(format!("{name}-{n}.err"));
        let child = command
            .stdin(Stdio::null())
            .stdout(File::create(&stdout).expect("stdout file"))
            .stderr(File::create(&stderr).expect("stderr file"))
            .spawn()
            .unwrap_or_else(|err| panic!("start {name}: {err}"));
        Self {
            name: name.to_owned(),
            child: Some(child),
            stdout,
            stderr,
        }
    }

    /// The child's process ID.
    pub(crate) fn pid(&self) -> u32 {
        self.child.as_ref().expect("running").id()
    }

    /// The child's output so far, for failure messages.
    pub(crate) fn logs(&self) -> String {
        format!(
            "--- {} stdout\n{}\n--- {} stderr\n{}",
            self.name,
            self.read(Stream::Stdout),
            self.name,
            self.read(Stream::Stderr)
        )
    }

    /// The whole of one output file so far.
    pub(crate) fn read(&self, stream: Stream) -> String {
        let path = match stream {
            Stream::Stdout => &self.stdout,
            Stream::Stderr => &self.stderr,
        };
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// The exit status, if the child has exited.
    pub(crate) fn exited(&mut self) -> Option<ExitStatus> {
        self.child
            .as_mut()
            .and_then(|child| child.try_wait().expect("try_wait"))
    }

    /// Waits for a line of `stream` that `pick` accepts. Panics with the
    /// child's output if the child exits first or `timeout` passes.
    pub(crate) fn wait_line<T>(
        &mut self,
        stream: Stream,
        timeout: Duration,
        pick: impl Fn(&str) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(found) = self.read(stream).lines().find_map(&pick) {
                return found;
            }
            if let Some(status) = self.exited() {
                panic!("{} exited ({status}) early:\n{}", self.name, self.logs());
            }
            assert!(
                Instant::now() < deadline,
                "{} printed no expected line within {timeout:?}:\n{}",
                self.name,
                self.logs()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Sends SIGTERM and waits up to ten seconds for a clean exit, then
    /// kills. Returns the exit status.
    pub(crate) fn terminate(&mut self) -> Option<ExitStatus> {
        let mut child = self.child.take()?;
        if child.try_wait().expect("try_wait").is_none() {
            let _ = kill_process(Pid::from_child(&child), Signal::TERM);
            let deadline = Instant::now() + Duration::from_secs(10);
            while child.try_wait().expect("try_wait").is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        if child.try_wait().expect("try_wait").is_none() {
            let _ = child.kill();
        }
        child.wait().ok()
    }

    /// Kills the child at once (SIGKILL) and reaps it.
    pub(crate) fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Whether process `pid` itself holds a listening TCP socket on
/// 127.0.0.1:`port`: a `LISTEN` row of its network namespace's table for
/// that address whose inode is one of the process's open sockets. Unlike a
/// connect, neither another process's listener on the port nor a TCP
/// self-connect (a loopback connect to a free ephemeral port can be given
/// that same port as its source) can satisfy it.
pub(crate) fn listens_on(pid: u32, port: u16) -> bool {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return false;
    };
    let sockets: Vec<String> = fds
        .filter_map(Result::ok)
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .filter_map(|link| {
            link.to_str()
                .and_then(|l| l.strip_prefix("socket:["))
                .and_then(|l| l.strip_suffix(']'))
                .map(str::to_owned)
        })
        .collect();
    let Ok(table) = std::fs::read_to_string(format!("/proc/{pid}/net/tcp")) else {
        return false;
    };
    // The kernel prints the address in host byte order: 127.0.0.1 on a
    // little-endian machine is 0100007F.
    let local = format!(
        "{:08X}:{port:04X}",
        u32::from_ne_bytes(std::net::Ipv4Addr::LOCALHOST.octets())
    );
    table.lines().skip(1).any(|row| {
        let fields: Vec<&str> = row.split_whitespace().collect();
        fields.len() > 9
            && fields[1] == local
            && fields[3] == "0A"
            && sockets.iter().any(|inode| inode == fields[9])
    })
}

/// The local IPv4 addresses on which process `pid` itself holds a listening
/// TCP socket on `port`, as its network namespace's table shows them
/// (`0.0.0.0` for a wildcard bind). Empty when none, or when the table
/// cannot be read.
pub(crate) fn listen_addresses(pid: u32, port: u16) -> Vec<std::net::Ipv4Addr> {
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return Vec::new();
    };
    let sockets: Vec<String> = fds
        .filter_map(Result::ok)
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .filter_map(|link| {
            link.to_str()
                .and_then(|l| l.strip_prefix("socket:["))
                .and_then(|l| l.strip_suffix(']'))
                .map(str::to_owned)
        })
        .collect();
    let Ok(table) = std::fs::read_to_string(format!("/proc/{pid}/net/tcp")) else {
        return Vec::new();
    };
    let suffix = format!(":{port:04X}");
    table
        .lines()
        .skip(1)
        .filter_map(|row| {
            let fields: Vec<&str> = row.split_whitespace().collect();
            let hex = fields.get(1)?.strip_suffix(suffix.as_str())?;
            let listening = fields.get(3) == Some(&"0A");
            let ours = fields
                .get(9)
                .is_some_and(|inode| sockets.iter().any(|s| s == inode));
            if !(listening && ours) {
                return None;
            }
            // Host byte order, as in `listens_on`.
            let raw = u32::from_str_radix(hex, 16).ok()?;
            Some(std::net::Ipv4Addr::from(raw.to_ne_bytes()))
        })
        .collect()
}
