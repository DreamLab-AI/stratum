//! Everything the flow reads from the host, behind one trait. Preflight and
//! the stage checks see the host only through [`Facts`], so tests inject
//! facts and no test needs root or touches the real host.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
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
    /// `true` when `dir` is a real directory (not a link) owned by root and
    /// closed to group and others, so no one else can plant a file in it.
    fn dir_private(&self, dir: &Path) -> bool;
    /// `true` when the clock is synchronised.
    fn clock_synchronised(&self) -> bool;
    /// An account by name, or `None` when it does not exist.
    fn account(&self, name: &str) -> Option<Account>;
    /// A small text file.
    ///
    /// # Errors
    /// When the file is missing, unreadable or larger than 64 KiB.
    fn read_text(&self, path: &Path) -> io::Result<String>;
    /// Seconds since the epoch.
    fn now_unix(&self) -> u64;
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
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err),
        };
        if !meta.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        let mut file = fs::File::open(path)?;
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

    fn dir_private(&self, dir: &Path) -> bool {
        fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0)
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
        })
    }

    fn read_text(&self, path: &Path) -> io::Result<String> {
        let meta = fs::metadata(path)?;
        if meta.len() > 64 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "file is larger than 64 KiB",
            ));
        }
        fs::read_to_string(path)
    }

    fn now_unix(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
