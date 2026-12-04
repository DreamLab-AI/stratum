//! Support for the end-to-end scenarios: the built binaries, child
//! processes, raw HTTP, the client runner and the three-process stack.

pub(crate) mod binaries;
pub(crate) mod http;
pub(crate) mod process;
pub(crate) mod stack;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) use stack::{Stack, Tenant};

/// The canonical origin every stack is configured with.
pub(crate) const ORIGIN: &str = "https://stratum.test";

/// The authority of [`ORIGIN`], the only `Host` the gate accepts.
pub(crate) const AUTHORITY: &str = "stratum.test";

/// The pod server version the controller pins.
pub(crate) const POD_VERSION: &str = "0.5.0-alpha.26";

/// Polls `check` every 50 ms until it returns `Some`, or panics naming
/// `what` once `timeout` has passed.
pub(crate) fn eventually<T>(
    what: &str,
    timeout: Duration,
    mut check: impl FnMut() -> Option<T>,
) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The wall clock in whole seconds.
pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("the clock is after 1970")
        .as_secs()
}

/// `n` random bytes.
pub(crate) fn random_bytes(n: usize) -> Vec<u8> {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).expect("random bytes");
    bytes
}

/// 16 random bytes in hex.
pub(crate) fn random_hex16() -> String {
    hex::encode(random_bytes(16))
}

/// Every file and directory under `root`, by path relative to it, with a
/// file's size or `None` for a directory.
pub(crate) fn tree(root: &Path) -> BTreeMap<String, Option<u64>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Option<u64>>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries {
            let entry = entry.expect("directory entry");
            let path = entry.path();
            let name = path
                .strip_prefix(root)
                .expect("under the root")
                .to_string_lossy()
                .into_owned();
            let meta = entry.metadata().expect("metadata");
            if meta.is_dir() {
                out.insert(name, None);
                walk(root, &path, out);
            } else {
                out.insert(name, Some(meta.len()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

/// Writes `bytes` to a new file at `path`.
pub(crate) fn write_file(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap_or_else(|err| panic!("write {}: {err}", path.display()));
}

/// The UTF-8 text of `path`.
pub(crate) fn path_str(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}
