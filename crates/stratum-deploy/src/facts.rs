//! Everything the flow reads from the host, behind one trait. Preflight and
//! the stage checks see the host only through [`Facts`], so tests inject
//! facts and no test needs root or touches the real host.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use sha2::{Digest, Sha256};

/// A listening TCP socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    /// The local address without brackets: `127.0.0.1`, `::1`, `0.0.0.0`, `*`.
    pub addr: String,
    /// The local port.
    pub port: u16,
}

impl Listener {
    /// `true` when the address is the loopback address of either family.
    #[must_use]
    pub fn is_loopback(&self) -> bool {
        self.addr == "::1" || self.addr.starts_with("127.")
    }
}

/// How the file system holding a path is mounted, as far as `nosuid` goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MountSuid {
    /// Mounted without `nosuid`.
    Suid,
    /// Mounted `nosuid`.
    NoSuid,
    /// The flags could not be read, so nothing can be assumed.
    Unknown,
}

/// What the flow reads about one existing account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    /// The numeric user ID.
    pub uid: u32,
    /// The login shell field of the password database.
    pub shell: String,
    /// The second field of the shadow entry; `None` when it could not be read.
    pub password_field: Option<String>,
    /// `true` when `authorized_keys` exists in the account's `.ssh` directory.
    pub has_authorized_keys: bool,
    /// Other accounts in the account's primary group, by the group's member
    /// list and by primary group ID.
    pub group_members: Vec<String>,
    /// The mode of `/run/user/<uid>`, or `None` when there is none.
    pub runtime_dir_mode: Option<u32>,
    /// The name of the account's primary group.
    pub primary_group: String,
    /// The groups other than the primary one that list the account as a
    /// member (`docker`, `sudo` and `wheel` give root's power).
    pub supplementary_groups: Vec<String>,
}

/// Reads of the host. Every method is read-only.
pub trait Facts {
    /// The effective user ID.
    fn euid(&self) -> u32;
    /// `true` inside a container.
    fn in_container(&self) -> bool;
    /// `true` on Linux with systemd as process 1.
    fn is_linux_systemd(&self) -> bool;
    /// `true` when the unified cgroup v2 hierarchy is mounted.
    fn cgroup_v2(&self) -> bool;
    /// The CPU architecture, as Rust names it (`x86_64`, `aarch64`).
    fn arch(&self) -> String;
    /// Total memory in bytes.
    fn mem_total_bytes(&self) -> Option<u64>;
    /// Free bytes on the file system holding `path`, or the nearest ancestor that exists.
    fn disk_free_bytes(&self, path: &Path) -> Option<u64>;
    /// The installed `dockerd` version, such as `29.9.2`; `None` when it is not installed.
    fn engine_version(&self) -> Option<String>;
    /// The SHA-256 of a regular file as lower-case hex; `Ok(None)` when it does not exist.
    ///
    /// # Errors
    /// When the file exists and cannot be read.
    fn file_sha256(&self, path: &Path) -> io::Result<Option<String>>;
    /// The ELF `e_machine` of a file (62 is x86-64, 183 is aarch64).
    fn elf_machine(&self, path: &Path) -> Option<u16>;
    /// The ELF `e_machine` of `rootlesskit` inside a rootless extras archive.
    fn archive_elf_machine(&self, archive: &Path) -> Option<u16>;
    /// Every listening TCP socket; `None` when they cannot be listed, which
    /// the flow treats as a failure, never as "nothing listens".
    fn listeners(&self) -> Option<Vec<Listener>>;
    /// Why root must not read or run `path`, or `None` when it is safe: the
    /// first component from `/` down to `path` itself that is a symbolic link,
    /// is not owned by root, or is writable by its group or by others. Anyone
    /// who owns or can write such a component can change what root reads or
    /// runs there.
    fn untrusted_component(&self, path: &Path) -> Option<String>;
    /// `true` when anything at all exists at `path`, a dangling link included.
    fn exists_in_any_form(&self, path: &Path) -> bool;
    /// `true` when `path` is a directory, or a link to one.
    fn is_directory(&self, path: &Path) -> bool;
    /// Whether the file system holding `path` is mounted `nosuid`, as
    /// removable media and FUSE mounts usually are. Such a file system can
    /// report an owner and a mode that are not the truth, so the ownership
    /// walk cannot be believed there. When the answer cannot be had the
    /// result is [`MountSuid::Unknown`], and callers must refuse.
    fn mount_suid(&self, path: &Path) -> MountSuid;
    /// `true` when the account has exactly one UID range and exactly one GID
    /// range of at least 65536, in `/etc/subuid` and `/etc/subgid`, which is
    /// what item 3 of `stratum-host.sh` requires of the node account.
    fn has_subid_ranges(&self, name: &str, uid: u32) -> bool;
    /// `true` when the clock is synchronised.
    fn clock_synchronised(&self) -> bool;
    /// An account by name, or `None` when it does not exist.
    fn account(&self, name: &str) -> Option<Account>;
    /// A small text file that root may trust: opened without following a
    /// link, and a regular file owned by root that no one else can write.
    ///
    /// # Errors
    /// When the file is missing, is a link, is owned by another user or
    /// writable by others, is unreadable or is larger than 64 KiB.
    fn read_trusted(&self, path: &Path) -> io::Result<String>;
    /// Seconds since the epoch.
    fn now_unix(&self) -> u64;
    /// Waits `secs` seconds. The claim stage's waits (for the node to answer,
    /// for the operator's signature, for a challenge to expire) all go through
    /// here, so the tests never sleep: the fake host advances its clock.
    fn sleep_secs(&self, secs: u64);
    /// The owner (numeric user ID) of every socket that is listening and could
    /// answer a connection to `127.0.0.1:<port>`: a listener on that address,
    /// on `0.0.0.0` or on `::` (which also takes IPv4 connections). Read from
    /// the kernel's own table, `/proc/net/tcp` and `/proc/net/tcp6`, which the
    /// listener cannot forge. An empty list means nothing is listening;
    /// `None` means the table could not be read.
    fn loopback_listener_uids(&self, port: u16) -> Option<Vec<u32>>;
}

/// The owners of the listening sockets in `/proc/net/tcp` that could answer a
/// connection to `127.0.0.1:port`: listeners on that address or on `0.0.0.0`.
///
/// A line reads `sl local_address rem_address st tx:rx tr:when retrnsmt uid
/// timeout inode ...`. The state `0A` is `LISTEN`. An IPv4 address is one
/// little-endian word. Lines that do not parse are skipped, so a damaged line
/// can only hide a listener from the list the caller then finds empty, never
/// add a fake owner.
#[must_use]
pub fn parse_proc_net_tcp(text: &str, port: u16) -> Vec<u32> {
    listener_uids(text, port, &["0100007F", "00000000"])
}

/// The same for `/proc/net/tcp6`: listeners on `::`, which also takes IPv4
/// connections, and on `::ffff:127.0.0.1`. A listener on `::1` is not
/// included, because an IPv4 connection never reaches it.
#[must_use]
pub fn parse_proc_net_tcp6(text: &str, port: u16) -> Vec<u32> {
    listener_uids(
        text,
        port,
        &[
            "00000000000000000000000000000000",
            "0000000000000000FFFF00000100007F",
        ],
    )
}

fn listener_uids(text: &str, port: u16, wanted: &[&str]) -> Vec<u32> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (addr, local_port) = fields.get(1)?.split_once(':')?;
            if fields.get(3)? != &"0A"
                || u16::from_str_radix(local_port, 16).ok()? != port
                || !wanted.iter().any(|w| w.eq_ignore_ascii_case(addr))
            {
                return None;
            }
            fields.get(7)?.parse::<u32>().ok()
        })
        .collect()
}

/// Parses the output of `ss -H -ltn` into listeners.
#[must_use]
pub fn parse_ss(output: &str) -> Vec<Listener> {
    output
        .lines()
        .filter_map(|line| {
            let local = line.split_whitespace().nth(3)?;
            let (addr, port) = local.rsplit_once(':')?;
            Some(Listener {
                addr: addr.trim_matches(|c| c == '[' || c == ']').to_owned(),
                port: port.parse().ok()?,
            })
        })
        .collect()
}

/// Parses `Docker version 29.9.2, build abc` into `29.9.2`.
#[must_use]
pub fn parse_engine_version(output: &str) -> Option<String> {
    let rest = output.trim().strip_prefix("Docker version ")?;
    let version = rest.split(',').next()?.trim();
    (!version.is_empty()
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
    .then(|| version.to_owned())
}

/// Parses the output of `docker compose version --short` (`2.29.1`, or
/// `v2.29.1`, possibly with a suffix such as `-desktop.1`) into its text.
#[must_use]
pub fn parse_compose_version(output: &str) -> Option<String> {
    let trimmed = output.trim();
    let version = trimmed.strip_prefix('v').unwrap_or(trimmed);
    (!version.is_empty()
        && version.starts_with(|c: char| c.is_ascii_digit())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')))
    .then(|| version.to_owned())
}

/// `true` when `version` (`2.24.4`, `2.24.4-desktop.1`) is at least
/// `major.minor.patch`. A version that does not parse is never enough, and a
/// pre-release of the very version asked for (`2.24.4-rc.1`) is not it yet;
/// a vendor suffix such as `-desktop.1` is.
#[must_use]
pub fn version_at_least(version: &str, major: u32, minor: u32, patch: u32) -> bool {
    let (core, suffix) = version.split_once(['-', '+']).unwrap_or((version, ""));
    let pre_release = ["rc", "alpha", "beta", "dev", "pre"]
        .iter()
        .any(|p| suffix.starts_with(p));
    let mut parts = core.split('.').map(|p| p.parse::<u32>().ok());
    match (
        parts.next().flatten(),
        parts.next().flatten(),
        parts.next().flatten(),
    ) {
        (Some(a), Some(b), Some(c)) => {
            (a, b, c) > (major, minor, patch)
                || ((a, b, c) == (major, minor, patch) && !pre_release)
        }
        _ => false,
    }
}

/// Reads `e_machine` from the first bytes of an ELF file.
#[must_use]
pub fn elf_machine_of(header: &[u8]) -> Option<u16> {
    if header.len() < 20 || header[..4] != [0x7f, b'E', b'L', b'F'] {
        return None;
    }
    let bytes = [header[18], header[19]];
    match header[5] {
        1 => Some(u16::from_le_bytes(bytes)),
        2 => Some(u16::from_be_bytes(bytes)),
        _ => None,
    }
}

/// `true` when `text` (the contents of `/etc/subuid` or `/etc/subgid`) has
/// exactly one entry naming the account, by name or by numeric ID, whose
/// count is at least 65536.
#[must_use]
pub fn single_subid_range(text: &str, name: &str, uid: u32) -> bool {
    let uid_text = uid.to_string();
    text.lines()
        .filter(|line| {
            let mut f = line.split(':');
            let (Some(who), Some(_start), Some(count)) = (f.next(), f.next(), f.next()) else {
                return false;
            };
            (who == name || who == uid_text) && count.parse::<u64>().is_ok_and(|c| c >= 65536)
        })
        .count()
        == 1
}

/// The first component of `path` at or below `start` that root must not
/// trust, with the reason; see [`Facts::untrusted_component`]. `owner` is the
/// user that may own a component (0, root, outside tests).
#[must_use]
pub fn untrusted_below(path: &Path, start: &Path, owner: u32) -> Option<String> {
    let mut here = PathBuf::new();
    for part in path.components() {
        here.push(part);
        if !here.starts_with(start) {
            continue;
        }
        let meta = match fs::symlink_metadata(&here) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
            Err(err) => return Some(format!("{} cannot be inspected: {err}", here.display())),
        };
        if meta.file_type().is_symlink() {
            return Some(format!("{} is a symbolic link", here.display()));
        }
        if meta.uid() != owner {
            return Some(format!(
                "{} is owned by user {}, not by root",
                here.display(),
                meta.uid()
            ));
        }
        if meta.mode() & 0o022 != 0 {
            return Some(format!(
                "{} can be written by its group or by others",
                here.display()
            ));
        }
    }
    None
}

/// The real host. Written for Linux; not exercised by any test, because a
/// test must not read this machine's accounts or sockets.
#[derive(Debug, Default, Clone, Copy)]
pub struct HostFacts;

fn capture(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", crate::exec::DEFAULT_PATH)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

impl Facts for HostFacts {
    fn euid(&self) -> u32 {
        rustix::process::geteuid().as_raw()
    }

    fn in_container(&self) -> bool {
        if Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists() {
            return true;
        }
        fs::read("/proc/1/environ").is_ok_and(|env| {
            env.split(|b| *b == 0)
                .any(|entry| entry.starts_with(b"container="))
        })
    }

    fn is_linux_systemd(&self) -> bool {
        cfg!(target_os = "linux")
            && fs::read_to_string("/proc/1/comm").is_ok_and(|c| c.trim() == "systemd")
    }

    fn cgroup_v2(&self) -> bool {
        Path::new("/sys/fs/cgroup/cgroup.controllers").is_file()
    }

    fn arch(&self) -> String {
        std::env::consts::ARCH.to_owned()
    }

    fn mem_total_bytes(&self) -> Option<u64> {
        let meminfo = fs::read_to_string("/proc/meminfo").ok()?;
        let kib: u64 = meminfo
            .lines()
            .find_map(|l| l.strip_prefix("MemTotal:"))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()?;
        kib.checked_mul(1024)
    }

    fn disk_free_bytes(&self, path: &Path) -> Option<u64> {
        let mut here = path;
        while !here.exists() {
            here = here.parent()?;
        }
        let stat = rustix::fs::statvfs(here).ok()?;
        stat.f_bavail.checked_mul(stat.f_frsize)
    }

    fn engine_version(&self) -> Option<String> {
        parse_engine_version(&capture("dockerd", &["--version"])?)
    }

    fn file_sha256(&self, path: &Path) -> io::Result<Option<String>> {
        // One open, then everything on the descriptor: a name checked and
        // opened separately could be swapped between the two. NOFOLLOW
        // refuses a symlink at the last component; NONBLOCK keeps a FIFO
        // from holding the run, and the descriptor's own type is then checked.
        use std::os::unix::fs::OpenOptionsExt as _;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        let mut file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(i32::try_from(flags.bits()).unwrap_or(0))
            .open(path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if !file.metadata()?.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        let mut hasher = Sha256::new();
        let mut buf = vec![0_u8; 64 * 1024].into_boxed_slice();
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(Some(hex::encode(hasher.finalize())))
    }

    fn elf_machine(&self, path: &Path) -> Option<u16> {
        let mut header = [0_u8; 20];
        fs::File::open(path).ok()?.read_exact(&mut header).ok()?;
        elf_machine_of(&header)
    }

    fn archive_elf_machine(&self, archive: &Path) -> Option<u16> {
        let mut child = std::process::Command::new("tar")
            .arg("-xzOf")
            .arg(archive)
            .arg("docker-rootless-extras/rootlesskit")
            .env_clear()
            .env("PATH", crate::exec::DEFAULT_PATH)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut header = [0_u8; 20];
        let read = child.stdout.take()?.read_exact(&mut header);
        let _ignored = child.kill();
        let _reaped = child.wait();
        read.ok()?;
        elf_machine_of(&header)
    }

    fn listeners(&self) -> Option<Vec<Listener>> {
        capture("ss", &["-H", "-ltn"]).map(|out| parse_ss(&out))
    }

    fn untrusted_component(&self, path: &Path) -> Option<String> {
        untrusted_below(path, Path::new("/"), 0)
    }

    fn exists_in_any_form(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    fn is_directory(&self, path: &Path) -> bool {
        fs::metadata(path).is_ok_and(|m| m.is_dir())
    }

    fn mount_suid(&self, path: &Path) -> MountSuid {
        let mut here = path;
        while !here.exists() {
            match here.parent() {
                Some(parent) => here = parent,
                None => return MountSuid::Unknown,
            }
        }
        match rustix::fs::statvfs(here) {
            Ok(s) if s.f_flag.contains(rustix::fs::StatVfsMountFlags::NOSUID) => MountSuid::NoSuid,
            Ok(_) => MountSuid::Suid,
            Err(_) => MountSuid::Unknown,
        }
    }

    fn has_subid_ranges(&self, name: &str, uid: u32) -> bool {
        ["/etc/subuid", "/etc/subgid"].iter().all(|file| {
            fs::read_to_string(file).is_ok_and(|text| single_subid_range(&text, name, uid))
        })
    }

    fn clock_synchronised(&self) -> bool {
        capture("timedatectl", &["show", "-p", "NTPSynchronized", "--value"])
            .is_some_and(|out| out.trim() == "yes")
    }

    fn account(&self, name: &str) -> Option<Account> {
        let passwd = fs::read_to_string("/etc/passwd").ok()?;
        let fields: Vec<&str> = passwd
            .lines()
            .map(|l| l.split(':').collect::<Vec<_>>())
            .find(|f| f.first() == Some(&name))?;
        let uid: u32 = fields.get(2)?.parse().ok()?;
        let gid: u32 = fields.get(3)?.parse().ok()?;
        let home = Path::new(fields.get(5)?);
        let shell = (*fields.get(6)?).to_owned();
        let password_field = fs::read_to_string("/etc/shadow").ok().and_then(|s| {
            s.lines().find_map(|l| {
                l.strip_prefix(&format!("{name}:"))
                    .map(|r| r.split(':').next().unwrap_or("").to_owned())
            })
        });
        let mut members: Vec<String> = fs::read_to_string("/etc/group")
            .unwrap_or_default()
            .lines()
            .map(|l| l.split(':').collect::<Vec<_>>())
            .filter(|f| f.get(2).and_then(|g| g.parse::<u32>().ok()) == Some(gid))
            .flat_map(|f| {
                f.get(3)
                    .map(|m| m.split(',').map(str::to_owned).collect::<Vec<_>>())
                    .unwrap_or_default()
            })
            .collect();
        members.extend(
            passwd
                .lines()
                .map(|l| l.split(':').collect::<Vec<_>>())
                .filter(|f| f.get(3).and_then(|g| g.parse::<u32>().ok()) == Some(gid))
                .filter_map(|f| f.first().map(|n| (*n).to_owned())),
        );
        let supplementary_groups: Vec<String> = fs::read_to_string("/etc/group")
            .unwrap_or_default()
            .lines()
            .map(|l| l.split(':').collect::<Vec<_>>())
            .filter(|f| {
                f.get(2).and_then(|g| g.parse::<u32>().ok()) != Some(gid)
                    && f.get(3).is_some_and(|m| m.split(',').any(|x| x == name))
            })
            .filter_map(|f| f.first().map(|g| (*g).to_owned()))
            .collect();
        members.retain(|m| !m.is_empty() && m != name);
        members.sort();
        members.dedup();
        let ssh = home.join(".ssh");
        Some(Account {
            uid,
            shell,
            password_field,
            has_authorized_keys: ssh.join("authorized_keys").exists()
                || ssh.join("authorized_keys2").exists(),
            group_members: members,
            runtime_dir_mode: fs::metadata(format!("/run/user/{uid}"))
                .ok()
                .map(|m| m.mode() & 0o777),
            primary_group: fs::read_to_string("/etc/group")
                .unwrap_or_default()
                .lines()
                .map(|l| l.split(':').collect::<Vec<_>>())
                .find(|f| f.get(2).and_then(|g| g.parse::<u32>().ok()) == Some(gid))
                .and_then(|f| f.first().map(|g| (*g).to_owned()))
                .unwrap_or_default(),
            supplementary_groups,
        })
    }

    fn read_trusted(&self, path: &Path) -> io::Result<String> {
        let nofollow = i32::try_from(rustix::fs::OFlags::NOFOLLOW.bits())
            .map_err(|_| io::Error::other("O_NOFOLLOW does not fit"))?;
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(nofollow)
            .open(path)?;
        let meta = file.metadata()?;
        let refuse = |why: &str| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} {why}", path.display()),
            ))
        };
        if !meta.is_file() {
            return refuse("is not a regular file");
        }
        if meta.uid() != 0 {
            return refuse("is not owned by root");
        }
        if meta.mode() & 0o022 != 0 {
            return refuse("can be written by its group or by others");
        }
        if meta.len() > 64 * 1024 {
            return refuse("is larger than 64 KiB");
        }
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        Ok(text)
    }

    fn now_unix(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    fn sleep_secs(&self, secs: u64) {
        std::thread::sleep(std::time::Duration::from_secs(secs));
    }

    fn loopback_listener_uids(&self, port: u16) -> Option<Vec<u32>> {
        let v4 = std::fs::read_to_string("/proc/net/tcp").ok()?;
        let mut uids = parse_proc_net_tcp(&v4, port);
        // A host without IPv6 has no second table; that is not an error.
        if let Ok(v6) = std::fs::read_to_string("/proc/net/tcp6") {
            uids.extend(parse_proc_net_tcp6(&v6, port));
        }
        Some(uids)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TCP4: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1D2C 00000000:0000 0A 00000000:00000000 00:00000000 00000000   900        0 111 1 0000000000000000 100 0 0 10 0\n\
   1: 00000000:1D2C 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 112 1 0000000000000000 100 0 0 10 0\n\
   2: 0100007F:1D2C 0100007F:9999 01 00000000:00000000 00:00000000 00000000  1002        0 113 1 0000000000000000 100 0 0 10 0\n\
   3: 0100007F:1D2D 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1003        0 114 1 0000000000000000 100 0 0 10 0\n\
   4: 0200A8C0:1D2C 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1004        0 115 1 0000000000000000 100 0 0 10 0\n";

    #[test]
    fn proc_net_tcp_lists_the_owners_of_listeners_that_can_answer_loopback() {
        // 0x1D2C is 7468. Line 0 is the loopback listener, line 1 a wildcard one
        // (which also answers loopback). Line 2 is an established connection,
        // line 3 another port, line 4 another address.
        assert_eq!(parse_proc_net_tcp(TCP4, 7468), vec![900, 1001]);
        assert_eq!(parse_proc_net_tcp(TCP4, 7469), vec![1003]);
        assert_eq!(parse_proc_net_tcp(TCP4, 7470), Vec::<u32>::new());
        assert_eq!(parse_proc_net_tcp("", 7468), Vec::<u32>::new());
        assert_eq!(
            parse_proc_net_tcp("header\ngarbage line\n", 7468),
            Vec::<u32>::new()
        );
    }

    #[test]
    fn proc_net_tcp6_takes_the_wildcard_and_the_mapped_loopback_only() {
        let text = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 00000000000000000000000000000000:1D2C 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1001        0 1 1 0\n\
   1: 0000000000000000FFFF00000100007F:1D2C 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000   900        0 2 1 0\n\
   2: 00000000000000000000000001000000:1D2C 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1002        0 3 1 0\n";
        // Line 2 is `::1`, which an IPv4 connection never reaches.
        assert_eq!(parse_proc_net_tcp6(text, 7468), vec![1001, 900]);
    }

    #[test]
    fn hashing_opens_once_and_takes_only_a_regular_file() {
        use rustix::fs::{mknodat, FileType, Mode, CWD};
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.tgz");
        fs::write(&file, b"abc").unwrap();
        let facts = HostFacts;
        assert_eq!(
            facts.file_sha256(&file).unwrap().as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(facts.file_sha256(&dir.path().join("none")).unwrap(), None);
        // A link at the last component is refused, not followed.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(facts.file_sha256(&link).is_err());
        // A FIFO is refused at once; a blocking open would have held the run.
        let fifo = dir.path().join("fifo");
        mknodat(CWD, &fifo, FileType::Fifo, Mode::RUSR | Mode::WUSR, 0).unwrap();
        assert!(facts.file_sha256(&fifo).is_err());
        assert!(facts.file_sha256(dir.path()).is_err(), "a directory");
    }

    #[test]
    fn ss_output_is_parsed_for_both_families() {
        let out = "LISTEN 0 4096 127.0.0.1:7470 0.0.0.0:*\nLISTEN 0 4096 [::1]:7471 [::]:*\nLISTEN 0 128 *:22 *:*\nLISTEN 0 1 0.0.0.0:80 0.0.0.0:*\n";
        let l = parse_ss(out);
        assert_eq!(l.len(), 4);
        assert!(
            l[0].is_loopback() && l[1].is_loopback() && !l[2].is_loopback() && !l[3].is_loopback()
        );
        assert_eq!((l[1].addr.as_str(), l[1].port), ("::1", 7471));
    }

    #[test]
    fn a_subid_range_must_be_single_and_at_least_65536() {
        let one = "stratum-node:100000:65536\nother:200000:65536\n";
        assert!(single_subid_range(one, "stratum-node", 900));
        assert!(single_subid_range(
            "900:100000:65536\n",
            "stratum-node",
            900
        ));
        assert!(!single_subid_range("other:1:65536\n", "stratum-node", 900));
        assert!(!single_subid_range(
            "stratum-node:1:1000\n",
            "stratum-node",
            900
        ));
        let two = "stratum-node:100000:65536\nstratum-node:300000:65536\n";
        assert!(!single_subid_range(two, "stratum-node", 900));
    }

    #[test]
    fn untrusted_below_names_a_link_a_foreign_owner_and_a_writable_component() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let me = rustix::process::geteuid().as_raw();
        let deep = root.join("a/b");
        fs::create_dir_all(&deep).unwrap();
        for d in [root.join("a"), deep.clone()] {
            fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let file = deep.join("f");
        fs::write(&file, "x").unwrap();
        assert_eq!(untrusted_below(&file, &root.join("a"), me), None);
        let why = untrusted_below(&file, &root.join("a"), me + 1).unwrap();
        assert!(
            why.contains("is owned by user") && why.contains("/a"),
            "{why}"
        );
        fs::set_permissions(&deep, fs::Permissions::from_mode(0o775)).unwrap();
        let why = untrusted_below(&file, &root.join("a"), me).unwrap();
        assert!(
            why.contains("a/b") && why.contains("written by its group"),
            "{why}"
        );
        fs::set_permissions(&deep, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&deep, root.join("a/link")).unwrap();
        let why = untrusted_below(&root.join("a/link/f"), &root.join("a"), me).unwrap();
        assert!(why.contains("a/link is a symbolic link"), "{why}");
        symlink(&file, deep.join("l")).unwrap();
        let why = untrusted_below(&deep.join("l"), &root.join("a"), me).unwrap();
        assert!(why.contains("b/l is a symbolic link"), "{why}");
    }

    #[test]
    fn compose_versions_are_parsed_and_compared_numerically() {
        assert_eq!(
            parse_compose_version("v2.29.1\n").as_deref(),
            Some("2.29.1")
        );
        assert_eq!(
            parse_compose_version("2.24.4-desktop.1").as_deref(),
            Some("2.24.4-desktop.1")
        );
        assert_eq!(parse_compose_version("not a version"), None);
        assert_eq!(parse_compose_version(""), None);
        assert!(version_at_least("2.24.4", 2, 24, 4));
        assert!(version_at_least("2.30.0", 2, 24, 4));
        assert!(version_at_least("3.0.0", 2, 24, 4));
        assert!(version_at_least("2.24.4-desktop.1", 2, 24, 4));
        assert!(
            !version_at_least("2.24.4-rc.1", 2, 24, 4),
            "a pre-release is not the release"
        );
        assert!(version_at_least("2.25.0-rc.1", 2, 24, 4));
        assert_eq!(parse_compose_version("vv2.1.1"), None);
        assert!(!version_at_least("2.24.3", 2, 24, 4));
        assert!(!version_at_least("2.9.9", 2, 24, 4), "numeric, not textual");
        assert!(!version_at_least("2.24", 2, 24, 4));
        assert!(!version_at_least("garbage", 2, 24, 4));
    }

    #[test]
    fn engine_version_is_read_from_the_banner() {
        assert_eq!(
            parse_engine_version("Docker version 29.9.2, build abc123\n").as_deref(),
            Some("29.9.2")
        );
        assert_eq!(parse_engine_version("not docker"), None);
    }

    #[test]
    fn elf_machine_reads_either_byte_order_and_refuses_other_files() {
        let mut h = [0_u8; 20];
        h[..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
        h[5] = 1;
        h[18] = 183;
        assert_eq!(elf_machine_of(&h), Some(183));
        h[5] = 2;
        h[18] = 0;
        h[19] = 62;
        assert_eq!(elf_machine_of(&h), Some(62));
        assert_eq!(elf_machine_of(&[0; 20]), None);
    }
}
