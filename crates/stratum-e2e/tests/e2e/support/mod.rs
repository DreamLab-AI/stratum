//! Support for the end-to-end scenarios: the built binaries, child
//! processes, raw HTTP, the client runner, the three-process stack, the
//! recording proxy, uploads held part-way, the offline `stratumd`
//! commands, and the isolated-work stack (proxy, runner, fake engine).

pub(crate) mod binaries;
pub(crate) mod http;
pub(crate) mod offline;
pub(crate) mod process;
pub(crate) mod proxy;
pub(crate) mod stack;
pub(crate) mod step3a_gate;
pub(crate) mod upload;
pub(crate) mod work;

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) use stack::{Stack, Tenant, Upstream};

/// The canonical origin every stack is configured with.
pub(crate) const ORIGIN: &str = "https://stratum.test";

/// The authority of [`ORIGIN`], the only `Host` the gate accepts.
pub(crate) const AUTHORITY: &str = "stratum.test";

/// The pod server version the controller pins.
pub(crate) const POD_VERSION: &str = "0.5.0-alpha.28";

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

/// A root ACL for `owner`'s pod: the owner's full control and each grant
/// (a tenant and its modes, such as `acl:Read, acl:Write`), all inherited
/// by everything in the pod.
pub(crate) fn root_acl(owner: &Tenant, grants: &[(&Tenant, &str)]) -> Vec<u8> {
    use std::fmt::Write as _;
    let pod = owner.pod("");
    let mut acl = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#> .\n\
         <#owner> a acl:Authorization ;\n\
         acl:agent <{}> ;\n\
         acl:accessTo <{pod}> ;\n\
         acl:default <{pod}> ;\n\
         acl:mode acl:Read, acl:Write, acl:Control .\n",
        owner.did
    );
    for (n, (grantee, modes)) in grants.iter().enumerate() {
        let _ = write!(
            acl,
            "<#grant{n}> a acl:Authorization ;\n\
             acl:agent <{}> ;\n\
             acl:accessTo <{pod}> ;\n\
             acl:default <{pod}> ;\n\
             acl:mode {modes} .\n",
            grantee.did
        );
    }
    acl.into_bytes()
}

/// Writes `acl` as the ACL of `target` in `tenant`'s pod with the client.
pub(crate) fn put_acl(stack: &Stack, tenant: &Tenant, target: &str, acl: &[u8]) {
    let file = stack.dirs.work.join(format!("acl-{}", random_hex16()));
    write_file(&file, acl);
    stack
        .tenant(tenant, &["pod", "acl", "put", target, path_str(&file)])
        .ok();
}

/// As [`put_acl`], with an explicit content type: the profile card's ACL is
/// JSON-LD, so it is written as `application/ld+json`.
pub(crate) fn put_acl_as(
    stack: &Stack,
    tenant: &Tenant,
    target: &str,
    acl: &[u8],
    content_type: &str,
) {
    let file = stack.dirs.work.join(format!("acl-{}", random_hex16()));
    write_file(&file, acl);
    stack
        .tenant(
            tenant,
            &[
                "pod",
                "acl",
                "put",
                target,
                path_str(&file),
                "--content-type",
                content_type,
            ],
        )
        .ok();
}

/// Exit statuses of the `stratum` client that the scenarios assert.
pub(crate) mod exit {
    /// `forbidden` (403 other than `suspended`).
    pub(crate) const FORBIDDEN: i32 = 12;
    /// `not_found`, and `profile show` of a key with no public profile.
    pub(crate) const NOT_FOUND: i32 = 13;
    /// `conflict` (409).
    pub(crate) const CONFLICT: i32 = 14;
    /// `insufficient_storage` (507).
    pub(crate) const INSUFFICIENT_STORAGE: i32 = 30;
    /// `suspended` (403).
    pub(crate) const SUSPENDED: i32 = 34;
    /// `archive_required` (409).
    pub(crate) const ARCHIVE_REQUIRED: i32 = 35;
    /// `pod_data_present` (409).
    pub(crate) const POD_DATA_PRESENT: i32 = 36;
    /// A local check refused the node's answer.
    pub(crate) const REFUSED: i32 = 7;
    /// A bounded wait ran out (`join --wait-secs`).
    pub(crate) const TIMED_OUT: i32 = 8;
}

/// The setting that makes the removal grace its 120 s floor.
pub(crate) const GRACE_ZERO: &str = "membership.removal_grace_days=0";

/// Waits until the wall clock is past `purge_not_before`. Panics at once
/// if that is more than the 120 s floor (and some slack) away, which means
/// the stack was not configured with [`GRACE_ZERO`].
pub(crate) fn wait_for_purge(purge_not_before: u64) {
    let remaining = purge_not_before.saturating_sub(now_secs());
    assert!(
        remaining <= 150,
        "purge_not_before is {remaining} s away; configure {GRACE_ZERO}"
    );
    eventually(
        "the removal grace to pass",
        Duration::from_secs(remaining + 30),
        || (now_secs() > purge_not_before).then_some(()),
    );
}
