//! The offline `stratumd` commands (`restore`, `verify-restore`, `purge`,
//! `verify-archive`), the `age` identity they need, and the contract's
//! one definition of a pod on disk.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest as _, Sha256};

use super::binaries::binaries;
use super::stack::Dirs;
use super::write_file;

/// The outcome of one offline `stratumd` run.
#[derive(Debug)]
pub(crate) struct Offline {
    pub(crate) args: Vec<String>,
    pub(crate) success: bool,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Offline {
    /// Asserts success.
    #[track_caller]
    pub(crate) fn ok(self) -> Self {
        assert!(self.success, "{self}");
        self
    }

    /// Asserts failure.
    #[track_caller]
    pub(crate) fn refused(self) -> Self {
        assert!(!self.success, "expected a refusal: {self}");
        self
    }

    /// Both outputs, for searching.
    pub(crate) fn text(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }

    /// The `member <did> <state> generation <n>` lines `restore` and
    /// `verify-restore` print, as (did, state, generation).
    pub(crate) fn members(&self) -> Vec<(String, String, u64)> {
        self.stdout
            .lines()
            .filter_map(|line| {
                let mut words = line.split(' ');
                (words.next()? == "member").then_some(())?;
                let did = words.next()?.to_owned();
                let state = words.next()?.to_owned();
                (words.next()? == "generation").then_some(())?;
                let generation = words.next()?.parse().ok()?;
                Some((did, state, generation))
            })
            .collect()
    }
}

impl std::fmt::Display for Offline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`stratumd {}` {}\n--- stdout\n{}\n--- stderr\n{}",
            self.args.join(" "),
            if self.success { "succeeded" } else { "failed" },
            self.stdout,
            self.stderr
        )
    }
}

/// Runs `stratumd` with `args` and waits for it.
pub(crate) fn stratumd(args: &[&str]) -> Offline {
    let output = Command::new(&binaries().stratumd)
        .args(args)
        .output()
        .expect("run stratumd");
    Offline {
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// A post-quantum `age` identity and its recipient.
pub(crate) fn pq_identity() -> (String, String) {
    use age::secrecy::ExposeSecret as _;
    let identity = age::pq::Identity::generate();
    let secret = identity.to_string().expose_secret().to_owned();
    let recipient = identity.to_public().to_string();
    (secret, recipient)
}

/// Writes `identity` to a new `0600` file in `dir`.
pub(crate) fn identity_file(dir: &Path, identity: &str) -> PathBuf {
    let path = dir.join(format!("identity-{}.txt", super::random_hex16()));
    write_file(&path, identity.as_bytes());
    let mut perms = std::fs::metadata(&path).expect("meta").permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o600);
    std::fs::set_permissions(&path, perms).expect("chmod");
    path
}

/// What a restore into fresh directories printed.
#[derive(Debug)]
pub(crate) struct Restored {
    pub(crate) dirs: Dirs,
    pub(crate) restore: Offline,
    pub(crate) verify: Offline,
}

/// Restores `backup` into fresh directories with `stratumd restore`, starts
/// a real `stratum-signer` on the restored keys directory to run
/// `stratumd verify-restore`, and stops the signer again; both must succeed.
pub(crate) fn restore(backup: &Path, identity: &str, node: &str) -> Restored {
    let dirs = Dirs::new_for_restore();
    let identity = identity_file(&dirs.work, identity);
    let restore = stratumd(&[
        "restore",
        "--from",
        super::path_str(backup),
        "--state-dir",
        super::path_str(&dirs.state),
        "--keys-dir",
        super::path_str(&dirs.keys),
        "--identity-file",
        super::path_str(&identity),
        // The stack's signer exports to the same post-quantum recipient as
        // the backup, so one identity opens both; the controller requires
        // the flag either way.
        "--signer-identity-file",
        super::path_str(&identity),
        "--expect-node-did",
        node,
        "--pod-data-dir",
        super::path_str(&dirs.pods),
    ])
    .ok();

    let mut signer_cmd = Command::new(&binaries().signer);
    signer_cmd
        .arg("serve")
        .arg("--keys")
        .arg(&dirs.keys)
        .arg("--secrets")
        .arg(&dirs.secrets)
        .arg("--admin-socket")
        .arg(dirs.signer_admin_sock())
        .arg("--app-socket")
        .arg(dirs.signer_app_sock());
    let mut signer = super::process::Proc::spawn("verify-signer", signer_cmd, &dirs.logs);
    signer.wait_line(
        super::process::Stream::Stderr,
        std::time::Duration::from_secs(30),
        |line| line.contains("signer serving").then_some(()),
    );

    let admin_sock = dirs.signer_admin_sock();
    let verify = stratumd(&[
        "verify-restore",
        "--state-dir",
        super::path_str(&dirs.state),
        "--signer-admin-socket",
        super::path_str(&admin_sock),
        "--expect-node-did",
        node,
        "--backup",
        super::path_str(backup),
        "--pod-data-dir",
        super::path_str(&dirs.pods),
    ])
    .ok();
    let status = signer.terminate().expect("verify-signer status");
    assert!(
        status.success(),
        "verify-signer exited cleanly: {status}\n{}",
        signer.logs()
    );
    Restored {
        dirs,
        restore,
        verify,
    }
}

/// The one backup directory in `dir`.
pub(crate) fn only_backup(dir: &Path) -> PathBuf {
    let entries: Vec<_> = std::fs::read_dir(dir)
        .expect("backups")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("archive-"))
        })
        .collect();
    assert_eq!(entries.len(), 1, "one backup: {entries:?}");
    entries.into_iter().next().expect("one")
}

/// `stratumd purge` of `did` against `dirs`.
pub(crate) fn purge(dirs: &Dirs, did: &str) -> Offline {
    stratumd(&[
        "purge",
        "--state-dir",
        super::path_str(&dirs.state),
        "--pod-data-dir",
        super::path_str(&dirs.pods),
        "--member",
        did,
    ])
}

/// Whether `name`, an entry of `pods/`, belongs to the pod of `pk`: `pk`
/// itself, or `pk` followed by a dot and a non-empty suffix (the
/// contract's definition, written independently of the controller's).
fn is_pod_entry(name: &str, pk: &str) -> bool {
    name == pk
        || name
            .strip_prefix(pk)
            .and_then(|rest| rest.strip_prefix('.'))
            .is_some_and(|suffix| !suffix.is_empty())
}

/// The names in `<pod data>/pods/` that belong to the pod of `pk`.
pub(crate) fn pod_entries(pod_data: &Path, pk: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(pod_data.join("pods"))
        .map(|entries| {
            entries
                .map(|entry| {
                    entry
                        .expect("entry")
                        .file_name()
                        .to_string_lossy()
                        .into_owned()
                })
                .filter(|name| is_pod_entry(name, pk))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// Every regular file of the pod of `pk`, by path relative to the pod data
/// root, with its bytes.
pub(crate) fn pod_files(pod_data: &Path, pk: &str) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, path: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let meta = std::fs::symlink_metadata(path).expect("metadata");
        let name = path
            .strip_prefix(root)
            .expect("under the root")
            .to_string_lossy()
            .into_owned();
        if meta.is_dir() {
            out.insert(format!("{name}/"), Vec::new());
            for entry in std::fs::read_dir(path).expect("read dir") {
                walk(root, &entry.expect("entry").path(), out);
            }
        } else if meta.is_file() {
            out.insert(name, std::fs::read(path).expect("read file"));
        } else {
            panic!("{name} is neither a file nor a directory");
        }
    }
    let mut out = BTreeMap::new();
    for name in pod_entries(pod_data, pk) {
        walk(pod_data, &pod_data.join("pods").join(name), &mut out);
    }
    out
}

/// A SHA-256 over every path and byte of the pod of `pk`.
pub(crate) fn pod_hash(pod_data: &Path, pk: &str) -> String {
    let mut hasher = Sha256::new();
    for (path, bytes) in pod_files(pod_data, pk) {
        hasher.update(u64::try_from(path.len()).expect("fits").to_be_bytes());
        hasher.update(path.as_bytes());
        hasher.update(u64::try_from(bytes.len()).expect("fits").to_be_bytes());
        hasher.update(&bytes);
    }
    hex::encode(hasher.finalize())
}
