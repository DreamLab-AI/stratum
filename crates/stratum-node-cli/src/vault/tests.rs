//! Unit tests for the vault sync against an in-memory pod that records every
//! request and can be made to fail, or to change under the client's feet.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::manifest::{len_u64, Config, Entry, Manifest, MAX_MANIFEST_BYTES};
use super::remote::{
    vault_root, BlobPut, DeleteOutcome, Fetched, Head, ManifestCondition, Pod, WriteFailure,
};
use super::scan::sha256_hex;
use super::state::State;
use super::{Engine, Report};
use crate::error::CliError;

/// One request the fake pod saw.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    GetManifest,
    HeadManifest,
    PutManifest(String),
    PutBlob(String),
    HasBlob(String),
    GetBlob(String),
    DeleteBlob(String),
}

impl Op {
    fn is_write(&self) -> bool {
        matches!(
            self,
            Self::PutManifest(_) | Self::PutBlob(_) | Self::DeleteBlob(_)
        )
    }
}

type Hook = Box<dyn FnMut(&MemPod, &Op)>;

/// Runs between a delete's `HEAD` and its conditional `DELETE`.
type AfterHead = Box<dyn FnMut(&MemPod, &str)>;

/// Runs when a manifest write arrives, before the pod looks at it.
type BeforePut = Box<dyn FnMut(&MemPod)>;

/// How the next manifest write goes wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// The pod applies the write, then the client sees an error (the cut
    /// came after the body, or a relayed 503): the write landed.
    AppliedThenError,
    /// The client sees an error and the pod never saw the write.
    ErrorBeforeApply,
}

#[derive(Default)]
struct Store {
    manifest: Option<(Vec<u8>, u64)>,
    blobs: BTreeMap<String, Vec<u8>>,
    /// The entity tag generation of each blob created through the pod; a
    /// blob put straight into `blobs` has generation 0.
    blob_gen: BTreeMap<String, u64>,
    next_gen: u64,
    version: u64,
    log: Vec<Op>,
}

/// A pod in memory.
#[derive(Default)]
struct MemPod {
    store: RefCell<Store>,
    hook: RefCell<Option<Hook>>,
    /// Requests that succeed before every later one fails.
    budget: Cell<Option<usize>>,
    /// The node's write limit for one body.
    max_body: Cell<Option<usize>>,
    /// The next manifest write fails this way, once.
    fault: Cell<Option<Fault>>,
    /// A manifest write answers no entity tag.
    omit_put_etag: Cell<bool>,
    /// A blob write over this many bytes fails with a reset connection.
    reset_over: Cell<Option<usize>>,
    /// Runs after a delete's `HEAD`, before its `DELETE`.
    after_head: RefCell<Option<AfterHead>>,
    /// Runs when a manifest write arrives.
    before_put: RefCell<Option<BeforePut>>,
    /// The next this many blob deletes are rate-limited by the gate: nothing
    /// is deleted and the caller is told to start again.
    delete_429: Cell<u32>,
    /// A read of the manifest (`GET` or `HEAD`) answers no entity tag.
    omit_get_etag: Cell<bool>,
}

impl MemPod {
    fn begin(&self, op: Op) -> Result<(), CliError> {
        let hook = self.hook.borrow_mut().take();
        if let Some(mut hook) = hook {
            hook(self, &op);
            let mut slot = self.hook.borrow_mut();
            if slot.is_none() {
                *slot = Some(hook);
            }
        }
        self.store.borrow_mut().log.push(op);
        if let Some(left) = self.budget.get() {
            if left == 0 {
                self.store.borrow_mut().log.pop();
                return Err(CliError::Local("the connection was cut".to_owned()));
            }
            self.budget.set(Some(left - 1));
        }
        Ok(())
    }

    fn etag(version: u64) -> String {
        format!("\"m{version}\"")
    }

    fn manifest_bytes(&self) -> Option<Vec<u8>> {
        self.store
            .borrow()
            .manifest
            .as_ref()
            .map(|(b, _)| b.clone())
    }

    fn manifest(&self) -> Option<Manifest> {
        self.manifest_bytes()
            .map(|b| Manifest::parse(&b, "main").expect("the pod's manifest is valid"))
    }

    fn writes(&self) -> Vec<Op> {
        self.store
            .borrow()
            .log
            .iter()
            .filter(|op| op.is_write())
            .cloned()
            .collect()
    }

    fn clear_log(&self) {
        self.store.borrow_mut().log.clear();
    }

    /// Puts a blob in as another device would: a new generation, so a
    /// delete conditional on the old one no longer matches.
    fn readd_blob(&self, sha256: &str, bytes: &[u8]) {
        let mut store = self.store.borrow_mut();
        store.next_gen += 1;
        let generation = store.next_gen;
        store.blobs.insert(sha256.to_owned(), bytes.to_vec());
        store.blob_gen.insert(sha256.to_owned(), generation);
    }

    /// Replaces the manifest as another device would.
    fn put_as_other_device(&self, manifest: &Manifest) {
        let mut store = self.store.borrow_mut();
        store.version += 1;
        let version = store.version;
        store.manifest = Some((manifest.to_bytes(), version));
    }
}

impl Pod for MemPod {
    fn get_manifest(&self) -> Result<Option<Fetched>, CliError> {
        self.begin(Op::GetManifest)?;
        Ok(self
            .store
            .borrow()
            .manifest
            .as_ref()
            .map(|(bytes, v)| Fetched {
                bytes: bytes.clone(),
                etag: (!self.omit_get_etag.get()).then(|| Self::etag(*v)),
            }))
    }

    fn head_manifest(&self) -> Result<Option<Head>, CliError> {
        self.begin(Op::HeadManifest)?;
        Ok(self.store.borrow().manifest.as_ref().map(|(_, v)| Head {
            etag: (!self.omit_get_etag.get()).then(|| Self::etag(*v)),
        }))
    }

    fn put_manifest(
        &self,
        bytes: &[u8],
        condition: ManifestCondition<'_>,
    ) -> Result<Option<String>, WriteFailure> {
        let label = match condition {
            ManifestCondition::Create => "If-None-Match: *".to_owned(),
            ManifestCondition::IfMatch(tag) => format!("If-Match: {tag}"),
        };
        let op = Op::PutManifest(label);
        if let Err(err) = self.begin(op) {
            return Err(err.into());
        }
        // Every manifest a client sends must pass the reader's own check.
        if let Err(err) = Manifest::parse(bytes, "main") {
            return Err(WriteFailure::Failed(CliError::Local(format!(
                "the client sent a manifest a reader refuses: {err}"
            ))));
        }
        let before = self.before_put.borrow_mut().take();
        if let Some(mut before) = before {
            before(self);
        }
        let fault = self.fault.take();
        if fault == Some(Fault::ErrorBeforeApply) {
            return Err(WriteFailure::Failed(CliError::Local(
                "the connection was cut before the write".to_owned(),
            )));
        }
        let mut store = self.store.borrow_mut();
        let ok = match (&store.manifest, condition) {
            (None, ManifestCondition::Create) => true,
            (Some((_, v)), ManifestCondition::IfMatch(tag)) => Self::etag(*v) == tag,
            _ => false,
        };
        if !ok {
            return Err(WriteFailure::Precondition);
        }
        store.version += 1;
        let version = store.version;
        store.manifest = Some((bytes.to_vec(), version));
        drop(store);
        if fault == Some(Fault::AppliedThenError) {
            return Err(WriteFailure::Failed(CliError::Local(
                "the connection was cut after the write".to_owned(),
            )));
        }
        if self.omit_put_etag.get() {
            return Ok(None);
        }
        Ok(Some(Self::etag(version)))
    }

    fn put_blob(&self, sha256: &str, bytes: &[u8]) -> Result<BlobPut, WriteFailure> {
        if let Err(err) = self.begin(Op::PutBlob(sha256.to_owned())) {
            return Err(err.into());
        }
        if self.max_body.get().is_some_and(|max| bytes.len() > max) {
            return Err(WriteFailure::TooLarge);
        }
        if self.reset_over.get().is_some_and(|max| bytes.len() > max) {
            return Err(WriteFailure::Failed(CliError::Unreachable {
                url: "https://stratum.example/".to_owned(),
                message: "connection reset by peer".to_owned(),
            }));
        }
        if self.store.borrow().blobs.contains_key(sha256) {
            return Ok(BlobPut::Existed);
        }
        self.readd_blob(sha256, bytes);
        Ok(BlobPut::Created)
    }

    fn has_blob(&self, sha256: &str) -> Result<bool, CliError> {
        self.begin(Op::HasBlob(sha256.to_owned()))?;
        Ok(self.store.borrow().blobs.contains_key(sha256))
    }

    fn get_blob(&self, sha256: &str, _limit: u64) -> Result<Option<Vec<u8>>, CliError> {
        self.begin(Op::GetBlob(sha256.to_owned()))?;
        Ok(self.store.borrow().blobs.get(sha256).cloned())
    }

    fn delete_blob(
        &self,
        sha256: &str,
        still_free: &mut dyn FnMut() -> Result<bool, CliError>,
    ) -> Result<DeleteOutcome, CliError> {
        self.begin(Op::DeleteBlob(sha256.to_owned()))?;
        // HEAD: the blob's tag, or nothing to delete.
        let tag = {
            let store = self.store.borrow();
            if !store.blobs.contains_key(sha256) {
                return Ok(DeleteOutcome::Deleted);
            }
            store.blob_gen.get(sha256).copied().unwrap_or(0)
        };
        if !still_free()? {
            // The `DELETE` was never sent: the log holds only what was.
            let mut store = self.store.borrow_mut();
            if let Some(at) = store
                .log
                .iter()
                .rposition(|op| *op == Op::DeleteBlob(sha256.to_owned()))
            {
                store.log.remove(at);
            }
            return Ok(DeleteOutcome::Spared);
        }
        if self.delete_429.get() > 0 {
            self.delete_429.set(self.delete_429.get() - 1);
            return Ok(DeleteOutcome::Busy {
                wait: std::time::Duration::ZERO,
            });
        }
        let hook = self.after_head.borrow_mut().take();
        if let Some(mut hook) = hook {
            hook(self, sha256);
            let mut slot = self.after_head.borrow_mut();
            if slot.is_none() {
                *slot = Some(hook);
            }
        }
        // DELETE If-Match: a blob that changed or went meanwhile is left.
        let mut store = self.store.borrow_mut();
        let now = store.blob_gen.get(sha256).copied().unwrap_or(0);
        if store.blobs.contains_key(sha256) && now == tag {
            store.blobs.remove(sha256);
            store.blob_gen.remove(sha256);
        }
        Ok(DeleteOutcome::Deleted)
    }
}

// ------------------------------------------------------------- helpers

fn engine<'a>(pod: &'a MemPod, dir: &'a Path) -> Engine<'a> {
    Engine {
        pod,
        root: dir,
        member: "aa".to_owned(),
        origin: "https://stratum.example".to_owned(),
        name: "main".to_owned(),
        include_obsidian_config: false,
    }
}

fn engine_with<'a>(pod: &'a MemPod, dir: &'a Path, config: Config) -> Engine<'a> {
    Engine {
        include_obsidian_config: config == Config::Synced,
        ..engine(pod, dir)
    }
}

/// A pull then a push, as `vault sync` does; the push's report.
fn sync(pod: &MemPod, dir: &Path) -> Result<Report, CliError> {
    pull(pod, dir)?;
    push(pod, dir)
}

fn push(pod: &MemPod, dir: &Path) -> Result<Report, CliError> {
    let mut report = Report::default();
    engine(pod, dir).push(&mut report).map(|()| report)
}

fn pull(pod: &MemPod, dir: &Path) -> Result<Report, CliError> {
    let mut report = Report::default();
    engine(pod, dir).pull(&mut report).map(|()| report)
}

fn repair(pod: &MemPod, dir: &Path) -> Result<Report, CliError> {
    let mut report = Report::default();
    engine(pod, dir).repair(&mut report).map(|()| report)
}

fn status(pod: &MemPod, dir: &Path) -> Result<Report, CliError> {
    let mut report = Report::default();
    engine(pod, dir).status(&mut report).map(|()| report)
}

fn write(dir: &Path, rel: &str, bytes: &[u8]) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    fs::write(path, bytes).expect("write");
}

fn read(dir: &Path, rel: &str) -> Vec<u8> {
    fs::read(dir.join(rel)).unwrap_or_else(|err| panic!("{rel}: {err}"))
}

fn exists(dir: &Path, rel: &str) -> bool {
    fs::symlink_metadata(dir.join(rel)).is_ok()
}

/// Every synced file under `dir`, by path.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    super::scan::scan(dir, Config::Left)
        .expect("scan")
        .files
        .keys()
        .map(|p| (p.clone(), read(dir, p)))
        .collect()
}

fn sha(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

fn dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("dir")
}

fn state(dir: &Path) -> State {
    State::load(dir).expect("load").expect("a state")
}

// --------------------------------------------------------------- rows

#[test]
fn vs1_the_prefix_is_built_from_the_callers_key() {
    let owner = stratum_node_core::DidNostr::from_hex(
        "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
    )
    .expect("key");
    let root = vault_root(&owner, "main").expect("root");
    assert_eq!(root.owner(), owner);
    assert_eq!(
        root.as_str(),
        "/pods/79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798/vault/main/"
    );
    for bad in ["", "A", "a/b", "../x", "a b", "a.b", &"a".repeat(65)] {
        assert!(vault_root(&owner, bad).is_err(), "{bad:?}");
    }
}

#[test]
fn vs2_pod_names_are_inside_the_pod_alphabet() {
    let owner = stratum_node_core::DidNostr::from_hex(
        "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798",
    )
    .expect("key");
    let root = vault_root(&owner, "main").expect("root");
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "x.acl", b"1");
    write(d.path(), ".hidden", b"2");
    write(d.path(), "Café 100%/Ünï.md", b"3");
    write(d.path(), &format!("{}.md", "n".repeat(250)), b"4");
    push(&pod, d.path()).expect("push");
    let log = pod.store.borrow().log.clone();
    assert_ne!(log.len(), 0);
    for op in log {
        let name = match op {
            Op::PutBlob(sha) | Op::HasBlob(sha) | Op::GetBlob(sha) | Op::DeleteBlob(sha) => {
                format!("blobs/{sha}")
            }
            Op::GetManifest | Op::HeadManifest | Op::PutManifest(_) => "manifest.json".to_owned(),
        };
        let path = root.join(&name).expect("the pod accepts the name");
        assert!(!path.is_acl(), "{name}");
    }
}

#[test]
fn vs3_awkward_names_reach_a_second_folder_unchanged() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    let deep = format!("{}/leaf.md", vec!["d"; 20].join("/"));
    let long = format!("{}.md", "n".repeat(250));
    let names = [
        "Daily/2026-12-14 Café.md",
        "100% done #1.md",
        "UPPER lower.MD",
        "x.acl",
        "x.meta",
        ".hidden",
        "日本語/ノート.md",
        long.as_str(),
        deep.as_str(),
    ];
    for (i, name) in names.iter().enumerate() {
        write(a.path(), name, format!("body {i}").as_bytes());
    }
    push(&pod, a.path()).expect("push");
    let report = pull(&pod, b.path()).expect("pull");
    assert!(!report.needs_attention(), "{report:?}");
    assert_eq!(tree(a.path()), tree(b.path()));
    assert_eq!(tree(b.path()).len(), names.len());
}

#[test]
fn vs4_every_write_carries_a_precondition() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"one");
    write(d.path(), "b.md", b"two");
    push(&pod, d.path()).expect("first push");
    write(d.path(), "a.md", b"one, edited");
    fs::remove_file(d.path().join("b.md")).expect("rm");
    push(&pod, d.path()).expect("second push");
    let writes = pod.writes();
    let manifests: Vec<_> = writes
        .iter()
        .filter_map(|op| match op {
            Op::PutManifest(cond) => Some(cond.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(manifests.len(), 2);
    assert_eq!(manifests[0], "If-None-Match: *");
    assert!(manifests[1].starts_with("If-Match: \"m"), "{manifests:?}");
    // Blob writes are create-only by construction (the trait has no other
    // form), and a delete is done by `delete_blob`, which the real pod
    // implementation sends with If-Match of the tag a HEAD returned.
    assert!(writes.iter().any(|op| matches!(op, Op::PutBlob(_))));
    assert!(writes.iter().any(|op| matches!(op, Op::DeleteBlob(_))));
}

#[test]
fn vs5_the_manifest_is_the_last_write_and_lists_every_file() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"one");
    write(d.path(), "sub/b.md", b"two");
    let report = push(&pod, d.path()).expect("push");
    assert_eq!(report.revision, 1);
    let writes = pod.writes();
    assert!(
        matches!(writes.last(), Some(Op::PutManifest(_))),
        "{writes:?}"
    );
    assert_eq!(
        writes
            .iter()
            .filter(|op| matches!(op, Op::PutManifest(_)))
            .count(),
        1
    );
    let manifest = pod.manifest().expect("manifest");
    assert_eq!(manifest.revision, 1);
    let got: Vec<_> = manifest
        .files
        .iter()
        .map(|e| (e.path.as_str(), e.size, e.sha256.clone(), e.pod.clone()))
        .collect();
    assert_eq!(
        got,
        [
            ("a.md", 3, sha(b"one"), sha(b"one")),
            ("sub/b.md", 3, sha(b"two"), sha(b"two")),
        ]
    );
    write(d.path(), "a.md", b"changed");
    assert_eq!(push(&pod, d.path()).expect("push").revision, 2);
    assert_eq!(pod.manifest().expect("manifest").revision, 2);
}

#[test]
fn vs6_an_interrupted_push_leaves_the_last_revision_and_resumes() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "keep.md", b"keep v1");
    write(a.path(), "edit.md", b"edit v1");
    push(&pod, a.path()).expect("revision 1");
    let before = pod.manifest_bytes();
    // A second revision with two new blobs; the connection is cut after the
    // first blob and before the manifest.
    write(a.path(), "edit.md", b"edit v2");
    write(a.path(), "new.md", b"new v1");
    pod.clear_log();
    pod.budget.set(Some(2)); // the manifest read, then one blob
    let err = push(&pod, a.path()).expect_err("cut");
    assert!(err.to_string().contains("cut"), "{err}");
    pod.budget.set(None);
    assert_eq!(pod.manifest_bytes(), before, "the previous manifest stands");
    assert_eq!(
        state(a.path()).revision,
        1,
        "the state claims nothing newer"
    );
    // A reader meanwhile gets revision 1 complete.
    pull(&pod, b.path()).expect("pull");
    assert_eq!(read(b.path(), "edit.md"), b"edit v1");
    assert!(!exists(b.path(), "new.md"));
    // Running the push again finishes it.
    pod.clear_log();
    let report = push(&pod, a.path()).expect("resumed push");
    assert_eq!(report.revision, 2);
    let created = pod
        .store
        .borrow()
        .blobs
        .keys()
        .filter(|k| **k == sha(b"edit v2") || **k == sha(b"new v1"))
        .count();
    assert_eq!(created, 2);
    assert_eq!(pod.manifest().expect("manifest").revision, 2);
}

#[test]
fn vs7_a_pull_applies_a_revision_whole_or_not_at_all() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "one.md", b"one");
    write(a.path(), "two.md", b"two");
    push(&pod, a.path()).expect("push");
    write(b.path(), "local.md", b"mine");
    // A blob is missing.
    pod.store.borrow_mut().blobs.remove(&sha(b"two"));
    pod.clear_log();
    let err = pull(&pod, b.path()).expect_err("incomplete");
    let text = err.to_string();
    assert!(text.contains("revision 1"), "{text}");
    assert!(text.contains("incomplete"), "{text}");
    assert!(text.contains("vault repair"), "{text}");
    assert_eq!(
        pod.store
            .borrow()
            .log
            .iter()
            .filter(|op| **op == Op::GetManifest)
            .count(),
        2,
        "the manifest is read again once"
    );
    assert_eq!(
        tree(b.path()).len(),
        1,
        "nothing was written: {:?}",
        tree(b.path())
    );
    assert!(State::load(b.path()).expect("load").is_none());
    // A blob with the wrong bytes.
    pod.store
        .borrow_mut()
        .blobs
        .insert(sha(b"two"), b"tw0".to_vec());
    let err = pull(&pod, b.path()).expect_err("mismatch");
    assert!(err.to_string().contains("incomplete"), "{err}");
    assert_eq!(tree(b.path()).len(), 1);
    assert!(!exists(b.path(), "one.md"), "not even the good file");
    // A tampered blob is not missing, so `repair` (which looks for missing
    // blobs) leaves it; a pod that lost it is repaired below.
    pod.store.borrow_mut().blobs.remove(&sha(b"two"));
    // A device that does not hold the bytes cannot repair it.
    let report = repair(&pod, b.path()).expect("repair runs");
    assert!(report.needs_attention(), "{report:?}");
    assert_eq!(report.unrepaired.len(), 1);
    assert_eq!(report.repaired, Vec::<String>::new());
    // A device that holds the bytes repairs it with `vault repair`, and a
    // reader then gets the revision.
    let report = repair(&pod, a.path()).expect("repair");
    assert_eq!(report.repaired, [sha(b"two")]);
    assert!(!report.needs_attention());
    assert_eq!(
        pod.store
            .borrow()
            .blobs
            .get(&sha(b"two"))
            .map(Vec::as_slice),
        Some(&b"two"[..])
    );
    assert!(
        repair(&pod, a.path()).expect("again").up_to_date,
        "nothing left to do"
    );
    pull(&pod, b.path()).expect("complete now");
    assert_eq!(read(b.path(), "two.md"), b"two");
}

#[test]
fn vs8_a_push_after_another_devices_push_is_refused() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "a.md", b"1");
    push(&pod, a.path()).expect("push");
    pull(&pod, b.path()).expect("pull");
    write(a.path(), "a.md", b"2");
    push(&pod, a.path()).expect("A pushes first");
    write(b.path(), "a.md", b"3");
    pod.clear_log();
    let err = push(&pod, b.path()).expect_err("B must pull first");
    assert_eq!(err.exit_code(), crate::exit::PRECONDITION_FAILED);
    assert!(err.to_string().contains("pull"), "{err}");
    assert!(
        pod.writes().is_empty(),
        "nothing was written: {:?}",
        pod.writes()
    );
    assert_eq!(state(b.path()).revision, 1);
}

#[test]
fn vs8_a_lost_race_publishes_nothing_and_deletes_nothing() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "a.md", b"1");
    write(a.path(), "gone.md", b"g");
    push(&pod, a.path()).expect("push");
    pull(&pod, b.path()).expect("pull");
    fs::remove_file(b.path().join("gone.md")).expect("rm");
    write(b.path(), "a.md", b"b's edit");
    // Between B's check and B's manifest write, A publishes.
    let other = Manifest::new("main", 2, pod.manifest().expect("m").files);
    *pod.hook.borrow_mut() = Some(Box::new(move |pod, op| {
        if matches!(op, Op::PutManifest(_)) {
            pod.put_as_other_device(&other);
        }
    }));
    let err = push(&pod, b.path()).expect_err("race lost");
    assert_eq!(err.exit_code(), crate::exit::PRECONDITION_FAILED, "{err}");
    let writes = pod.writes();
    assert!(
        !writes.iter().any(|op| matches!(op, Op::DeleteBlob(_))),
        "{writes:?}"
    );
    let after = state(b.path());
    assert_eq!(after.revision, 1, "the state is not advanced");
    assert!(
        after.pending_deletes.is_empty(),
        "no delete is left pending"
    );
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"g")));
}

#[test]
fn vs9_a_conflict_keeps_both_versions() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "note.md", b"base");
    push(&pod, a.path()).expect("push");
    pull(&pod, b.path()).expect("pull");
    // Both edit offline; A reconnects first.
    write(a.path(), "note.md", b"from A");
    write(b.path(), "note.md", b"from B");
    push(&pod, a.path()).expect("A pushes");
    let report = pull(&pod, b.path()).expect("B pulls");
    let saved = format!("note.conflict-{}.md", &sha(b"from B")[..8]);
    assert_eq!(report.conflicts, [("note.md".to_owned(), saved.clone())]);
    assert!(report.needs_attention());
    assert_eq!(
        read(b.path(), "note.md"),
        b"from A",
        "the pod's copy keeps the name"
    );
    assert_eq!(read(b.path(), &saved), b"from B", "B's version is saved");
    // A repeated pull makes no second file and no second conflict.
    let again = pull(&pod, b.path()).expect("again");
    assert_eq!(again.conflicts, []);
    assert_eq!(tree(b.path()).len(), 2);
    // Both versions reach the pod, then A.
    push(&pod, b.path()).expect("B pushes");
    pull(&pod, a.path()).expect("A pulls");
    assert_eq!(read(a.path(), &saved), b"from B");
    assert_eq!(read(a.path(), "note.md"), b"from A");
    assert_eq!(tree(a.path()), tree(b.path()));
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"from B")));
}

#[test]
fn vs9_a_conflict_file_never_replaces_a_different_file_at_its_name() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "note.md", b"base");
    push(&pod, a.path()).expect("push");
    pull(&pod, b.path()).expect("pull");
    write(a.path(), "note.md", b"from A");
    write(b.path(), "note.md", b"from B");
    push(&pod, a.path()).expect("A pushes");
    let saved = format!("note.conflict-{}.md", &sha(b"from B")[..8]);
    write(b.path(), &saved, b"someone else's file");
    let report = pull(&pod, b.path()).expect("pull");
    assert_eq!(report.conflicts, []);
    assert_eq!(report.held.len(), 1, "{report:?}");
    assert_eq!(read(b.path(), &saved), b"someone else's file");
    assert_eq!(
        read(b.path(), "note.md"),
        b"from B",
        "B's file is untouched"
    );
    // Pushing must not overwrite the pod's copy with the held path.
    let err = push(&pod, b.path());
    assert!(err.is_ok(), "{err:?}");
    let manifest = pod.manifest().expect("manifest");
    let entry = manifest
        .files
        .iter()
        .find(|e| e.path == "note.md")
        .expect("entry");
    assert_eq!(
        entry.sha256,
        sha(b"from A"),
        "the pod's copy is not overwritten"
    );
}

#[test]
fn vs10_a_delete_never_beats_an_edit() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "gone.md", b"base");
    write(a.path(), "edited.md", b"base");
    write(a.path(), "plain.md", b"base");
    push(&pod, a.path()).expect("push");
    pull(&pod, b.path()).expect("pull");
    // A deletes `gone` and `plain`, edits `edited`... B edits `gone`, deletes `edited`.
    fs::remove_file(a.path().join("gone.md")).expect("rm");
    fs::remove_file(a.path().join("plain.md")).expect("rm");
    write(a.path(), "edited.md", b"A's edit");
    push(&pod, a.path()).expect("A pushes");
    write(b.path(), "gone.md", b"B's edit");
    fs::remove_file(b.path().join("edited.md")).expect("rm");
    let report = pull(&pod, b.path()).expect("pull");
    // The edit survives the delete on either side.
    assert_eq!(read(b.path(), "gone.md"), b"B's edit");
    assert_eq!(read(b.path(), "edited.md"), b"A's edit");
    // An unedited file deleted in the pod goes.
    assert!(!exists(b.path(), "plain.md"));
    assert!(report.notes.len() >= 2, "{report:?}");
    push(&pod, b.path()).expect("B pushes");
    let paths: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(paths, ["edited.md", "gone.md"]);
}

#[test]
fn vs11_a_rename_moves_no_data() {
    let (pod, a) = (MemPod::default(), dir());
    write(a.path(), "old name.md", b"the bytes");
    push(&pod, a.path()).expect("push");
    fs::create_dir(a.path().join("moved")).expect("dir");
    fs::rename(
        a.path().join("old name.md"),
        a.path().join("moved/new name.md"),
    )
    .expect("mv");
    pod.clear_log();
    let report = push(&pod, a.path()).expect("push");
    assert_eq!(
        report.renamed,
        [("old name.md".to_owned(), "moved/new name.md".to_owned())]
    );
    assert!(
        !pod.writes().iter().any(|op| matches!(op, Op::PutBlob(_))),
        "{:?}",
        pod.writes()
    );
    assert!(
        !pod.writes()
            .iter()
            .any(|op| matches!(op, Op::DeleteBlob(_))),
        "the blob is still named"
    );
    let manifest = pod.manifest().expect("m");
    assert_eq!(manifest.files.len(), 1);
    assert_eq!(manifest.files[0].path, "moved/new name.md");
}

#[test]
fn vs12_a_delete_and_a_rename_survive_a_reconnect() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    for n in ["delete me.md", "rename me.md", "b edits me.md", "stay.md"] {
        write(a.path(), n, n.as_bytes());
    }
    push(&pod, a.path()).expect("push");
    pull(&pod, b.path()).expect("pull");
    // A, offline: deletes one note and renames another.
    fs::remove_file(a.path().join("delete me.md")).expect("rm");
    fs::rename(a.path().join("rename me.md"), a.path().join("renamed.md")).expect("mv");
    // B edits a third and pushes meanwhile.
    write(b.path(), "b edits me.md", b"edited by B");
    push(&pod, b.path()).expect("B pushes");
    // A reconnects.
    let report = pull(&pod, a.path()).expect("A pulls");
    assert!(!report.needs_attention(), "{report:?}");
    push(&pod, a.path()).expect("A pushes");
    pull(&pod, b.path()).expect("B pulls");
    let expected: Vec<_> = ["b edits me.md", "renamed.md", "stay.md"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    assert_eq!(tree(a.path()).keys().cloned().collect::<Vec<_>>(), expected);
    assert_eq!(tree(a.path()), tree(b.path()));
    assert_eq!(read(a.path(), "b edits me.md"), b"edited by B");
    let on_pod: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(on_pod, expected);
}

#[test]
fn vs15_a_link_planted_on_a_pull_path_is_refused() {
    let (pod, a, b, outside) = (MemPod::default(), dir(), dir(), dir());
    write(a.path(), "sub/file.md", b"inside");
    write(a.path(), "top.md", b"top");
    push(&pod, a.path()).expect("push");
    symlink(outside.path(), b.path().join("sub")).expect("link a folder");
    symlink(outside.path().join("target"), b.path().join("top.md")).expect("link a file");
    let report = pull(&pod, b.path()).expect("pull");
    assert!(report.needs_attention());
    assert!(
        fs::read_dir(outside.path())
            .expect("outside")
            .next()
            .is_none(),
        "nothing was written through a link"
    );
    assert!(fs::symlink_metadata(b.path().join("top.md"))
        .expect("meta")
        .file_type()
        .is_symlink());
}

#[test]
fn vs16_a_hostile_manifest_writes_nothing_outside_the_folder() {
    let pod = MemPod::default();
    // The folder sits inside a private parent, so an escape lands where the
    // test can see it and nowhere else.
    let outer = dir();
    let folder = outer.path().join("vault");
    fs::create_dir(&folder).expect("folder");
    let entry = |path: &str| Entry {
        path: path.to_owned(),
        pod: sha(b"x"),
        size: 1,
        sha256: sha(b"x"),
    };
    pod.store
        .borrow_mut()
        .blobs
        .insert(sha(b"x"), b"x".to_vec());
    for path in [
        "../escape.md",
        "/etc/escape.md",
        "a/../../escape.md",
        ".stratum-vault/state.json",
    ] {
        pod.put_as_other_device(&Manifest::new("main", 1, vec![entry(path)]));
        let err = pull(&pod, &folder).expect_err(path);
        assert!(err.to_string().contains("refused"), "{path}: {err}");
        assert!(tree(&folder).is_empty(), "{path}");
        assert!(!outer.path().join("escape.md").exists(), "{path}");
        assert!(State::load(&folder).expect("load").is_none());
    }
}

#[test]
fn vs17_an_oversized_file_is_skipped_and_the_node_limit_is_named() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "small.md", b"ok");
    write(d.path(), "medium.bin", &vec![7u8; 5000]);
    let big = fs::File::create(d.path().join("huge.bin")).expect("huge");
    big.set_len(super::manifest::MAX_FILE_BYTES + 1)
        .expect("sparse");
    pod.max_body.set(Some(1000));
    let report = push(&pod, d.path()).expect("push");
    assert!(report.needs_attention());
    let skipped: BTreeMap<_, _> = report
        .skipped
        .iter()
        .map(|s| (s.path.as_str(), s.reason.as_str()))
        .collect();
    assert!(skipped["huge.bin"].contains("larger than"), "{skipped:?}");
    assert!(
        skipped["medium.bin"].contains("limit on one write"),
        "{skipped:?}"
    );
    let paths: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(paths, ["small.md"]);
}

#[test]
fn vs17_a_vault_whose_manifest_would_be_too_large_sends_nothing() {
    let (pod, d) = (MemPod::default(), dir());
    // Long paths that stay under macOS PATH_MAX (1024) while still making a
    // manifest larger than MAX_MANIFEST_BYTES from relatively few files.
    let folder = vec!["d".repeat(200); 3].join("/");
    let stem = "f".repeat(200);
    fs::create_dir_all(d.path().join(&folder)).expect("deep");
    let count = 9_500;
    for i in 0..count {
        fs::write(
            d.path().join(&folder).join(format!("{i:05}_{stem}.md")),
            format!("{i}"),
        )
        .expect("f");
    }
    let err = push(&pod, d.path()).expect_err("too large");
    assert_eq!(err.exit_code(), crate::exit::USAGE, "{err}");
    assert!(err.to_string().contains("manifest"), "{err}");
    assert!(
        err.to_string().contains(&MAX_MANIFEST_BYTES.to_string()),
        "{err}"
    );
    assert!(pod.writes().is_empty(), "no blob was written");
    assert!(pod.store.borrow().blobs.is_empty());
}

/// The number of typical files a manifest holds, for the guide.
#[test]
fn a_manifest_holds_38_thousand_ordinary_files() {
    let entry = |i: u64| Entry {
        path: format!("Notes/Projects/Project {i:06} meeting notes.md"),
        pod: sha(&i.to_le_bytes()),
        size: 1234,
        sha256: sha(&i.to_le_bytes()),
    };
    let files: Vec<_> = (0..38_000).map(entry).collect();
    let bytes = Manifest::new("main", 1, files).to_bytes();
    assert!(
        len_u64(bytes.len()) < MAX_MANIFEST_BYTES,
        "38,000 files with 45-byte paths take {} bytes",
        bytes.len()
    );
}

#[test]
fn vs18_a_folder_belongs_to_one_member_origin_and_vault() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"1");
    push(&pod, d.path()).expect("push");
    assert!(exists(d.path(), ".stratum-vault/state.json"));
    assert!(!pod
        .manifest()
        .expect("m")
        .files
        .iter()
        .any(|e| e.path.starts_with(".stratum-vault")));
    let mut other = engine(&pod, d.path());
    other.member = "bb".to_owned();
    assert!(other.open_state().is_err(), "another key");
    let mut other = engine(&pod, d.path());
    other.name = "notes".to_owned();
    assert!(other.open_state().is_err(), "another vault");
    let link = dir();
    symlink(d.path(), link.path().join("vault")).expect("link");
    let linked_path = link.path().join("vault");
    let linked = engine(&pod, &linked_path);
    assert!(
        linked.open_state().is_err(),
        "a link to the folder is refused"
    );
}

#[test]
fn vs19_what_cannot_be_synced_is_reported_and_the_rest_syncs() {
    let (pod, d, outside) = (MemPod::default(), dir(), dir());
    write(outside.path(), "secret.md", b"secret");
    write(d.path(), "ok.md", b"fine");
    symlink(outside.path().join("secret.md"), d.path().join("link.md")).expect("link");
    let report = push(&pod, d.path()).expect("push");
    assert!(report.needs_attention());
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].path, "link.md");
    let paths: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(paths, ["ok.md"]);
    assert!(
        !pod.store.borrow().blobs.contains_key(&sha(b"secret")),
        "the link's target was never read"
    );
}

#[test]
fn vs20_status_writes_nothing() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "a.md", b"1");
    push(&pod, a.path()).expect("push");
    pull(&pod, b.path()).expect("pull");
    write(a.path(), "c.md", b"from A");
    push(&pod, a.path()).expect("A pushes");
    write(b.path(), "b.md", b"local only");
    let snapshot = |pod: &MemPod| {
        (
            tree(b.path()),
            pod.manifest_bytes(),
            pod.store.borrow().blobs.clone(),
        )
    };
    let before = snapshot(&pod);
    let state_before = fs::read(b.path().join(".stratum-vault/state.json")).expect("state");
    pod.clear_log();
    let report = status(&pod, b.path()).expect("status");
    assert_eq!(report.pulled, ["c.md"]);
    let said = report.lines().join("\n");
    assert!(
        said.contains("a pull would write to the folder: 1"),
        "{said}"
    );
    assert!(!said.contains("written to the folder"), "{said}");
    assert!(
        report.notes.iter().any(|n| n.contains("newer revision")),
        "{report:?}"
    );
    assert!(pod.writes().is_empty(), "{:?}", pod.writes());
    assert_eq!(before, snapshot(&pod));
    assert_eq!(
        state_before,
        fs::read(b.path().join(".stratum-vault/state.json")).expect("state"),
        "the state file is untouched"
    );
    // Up to date with the pod: status says what a push would send.
    pull(&pod, b.path()).expect("pull");
    let report = status(&pod, b.path()).expect("status");
    assert_eq!(report.pushed, ["b.md"]);
    // A folder never synced gets no state file from `status`.
    let fresh = dir();
    write(fresh.path(), "x.md", b"x");
    status(&pod, fresh.path()).expect("status");
    assert!(
        !exists(fresh.path(), ".stratum-vault"),
        "no state is created"
    );
}

#[test]
fn vs21_superseded_blobs_are_deleted_after_the_manifest_and_only_then() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"v1");
    write(d.path(), "b.md", b"keep");
    push(&pod, d.path()).expect("push");
    write(d.path(), "a.md", b"v2");
    pod.clear_log();
    // When the manifest is written, the delete is already recorded.
    let seen = std::rc::Rc::new(RefCell::new(None));
    let seen_in = std::rc::Rc::clone(&seen);
    let root = d.path().to_owned();
    *pod.hook.borrow_mut() = Some(Box::new(move |_, op| {
        if matches!(op, Op::PutManifest(_)) {
            *seen_in.borrow_mut() = Some(state(&root).pending_deletes);
        }
    }));
    let report = push(&pod, d.path()).expect("push");
    assert_eq!(report.deleted_blobs, 1);
    assert_eq!(
        seen.borrow().as_ref().expect("seen"),
        &[sha(b"v1")].into_iter().collect()
    );
    let writes = pod.writes();
    let put = writes
        .iter()
        .position(|op| matches!(op, Op::PutManifest(_)))
        .expect("put");
    let del = writes
        .iter()
        .position(|op| *op == Op::DeleteBlob(sha(b"v1")))
        .expect("delete");
    assert!(put < del, "{writes:?}");
    assert!(!writes.contains(&Op::DeleteBlob(sha(b"v2"))));
    assert!(!writes.contains(&Op::DeleteBlob(sha(b"keep"))));
    assert!(!pod.store.borrow().blobs.contains_key(&sha(b"v1")));
    assert!(state(d.path()).pending_deletes.is_empty());
}

#[test]
fn vs21a_a_pending_delete_drops_every_blob_the_current_manifest_names() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "a.md", b"v1");
    push(&pod, a.path()).expect("r1");
    pull(&pod, b.path()).expect("B pulls r1");
    write(a.path(), "a.md", b"v2");
    // A's push is cut at the first delete, after the manifest write: v1 is
    // a pending delete.
    *pod.hook.borrow_mut() = Some(Box::new(|pod, op| {
        if matches!(op, Op::DeleteBlob(_)) {
            pod.budget.set(Some(0));
        }
    }));
    push(&pod, a.path()).expect_err("cut at the delete");
    *pod.hook.borrow_mut() = None;
    pod.budget.set(None);
    assert!(state(a.path()).pending_deletes.contains(&sha(b"v1")));
    assert!(
        pod.store.borrow().blobs.contains_key(&sha(b"v1")),
        "still there"
    );
    // Meanwhile B, based on r1, re-adds the same bytes under a new name: v1
    // is not named by r2, but B sees it is there (412) and relies on it.
    pull(&pod, b.path()).expect("B pulls r2");
    write(b.path(), "again.md", b"v1");
    push(&pod, b.path()).expect("B pushes r3 naming v1");
    // A resumes: v1 is named by the current manifest, so it is not deleted.
    pod.clear_log();
    // (The push then refuses, as A is behind: the deletes come first.)
    let err = push(&pod, a.path()).expect_err("A is behind");
    assert_eq!(err.exit_code(), crate::exit::PRECONDITION_FAILED);
    let log = pod.store.borrow().log.clone();
    assert!(!log.contains(&Op::DeleteBlob(sha(b"v1"))), "{log:?}");
    assert!(state(a.path()).pending_deletes.is_empty());
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"v1")));
    // The revision B published is complete.
    pull(&pod, a.path()).expect("A pulls r3");
    assert_eq!(read(a.path(), "again.md"), b"v1");
}

#[test]
fn vs21b_a_blob_relied_on_that_vanishes_is_repaired_after_the_manifest_write() {
    let (pod, d) = (MemPod::default(), dir());
    // A blob left in the pod by an earlier, unfinished push of another device.
    pod.store
        .borrow_mut()
        .blobs
        .insert(sha(b"shared bytes"), b"shared bytes".to_vec());
    write(d.path(), "b.md", b"shared bytes");
    // That device's cleanup removes it right before this push checks.
    let removed = std::rc::Rc::new(Cell::new(false));
    let removed_in = std::rc::Rc::clone(&removed);
    *pod.hook.borrow_mut() = Some(Box::new(move |pod, op| {
        if matches!(op, Op::HasBlob(_)) && !removed_in.get() {
            removed_in.set(true);
            pod.store.borrow_mut().blobs.clear();
        }
    }));
    let report = push(&pod, d.path()).expect("push");
    assert!(removed.get());
    assert_eq!(report.repaired, [sha(b"shared bytes")]);
    assert!(report.lines().iter().any(|l| l.contains("repaired")));
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"shared bytes")));
    let c = dir();
    pull(&pod, c.path()).expect("the revision is complete");
    assert_eq!(read(c.path(), "b.md"), b"shared bytes");
}

#[test]
fn vs22_a_failure_part_way_leaves_a_continuable_state() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"v1");
    push(&pod, d.path()).expect("r1");
    write(d.path(), "a.md", b"v2");
    // Fail at the blob delete: after the manifest write.
    let fail = std::rc::Rc::new(Cell::new(true));
    let fail_in = std::rc::Rc::clone(&fail);
    *pod.hook.borrow_mut() = Some(Box::new(move |pod, op| {
        if matches!(op, Op::DeleteBlob(_)) && fail_in.get() {
            pod.budget.set(Some(0));
        }
    }));
    let err = push(&pod, d.path()).expect_err("cut at the delete");
    assert!(err.to_string().contains("cut"), "{err}");
    let after = state(d.path());
    assert_eq!(
        after.revision, 2,
        "the state follows the manifest the pod holds"
    );
    assert_eq!(pod.manifest().expect("m").revision, 2);
    assert!(after.pending_deletes.contains(&sha(b"v1")));
    fail.set(false);
    pod.budget.set(None);
    let report = push(&pod, d.path()).expect("next run");
    assert!(report.up_to_date);
    assert_eq!(report.deleted_blobs, 1);
    assert!(state(d.path()).pending_deletes.is_empty());
    assert!(!pod.store.borrow().blobs.contains_key(&sha(b"v1")));
}

#[test]
fn a_pull_refuses_a_manifest_older_than_the_state() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"1");
    push(&pod, d.path()).expect("r1");
    write(d.path(), "a.md", b"2");
    push(&pod, d.path()).expect("r2");
    let old = Manifest::new("main", 1, pod.manifest().expect("m").files);
    pod.put_as_other_device(&old);
    let err = pull(&pod, d.path()).expect_err("older");
    assert!(err.to_string().contains("older"), "{err}");
    let err = push(&pod, d.path()).expect_err("older");
    assert!(err.to_string().contains("older"), "{err}");
}

#[test]
fn two_folders_with_the_same_files_converge_without_a_conflict() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "a.md", b"same");
    write(b.path(), "a.md", b"same");
    push(&pod, a.path()).expect("push");
    let report = pull(&pod, b.path()).expect("pull");
    assert!(!report.needs_attention(), "{report:?}");
    assert_eq!(tree(a.path()), tree(b.path()));
    assert!(push(&pod, b.path()).expect("push").up_to_date);
}

#[test]
fn an_empty_pod_pulls_nothing_and_the_first_push_creates_revision_one() {
    let (pod, d) = (MemPod::default(), dir());
    let report = pull(&pod, d.path()).expect("pull");
    assert!(report.up_to_date);
    write(d.path(), "a.md", b"1");
    assert_eq!(push(&pod, d.path()).expect("push").revision, 1);
    let report = status(&pod, d.path()).expect("status");
    assert!(report.up_to_date, "{report:?}");
}

#[test]
fn the_conflict_state_is_resolved_when_the_owner_merges() {
    // After a conflict the owner edits the pod's copy by hand and deletes the
    // saved file; both changes propagate.
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "n.md", b"base");
    push(&pod, a.path()).expect("push");
    pull(&pod, b.path()).expect("pull");
    write(a.path(), "n.md", b"A");
    write(b.path(), "n.md", b"B");
    push(&pod, a.path()).expect("A");
    pull(&pod, b.path()).expect("B pulls: conflict");
    push(&pod, b.path()).expect("B pushes both");
    let saved = format!("n.conflict-{}.md", &sha(b"B")[..8]);
    write(b.path(), "n.md", b"A and B merged");
    fs::remove_file(b.path().join(&saved)).expect("rm");
    push(&pod, b.path()).expect("merged");
    pull(&pod, a.path()).expect("A pulls");
    assert_eq!(read(a.path(), "n.md"), b"A and B merged");
    assert!(!exists(a.path(), &saved));
    assert_eq!(tree(a.path()), tree(b.path()));
}

#[test]
fn names_are_escaped_before_they_reach_a_terminal() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "ok.md", b"fine");
    // A right-to-left override can make a name read as something else; a
    // link is skipped and named in the report.
    let tricky = "evil\u{202e}gpj.md";
    symlink("ok.md", d.path().join(tricky)).expect("link");
    let report = push(&pod, d.path()).expect("push");
    let text = report.lines().join("\n");
    assert!(text.contains("SKIPPED"), "{text}");
    assert!(!text.contains('\u{202e}'), "{text:?}");
}

#[test]
fn a_blob_reused_from_the_current_manifest_is_checked_after_the_write() {
    // A rename names an existing blob under a new path: it moves no data,
    // but the blob is relied on, so it is checked and, if gone, written again.
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "old.md", b"the bytes");
    push(&pod, d.path()).expect("r1");
    fs::rename(d.path().join("old.md"), d.path().join("new.md")).expect("mv");
    let removed = std::rc::Rc::new(Cell::new(false));
    let removed_in = std::rc::Rc::clone(&removed);
    *pod.hook.borrow_mut() = Some(Box::new(move |pod, op| {
        if matches!(op, Op::HasBlob(_)) && !removed_in.get() {
            removed_in.set(true);
            pod.store.borrow_mut().blobs.clear();
        }
    }));
    let report = push(&pod, d.path()).expect("rename push");
    assert!(removed.get(), "the reused blob was checked");
    assert_eq!(report.repaired, [sha(b"the bytes")]);
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"the bytes")));
}

#[test]
fn a_push_cut_off_before_the_blob_check_finishes_it_next_time() {
    let (pod, d) = (MemPod::default(), dir());
    pod.store
        .borrow_mut()
        .blobs
        .insert(sha(b"shared"), b"shared".to_vec());
    write(d.path(), "b.md", b"shared");
    // Cut off at the first check after the manifest is written, and the blob
    // goes missing meanwhile.
    *pod.hook.borrow_mut() = Some(Box::new(|pod, op| {
        if matches!(op, Op::HasBlob(_)) {
            pod.store.borrow_mut().blobs.clear();
            pod.budget.set(Some(0));
        }
    }));
    push(&pod, d.path()).expect_err("cut");
    *pod.hook.borrow_mut() = None;
    pod.budget.set(None);
    assert_eq!(
        pod.manifest().expect("m").revision,
        1,
        "the manifest was written"
    );
    assert!(state(d.path()).relied.contains_key(&sha(b"shared")));
    let report = push(&pod, d.path()).expect("next run");
    assert_eq!(report.repaired, [sha(b"shared")]);
    assert!(state(d.path()).relied.is_empty());
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"shared")));
}

#[test]
fn a_refusal_after_a_restore_says_how_to_recover() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"1");
    push(&pod, d.path()).expect("r1");
    write(d.path(), "a.md", b"2");
    push(&pod, d.path()).expect("r2");
    // The pod is restored from an older backup: revision 1 again.
    let old = Manifest::new("main", 1, vec![]);
    pod.put_as_other_device(&old);
    let err = pull(&pod, d.path()).expect_err("older");
    let text = err.to_string();
    assert!(text.contains(".stratum-vault"), "{text}");
    assert!(text.contains("restored"), "{text}");
    // Following the advice: the differences come back as conflicts.
    fs::remove_dir_all(d.path().join(".stratum-vault")).expect("rm state");
    write(d.path(), "kept.md", b"mine");
    pod.put_as_other_device(&Manifest::new(
        "main",
        1,
        vec![Entry {
            path: "kept.md".to_owned(),
            pod: sha(b"theirs"),
            size: 6,
            sha256: sha(b"theirs"),
        }],
    ));
    pod.store
        .borrow_mut()
        .blobs
        .insert(sha(b"theirs"), b"theirs".to_vec());
    let report = pull(&pod, d.path()).expect("afresh");
    assert_eq!(report.conflicts.len(), 1, "{report:?}");
    assert_eq!(read(d.path(), "kept.md"), b"theirs");
}

#[test]
fn repair_finds_the_bytes_under_another_name_in_the_folder() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "old name.md", b"the bytes");
    push(&pod, d.path()).expect("r1");
    // The note was renamed here and not yet pushed; the pod loses the blob.
    fs::rename(d.path().join("old name.md"), d.path().join("new name.md")).expect("mv");
    pod.store.borrow_mut().blobs.clear();
    let report = repair(&pod, d.path()).expect("repair");
    assert_eq!(report.repaired, [sha(b"the bytes")]);
    assert_eq!(report.unrepaired, Vec::<String>::new());
}

// ------------------------------------------ review fixes (rows VS29 on)

/// Puts a manifest naming `blobs` in the pod as another device would, at
/// `revision`.
fn other_device_names(pod: &MemPod, revision: u64, blobs: &[(&str, &[u8])]) {
    let files = blobs
        .iter()
        .map(|(path, bytes)| Entry {
            path: (*path).to_owned(),
            pod: sha(bytes),
            size: len_u64(bytes.len()),
            sha256: sha(bytes),
        })
        .collect();
    pod.put_as_other_device(&Manifest::new("main", revision, files));
}

/// VS29: a folder replaced by a link hides its files; nothing under it is
/// removed from the manifest, the blobs or a second device.
#[test]
fn vs29_a_folder_replaced_by_a_link_deletes_nothing_anywhere() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    let outside = dir();
    write(a.path(), "Attachments/x.png", b"picture");
    write(a.path(), "Attachments/deep/y.png", b"deeper");
    write(a.path(), "note.md", b"note");
    push(&pod, a.path()).expect("r1");
    pull(&pod, b.path()).expect("B pulls r1");
    // The folder becomes a link; the note is edited so a revision is due.
    fs::remove_dir_all(a.path().join("Attachments")).expect("rm");
    symlink(outside.path(), a.path().join("Attachments")).expect("link");
    write(a.path(), "note.md", b"note edited");
    pod.clear_log();
    let report = push(&pod, a.path()).expect("r2");
    assert!(report.needs_attention());
    assert!(report.skipped.iter().any(|s| s.path == "Attachments"));
    let paths: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(
        paths,
        ["Attachments/deep/y.png", "Attachments/x.png", "note.md"],
        "the manifest keeps every file under the folder"
    );
    let log = pod.store.borrow().log.clone();
    assert!(
        !log.contains(&Op::DeleteBlob(sha(b"picture"))),
        "no blob under the folder is deleted: {log:?}"
    );
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"picture")));
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"deeper")));
    assert!(state(a.path()).files.contains_key("Attachments/x.png"));
    // The second device keeps its copies.
    let report = pull(&pod, b.path()).expect("B pulls r2");
    assert!(report.deleted_locally.is_empty(), "{report:?}");
    assert_eq!(read(b.path(), "Attachments/x.png"), b"picture");
    assert_eq!(read(b.path(), "Attachments/deep/y.png"), b"deeper");
    assert_eq!(read(b.path(), "note.md"), b"note edited");
}

/// VS29: the same for a folder the scan cannot read (the listing failure is
/// injected, so the test means the same to root as to anyone).
#[test]
fn vs29_an_unreadable_folder_deletes_nothing_anywhere() {
    let (pod, a) = (MemPod::default(), dir());
    write(a.path(), "Attachments/x.png", b"picture");
    write(a.path(), "note.md", b"note");
    push(&pod, a.path()).expect("r1");
    write(a.path(), "note.md", b"note edited");
    super::scan::FAIL_LISTING
        .with(|failing| failing.borrow_mut().push(a.path().join("Attachments")));
    let result = push(&pod, a.path());
    super::scan::FAIL_LISTING.with(|failing| failing.borrow_mut().clear());
    let report = result.expect("a folder that cannot be read does not stop the push");
    assert!(report.skipped.iter().any(|s| s.path == "Attachments"));
    let manifest = pod.manifest().expect("m");
    assert!(manifest.files.iter().any(|e| e.path == "Attachments/x.png"));
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"picture")));
}

/// VS22: a manifest write answered with an error after it was applied is
/// settled by reading the manifest back, not sent again.
#[test]
fn vs22b_a_write_that_landed_before_the_error_is_found_by_reading_back() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"v1");
    push(&pod, d.path()).expect("r1");
    write(d.path(), "a.md", b"v2");
    pod.fault.set(Some(Fault::AppliedThenError));
    pod.clear_log();
    let report = push(&pod, d.path()).expect("the push is settled by the read-back");
    assert_eq!(report.revision, 2);
    assert!(
        report.notes.iter().any(|n| n.contains("it is published")),
        "{:?}",
        report.notes
    );
    let puts = pod
        .store
        .borrow()
        .log
        .iter()
        .filter(|op| matches!(op, Op::PutManifest(_)))
        .count();
    assert_eq!(puts, 1, "the write is not sent again");
    assert_eq!(state(d.path()).revision, 2);
    assert!(!pod.store.borrow().blobs.contains_key(&sha(b"v1")));
    assert_eq!(report.deleted_blobs, 1);
}

/// VS22: when the read-back fails too, the lists stay in the state and the
/// next run deletes the superseded blobs and checks the relied ones.
#[test]
fn vs22c_an_unknown_outcome_keeps_the_deletes_and_checks_for_the_next_run() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"v1");
    push(&pod, d.path()).expect("r1");
    // A blob an earlier unfinished push left in the pod: the next push relies on it.
    pod.readd_blob(&sha(b"shared"), b"shared");
    write(d.path(), "a.md", b"v2");
    write(d.path(), "c.md", b"shared");
    pod.fault.set(Some(Fault::AppliedThenError));
    let after_put = std::rc::Rc::new(Cell::new(false));
    let flag = std::rc::Rc::clone(&after_put);
    *pod.hook.borrow_mut() = Some(Box::new(move |pod, op| match op {
        Op::PutManifest(_) => flag.set(true),
        Op::GetManifest if flag.get() => pod.budget.set(Some(0)),
        _ => {}
    }));
    let err = push(&pod, d.path()).expect_err("outcome unknown");
    assert!(err.to_string().contains("cut"), "{err}");
    *pod.hook.borrow_mut() = None;
    pod.budget.set(None);
    assert_eq!(pod.manifest().expect("m").revision, 2, "it did land");
    let kept = state(d.path());
    assert_eq!(kept.revision, 1, "the state does not claim it");
    assert!(kept.pending_deletes.contains(&sha(b"v1")), "{kept:?}");
    assert!(kept.relied.contains_key(&sha(b"shared")), "{kept:?}");
    pod.clear_log();
    let report = sync(&pod, d.path()).expect("the next run");
    let log = pod.store.borrow().log.clone();
    assert!(log.contains(&Op::DeleteBlob(sha(b"v1"))), "{log:?}");
    assert!(log.contains(&Op::HasBlob(sha(b"shared"))), "{log:?}");
    assert_eq!(report.deleted_blobs, 1);
    assert!(!pod.store.borrow().blobs.contains_key(&sha(b"v1")));
    assert!(state(d.path()).pending_deletes.is_empty());
    assert!(state(d.path()).relied.is_empty());
    assert_eq!(state(d.path()).revision, 2);
}

/// VS22: an error before the pod saw the write, with another device's
/// manifest in place, is a precondition failure; with nothing in place it
/// is just the error, and a later push works.
#[test]
fn vs22d_the_read_back_tells_another_device_from_a_write_that_never_arrived() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "a.md", b"v1");
    push(&pod, a.path()).expect("r1");
    pull(&pod, b.path()).expect("B pulls r1");
    // The write never arrives, and nothing else changed.
    write(a.path(), "a.md", b"v2");
    pod.fault.set(Some(Fault::ErrorBeforeApply));
    let err = push(&pod, a.path()).expect_err("the write did not arrive");
    assert!(err.to_string().contains("cut"), "{err}");
    assert_eq!(pod.manifest().expect("m").revision, 1);
    push(&pod, a.path()).expect("a later push works");
    assert_eq!(pod.manifest().expect("m").revision, 2);
}

/// VS22: another device pushes between this push's read and its write, and
/// the write is then lost to an error: the read-back finds a different
/// manifest, which is a precondition failure (exit 31), not the bare error.
/// The early check does not catch it: A's view of the pod was current.
#[test]
fn vs22d_another_devices_manifest_found_by_the_read_back_is_exit_31() {
    let (pod, a) = (MemPod::default(), dir());
    write(a.path(), "a.md", b"v1");
    push(&pod, a.path()).expect("r1");
    write(a.path(), "a.md", b"v2");
    // As A's manifest write arrives, another device's push has just landed.
    *pod.before_put.borrow_mut() = Some(Box::new(|pod| {
        pod.readd_blob(&sha(b"theirs"), b"theirs");
        other_device_names(pod, 2, &[("b.md", b"theirs")]);
    }));
    pod.fault.set(Some(Fault::ErrorBeforeApply));
    let err = push(&pod, a.path()).expect_err("behind");
    assert_eq!(err.exit_code(), crate::exit::PRECONDITION_FAILED, "{err}");
    assert!(
        err.to_string().contains("different manifest"),
        "the read-back branch spoke: {err}"
    );
    // Nothing of A's was claimed, and the other device's manifest stands.
    assert_eq!(state(a.path()).revision, 1);
    assert_eq!(pod.manifest().expect("m").files[0].path, "b.md");
}

/// A manifest write answered with no entity tag is read back for it.
#[test]
fn vs22e_a_write_answered_without_a_tag_is_read_back() {
    let (pod, d) = (MemPod::default(), dir());
    pod.omit_put_etag.set(true);
    write(d.path(), "a.md", b"v1");
    let report = push(&pod, d.path()).expect("push");
    assert_eq!(report.revision, 1);
    let kept = state(d.path());
    assert_eq!(kept.manifest_etag.as_deref(), Some("\"m1\""));
    write(d.path(), "a.md", b"v2");
    assert_eq!(push(&pod, d.path()).expect("second").revision, 2);
}

/// VS24: the manifest is read again before every delete; a blob another
/// device names meanwhile is not deleted, even with the shared empty file.
#[test]
fn vs24b_the_manifest_is_read_again_before_each_delete() {
    let (pod, a) = (MemPod::default(), dir());
    write(a.path(), "a.md", b"v1 of a");
    write(a.path(), "b.md", b"");
    write(a.path(), "c.md", b"v1 of c");
    push(&pod, a.path()).expect("r1");
    write(a.path(), "a.md", b"v2 of a");
    write(a.path(), "c.md", b"v2 of c");
    fs::remove_file(a.path().join("b.md")).expect("rm");
    // Cut at the first delete: three superseded blobs are pending.
    *pod.hook.borrow_mut() = Some(Box::new(|pod, op| {
        if matches!(op, Op::DeleteBlob(_)) {
            pod.budget.set(Some(0));
        }
    }));
    push(&pod, a.path()).expect_err("cut at the first delete");
    *pod.hook.borrow_mut() = None;
    pod.budget.set(None);
    let pending = state(a.path()).pending_deletes;
    assert_eq!(pending.len(), 3, "{pending:?}");
    let mut order: Vec<String> = pending.into_iter().collect();
    order.sort();
    // On the run that finishes them, another device pushes a manifest that
    // names the SECOND blob in line, right before it would be deleted.
    let second = order[1].clone();
    let bytes_of = |sha: &String| pod.store.borrow().blobs[sha].clone();
    let second_bytes = bytes_of(&second);
    let reads = std::rc::Rc::new(Cell::new(0u32));
    let count = std::rc::Rc::clone(&reads);
    let name = second_bytes;
    *pod.hook.borrow_mut() = Some(Box::new(move |pod, op| {
        if *op == Op::HeadManifest {
            count.set(count.get() + 1);
            // One HEAD comes before each delete; the second blob's is
            // answered with a manifest that names it.
            if count.get() == 2 {
                other_device_names(pod, 3, &[("again.md", &name)]);
            }
        }
    }));
    pod.clear_log();
    let err = push(&pod, a.path()).expect_err("A is behind by then");
    assert_eq!(err.exit_code(), crate::exit::PRECONDITION_FAILED, "{err}");
    let deleted: Vec<String> = pod
        .store
        .borrow()
        .log
        .iter()
        .filter_map(|op| match op {
            Op::DeleteBlob(sha) => Some(sha.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        deleted,
        [order[0].clone(), order[2].clone()],
        "the second, named by the manifest that appeared, was kept back"
    );
    assert!(pod.store.borrow().blobs.contains_key(&second));
    assert!(
        !state(a.path()).pending_deletes.contains(&second),
        "a blob the manifest names is dropped from the list"
    );
}

/// VS24: a blob put back between a delete's HEAD and its conditional DELETE
/// is left alone.
#[test]
fn vs24c_a_blob_put_back_after_the_head_is_not_deleted() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"v1");
    push(&pod, d.path()).expect("r1");
    write(d.path(), "a.md", b"v2");
    *pod.after_head.borrow_mut() = Some(Box::new(|pod, sha| {
        pod.readd_blob(sha, b"v1");
    }));
    push(&pod, d.path()).expect("r2");
    assert!(
        pod.store.borrow().blobs.contains_key(&sha(b"v1")),
        "the conditional delete saw a new tag and did nothing"
    );
}

/// VS31: a second command that changes things is refused while one runs;
/// `status` is not.
#[test]
fn vs31_a_second_mutating_command_is_refused_and_status_is_not() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"v1");
    push(&pod, d.path()).expect("r1");
    let held = engine(&pod, d.path())
        .lock()
        .expect("the first command's lock");
    let err = engine(&pod, d.path()).lock().expect_err("the second");
    assert_eq!(err.exit_code(), crate::exit::VAULT_BUSY, "{err}");
    assert!(
        err.to_string().contains("another vault command is running"),
        "{err}"
    );
    status(&pod, d.path()).expect("status takes no lock");
    drop(held);
    drop(engine(&pod, d.path()).lock().expect("free again"));
}

/// VS32: a device that does not sync `.obsidian/` ignores those entries on
/// a pull and carries them forward on a push, and a device that does sync
/// it keeps its copies.
#[test]
fn vs32_devices_that_disagree_about_obsidian_do_not_refuse_each_other() {
    let (pod, s, l) = (MemPod::default(), dir(), dir());
    write(s.path(), ".obsidian/app.json", b"{\"theme\":1}");
    write(s.path(), "n.md", b"note");
    let mut report = Report::default();
    engine_with(&pod, s.path(), Config::Synced)
        .push(&mut report)
        .expect("S pushes r1 with the editor folder");
    // The device that does not sync it pulls: no error, no `.obsidian`.
    let report = pull(&pod, l.path()).expect("L pulls");
    assert!(!report.needs_attention(), "{report:?}");
    assert!(!exists(l.path(), ".obsidian"));
    assert_eq!(read(l.path(), "n.md"), b"note");
    assert!(state(l.path())
        .files
        .keys()
        .all(|p| !p.starts_with(".obsidian")));
    // It edits and pushes: the entry is carried forward unchanged.
    write(l.path(), "n.md", b"note edited");
    let report = push(&pod, l.path()).expect("L pushes r2");
    assert!(!report.needs_attention(), "{report:?}");
    let manifest = pod.manifest().expect("m");
    let kept: Vec<_> = manifest
        .files
        .iter()
        .map(|e| (e.path.as_str(), e.sha256.clone()))
        .collect();
    assert_eq!(
        kept,
        [
            (".obsidian/app.json", sha(b"{\"theme\":1}")),
            ("n.md", sha(b"note edited"))
        ]
    );
    assert!(state(l.path())
        .files
        .keys()
        .all(|p| !p.starts_with(".obsidian")));
    // The device that syncs it pulls: its copy is intact, the note arrives.
    let mut report = Report::default();
    engine_with(&pod, s.path(), Config::Synced)
        .pull(&mut report)
        .expect("S pulls r2");
    assert!(report.deleted_locally.is_empty(), "{report:?}");
    assert_eq!(read(s.path(), ".obsidian/app.json"), b"{\"theme\":1}");
    assert_eq!(read(s.path(), "n.md"), b"note edited");
    // A later change to the editor folder is ignored by L, and L's `status`
    // and `repair` say nothing about it.
    write(s.path(), ".obsidian/app.json", b"{\"theme\":2}");
    let mut report = Report::default();
    engine_with(&pod, s.path(), Config::Synced)
        .push(&mut report)
        .expect("S pushes r3");
    let report = pull(&pod, l.path()).expect("L pulls r3");
    assert!(
        !report.needs_attention() && report.pulled.is_empty(),
        "{report:?}"
    );
    let report = status(&pod, l.path()).expect("status");
    assert!(report.up_to_date, "{report:?}");
    assert!(!repair(&pod, l.path()).expect("repair").needs_attention());
    // Never-synced folders and the state folder are still refused.
    let mut bad = pod.manifest().expect("m");
    bad.revision += 1;
    bad.files.push(Entry {
        path: ".git/config".to_owned(),
        pod: sha(b"x"),
        size: 1,
        sha256: sha(b"x"),
    });
    pod.put_as_other_device(&bad);
    assert!(pull(&pod, l.path()).is_err());
}

/// VS34: `status` lists a held path with its reason, and a hold ends when
/// the pod's copy is back to what was synced, so the local edit is pushed.
#[test]
fn vs34_status_lists_held_paths_and_a_returned_pod_copy_releases_the_hold() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    let elsewhere = dir();
    write(a.path(), "a.md", b"v1");
    push(&pod, a.path()).expect("r1");
    pull(&pod, b.path()).expect("B pulls r1");
    // A changes the note; on B a link sits at its name, so the pull holds it.
    write(a.path(), "a.md", b"v2");
    push(&pod, a.path()).expect("r2");
    fs::remove_file(b.path().join("a.md")).expect("rm");
    symlink(elsewhere.path(), b.path().join("a.md")).expect("link");
    let report = pull(&pod, b.path()).expect("B pulls r2");
    assert_eq!(report.held.len(), 1, "{report:?}");
    assert!(state(b.path()).held.contains_key("a.md"));
    // `status` names it, once, with the reason.
    let seen = status(&pod, b.path()).expect("status");
    assert_eq!(seen.held.len(), 1, "{seen:?}");
    assert_eq!(seen.held[0].0, "a.md");
    assert!(seen.held[0].1.contains("cannot be synced"), "{seen:?}");
    // A puts the old bytes back: the pod's copy is what B last synced.
    write(a.path(), "a.md", b"v1");
    push(&pod, a.path()).expect("r3");
    let seen = status(&pod, b.path()).expect("status");
    assert!(seen.held.is_empty(), "the hold is moot: {seen:?}");
    // B puts a real file back with an edit: pull releases, push sends it.
    fs::remove_file(b.path().join("a.md")).expect("rm link");
    write(b.path(), "a.md", b"b's edit");
    let report = sync(&pod, b.path()).expect("B syncs");
    assert!(report.pushed.contains(&"a.md".to_owned()), "{report:?}");
    assert!(state(b.path()).held.is_empty());
    let entry = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .find(|e| e.path == "a.md")
        .expect("a.md");
    assert_eq!(entry.sha256, sha(b"b's edit"));
}

/// VS34: a path held for a reason a plan does not repeat (a file that changed
/// while the sync ran) is still listed by `status`, with that reason.
#[test]
fn vs34b_status_lists_a_held_path_the_plan_does_not_name() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "a.md", b"v1");
    push(&pod, a.path()).expect("r1");
    pull(&pod, b.path()).expect("B pulls r1");
    write(a.path(), "a.md", b"v2");
    push(&pod, a.path()).expect("r2");
    let mut held = state(b.path());
    held.held.insert(
        "a.md".to_owned(),
        "it changed while the sync ran".to_owned(),
    );
    held.save(b.path()).expect("save");
    let seen = status(&pod, b.path()).expect("status");
    assert_eq!(
        seen.held,
        [(
            "a.md".to_owned(),
            "it changed while the sync ran".to_owned()
        )],
        "{seen:?}"
    );
    // The next pull applies the pod's change (the folder still has the
    // synced bytes) and ends the hold.
    pull(&pod, b.path()).expect("B pulls r2");
    assert_eq!(read(b.path(), "a.md"), b"v2");
    assert!(state(b.path()).held.is_empty());
}

/// VS35: a push where no upload succeeds says so and names the revision
/// that is still current.
#[test]
fn vs35_a_push_with_every_upload_dropped_reports_the_unchanged_revision() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "a.md", b"v1");
    push(&pod, d.path()).expect("r1");
    write(d.path(), "new.md", b"new bytes");
    pod.max_body.set(Some(0));
    let report = push(&pod, d.path()).expect("the push ends");
    assert_eq!(report.revision, 1, "{report:?}");
    assert!(!report.up_to_date);
    assert!(report.needs_attention(), "exit 69: {report:?}");
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.contains("nothing was published")),
        "{report:?}"
    );
    assert!(report.skipped.iter().any(|s| s.path == "new.md"));
    assert_eq!(pod.manifest().expect("m").revision, 1);
}

/// VS17: a reset connection while sending a body over the default node
/// limit is worded as probably over the limit, with the size; a small file
/// gets the plain error.
#[test]
fn vs17_a_reset_while_sending_an_over_limit_blob_names_the_limit_and_size() {
    let (pod, d) = (MemPod::default(), dir());
    let big = vec![1u8; 17 * 1024 * 1024];
    write(d.path(), "big.bin", &big);
    write(d.path(), "small.md", b"small");
    pod.reset_over.set(Some(1000));
    let report = push(&pod, d.path()).expect("push");
    let by_path: BTreeMap<_, _> = report
        .skipped
        .iter()
        .map(|s| (s.path.as_str(), s.reason.as_str()))
        .collect();
    let reason = by_path["big.bin"];
    assert!(
        reason.contains("probably over the node's limit"),
        "{reason}"
    );
    assert!(reason.contains(&big.len().to_string()), "{reason}");
    assert!(reason.contains("limits.max_pod_body_bytes"), "{reason}");
    // The small file is under 1000 bytes here, so it went through.
    assert!(!by_path.contains_key("small.md"));
    write(d.path(), "medium.md", &vec![2u8; 5000]);
    let report = push(&pod, d.path()).expect("push");
    let reason = report
        .skipped
        .iter()
        .find(|s| s.path == "medium.md")
        .map(|s| s.reason.clone())
        .expect("medium is skipped");
    assert!(!reason.contains("probably"), "{reason}");
}

// -------------------------------- second review (B1, C1, S1 to S7)

/// B1: the editor folder follows the folder's own setting, made when it was
/// first synced, in every command: a later run without the flag still syncs
/// it (edits, deletions, repair), and a push keeps its bases.
#[test]
fn b1_the_editor_folder_follows_the_state_not_the_flag() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), ".obsidian/app.json", b"{\"v\":1}");
    write(d.path(), ".obsidian/extra.json", b"{\"x\":1}");
    write(d.path(), "n.md", b"note");
    let mut first = Report::default();
    engine_with(&pod, d.path(), Config::Synced)
        .push(&mut first)
        .expect("r1 with the flag");
    // From here on, no flag.
    write(d.path(), "n.md", b"note edited");
    push(&pod, d.path()).expect("r2");
    assert!(
        state(d.path()).files.contains_key(".obsidian/app.json"),
        "a push keeps the bases of the editor folder: {:?}",
        state(d.path()).files.keys().collect::<Vec<_>>()
    );
    // An edit and a deletion in the folder, with no flag.
    write(d.path(), ".obsidian/app.json", b"{\"v\":2}");
    fs::remove_file(d.path().join(".obsidian/extra.json")).expect("rm");
    let report = sync(&pod, d.path()).expect("r3");
    assert!(report.conflicts.is_empty(), "{report:?}");
    assert!(!report.needs_attention(), "{report:?}");
    let kept: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .iter()
        .map(|e| (e.path.clone(), e.sha256.clone()))
        .collect();
    assert_eq!(
        kept,
        [
            (".obsidian/app.json".to_owned(), sha(b"{\"v\":2}")),
            ("n.md".to_owned(), sha(b"note edited")),
        ],
        "the edit went and the deletion propagated"
    );
    assert!(tree_with_config(d.path())
        .keys()
        .all(|p| !p.contains("conflict")));
    // `repair` covers the editor folder's blobs too.
    pod.store.borrow_mut().blobs.remove(&sha(b"{\"v\":2}"));
    let report = repair(&pod, d.path()).expect("repair");
    assert_eq!(report.repaired, [sha(b"{\"v\":2}")], "{report:?}");
}

/// Every file of the folder, the editor folder included.
fn tree_with_config(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    super::scan::scan(dir, Config::Synced)
        .expect("scan")
        .files
        .keys()
        .map(|p| (p.clone(), read(dir, p)))
        .collect()
}

/// Whether `dir` is on a case-sensitive file system. When it is not (macOS
/// by default), says so on standard error, so a skipped test is visible in
/// the log instead of passing silently. `test` names the caller.
fn case_sensitive_or_skip(dir: &Path, test: &str) -> bool {
    if dir_is_case_sensitive(dir) {
        return true;
    }
    let _ = std::io::Write::write_all(
        &mut std::io::stderr(),
        format!("SKIPPED {test}: this file system ignores case, which the test needs\n").as_bytes(),
    );
    false
}

fn dir_is_case_sensitive(dir: &Path) -> bool {
    let probe = dir.join(".stratum-case-probe-a");
    let upper = dir.join(".stratum-case-probe-A");
    let _ = fs::write(&probe, b"");
    let sensitive = !upper.exists();
    let _ = fs::remove_file(&probe);
    sensitive
}

/// C1 (a): a file beside a folder that differs only by case, on a
/// case-sensitive disk, is reported and left out; the manifest still parses
/// and a second device can pull the vault.
#[test]
fn c1_a_file_beside_a_folder_of_the_same_name_is_not_published() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    if !case_sensitive_or_skip(
        a.path(),
        "c1_a_file_beside_a_folder_of_the_same_name_is_not_published",
    ) {
        return;
    }
    write(a.path(), "A/x.md", b"inside");
    write(a.path(), "a", b"a file");
    write(a.path(), "other.md", b"other");
    let report = push(&pod, a.path()).expect("push");
    assert!(report.needs_attention(), "{report:?}");
    assert!(
        report
            .skipped
            .iter()
            .any(|s| s.path == "a" && s.reason.contains("folder")),
        "{report:?}"
    );
    let paths: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(paths, ["A/x.md", "other.md"]);
    pull(&pod, b.path()).expect("a second device can still pull");
    assert_eq!(read(b.path(), "A/x.md"), b"inside");
}

/// C1 (b): a second device creates a name that differs only by case from one
/// already in the pod; its push leaves the new name out instead of
/// publishing a manifest every device then refuses.
#[test]
fn c1_a_name_that_differs_only_by_case_from_the_pods_is_not_published() {
    let (pod, a, b, c) = (MemPod::default(), dir(), dir(), dir());
    write(a.path(), "note.md", b"first");
    push(&pod, a.path()).expect("A pushes r1");
    // B, offline, made `Note.md`; then it syncs.
    write(b.path(), "Note.md", b"second");
    let report = sync(&pod, b.path()).expect("B syncs");
    assert!(report.needs_attention(), "{report:?}");
    assert!(
        report
            .skipped
            .iter()
            .any(|s| s.path == "Note.md" && s.reason.contains("only by case")),
        "{report:?}"
    );
    let paths: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(paths, ["note.md"]);
    // Nobody is wedged: a third device pulls, and A pushes again.
    pull(&pod, c.path()).expect("C pulls");
    write(a.path(), "note.md", b"first edited");
    push(&pod, a.path()).expect("A pushes r2");
    // B keeps its file, and every later sync keeps reporting it.
    assert_eq!(read(b.path(), "Note.md"), b"second");
}

/// A push whose only changes all clash says so, and names the revision that
/// is still current (exit 69, nothing published).
#[test]
fn c1_a_push_of_only_clashing_names_publishes_nothing() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    if !case_sensitive_or_skip(
        b.path(),
        "c1_a_push_of_only_clashing_names_publishes_nothing",
    ) {
        return;
    }
    write(a.path(), "note.md", b"first");
    push(&pod, a.path()).expect("r1");
    pull(&pod, b.path()).expect("B pulls");
    write(b.path(), "NOTE.md", b"second");
    pod.clear_log();
    let report = push(&pod, b.path()).expect("the push ends");
    assert!(report.needs_attention() && !report.up_to_date, "{report:?}");
    assert_eq!(report.revision, 1);
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.contains("nothing was published")),
        "{report:?}"
    );
    assert!(pod.writes().is_empty(), "{:?}", pod.writes());
}

/// S1: the manifest's body is read once for the list; each delete then
/// compares only its tag (a HEAD), after the blob's own HEAD, and the body is
/// read again only when the tag has changed.
#[test]
fn s1_a_delete_compares_the_manifest_tag_and_does_not_read_the_body() {
    let (pod, a) = (MemPod::default(), dir());
    for (name, bytes) in [("a.md", "a1"), ("b.md", "b1"), ("c.md", "c1")] {
        write(a.path(), name, bytes.as_bytes());
    }
    push(&pod, a.path()).expect("r1");
    for (name, bytes) in [("a.md", "a2"), ("b.md", "b2"), ("c.md", "c2")] {
        write(a.path(), name, bytes.as_bytes());
    }
    // The first delete is cut, so the next run does all three.
    *pod.hook.borrow_mut() = Some(Box::new(|pod, op| {
        if matches!(op, Op::DeleteBlob(_)) {
            pod.budget.set(Some(0));
        }
    }));
    push(&pod, a.path()).expect_err("cut");
    *pod.hook.borrow_mut() = None;
    pod.budget.set(None);
    pod.clear_log();
    let report = push(&pod, a.path()).expect("the run that finishes the deletes");
    assert_eq!(report.deleted_blobs, 3, "{report:?}");
    let log = pod.store.borrow().log.clone();
    let gets = log.iter().filter(|op| **op == Op::GetManifest).count();
    let heads = log.iter().filter(|op| **op == Op::HeadManifest).count();
    assert_eq!(heads, 3, "one tag check per delete: {log:?}");
    assert!(
        gets <= 3,
        "the body is read for the pull and the list only: {log:?}"
    );
    // Each manifest HEAD follows the blob's HEAD and precedes the next.
    let sequence: Vec<&Op> = log
        .iter()
        .filter(|op| matches!(op, Op::DeleteBlob(_) | Op::HeadManifest))
        .collect();
    for pair in sequence.chunks(2) {
        assert!(
            matches!(pair, [Op::DeleteBlob(_), Op::HeadManifest]),
            "{sequence:?}"
        );
    }
}

/// S1: a manifest that changes while the blob's own HEAD is being answered
/// is seen: the check comes after that HEAD, just before the DELETE.
#[test]
fn s1_a_manifest_that_changes_during_the_blobs_head_spares_the_blob() {
    let (pod, a) = (MemPod::default(), dir());
    write(a.path(), "a.md", b"v1");
    push(&pod, a.path()).expect("r1");
    write(a.path(), "a.md", b"v2");
    // The delete is cut once, so it is the next run's.
    *pod.hook.borrow_mut() = Some(Box::new(|pod, op| {
        if matches!(op, Op::DeleteBlob(_)) {
            pod.budget.set(Some(0));
        }
    }));
    push(&pod, a.path()).expect_err("cut");
    *pod.hook.borrow_mut() = None;
    pod.budget.set(None);
    assert!(state(a.path()).pending_deletes.contains(&sha(b"v1")));
    // Another device names the blob just as its HEAD is answered.
    *pod.hook.borrow_mut() = Some(Box::new(|pod, op| {
        if matches!(op, Op::DeleteBlob(_)) {
            other_device_names(pod, 3, &[("again.md", b"v1")]);
        }
    }));
    let _ = push(&pod, a.path());
    *pod.hook.borrow_mut() = None;
    assert!(
        pod.store.borrow().blobs.contains_key(&sha(b"v1")),
        "the blob a new manifest names is not deleted"
    );
}

/// S4: a pull flushes the folders it wrote into, and each one above them,
/// BEFORE the state that says they were written.
#[test]
fn s4_a_pull_flushes_the_folders_before_it_saves_the_state() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "deep/er/x.md", b"x");
    write(a.path(), "top.md", b"top");
    push(&pod, a.path()).expect("r1");
    super::state::FLUSHED.with(|seen| seen.borrow_mut().clear());
    pull(&pod, b.path()).expect("B pulls");
    let seen = super::state::FLUSHED.with(|seen| seen.borrow().clone());
    let at = |dir: &Path| seen.iter().position(|p| p == dir);
    let state_dir = b.path().join(".stratum-vault");
    let nested = at(&b.path().join("deep/er")).expect("the deepest folder is flushed");
    let parent = at(&b.path().join("deep")).expect("and its parent");
    let root = at(b.path()).expect("and the root");
    let saved = seen
        .iter()
        .rposition(|p| *p == state_dir)
        .expect("the state's folder is flushed after its rename");
    assert!(
        nested < saved && parent < saved && root < saved,
        "folders first, state last: {seen:?}"
    );
}

/// S6: a pod that answers the manifest with no entity tag is refused by a
/// pull, and a push whose write landed but whose read-back has no tag does not
/// claim a revision it cannot condition on.
#[test]
fn s6_a_manifest_without_an_entity_tag_is_not_trusted() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "a.md", b"v1");
    push(&pod, a.path()).expect("r1");
    pod.omit_get_etag.set(true);
    let err = pull(&pod, b.path()).expect_err("no tag");
    assert_eq!(err.exit_code(), crate::exit::PROTOCOL, "{err}");
    assert!(!exists(b.path(), "a.md"), "nothing was applied");
    // The push whose own answer and read-back both carry no tag.
    let (pod2, c) = (MemPod::default(), dir());
    pod2.omit_put_etag.set(true);
    pod2.omit_get_etag.set(true);
    write(c.path(), "c.md", b"c1");
    let err = push(&pod2, c.path()).expect_err("no tag anywhere");
    assert_eq!(err.exit_code(), crate::exit::PROTOCOL, "{err}");
    assert_eq!(pod2.manifest().expect("m").revision, 1, "it did land");
    assert_eq!(state(c.path()).revision, 0, "the state does not claim it");
    // With tags back, a sync settles it.
    pod2.omit_put_etag.set(false);
    pod2.omit_get_etag.set(false);
    sync(&pod2, c.path()).expect("settled");
    assert_eq!(state(c.path()).revision, 1);
}

/// S7: a file the pod deleted while its folder could not be pulled into is
/// not sent back by a later push, and the next pull deletes it here.
#[test]
fn s7_a_file_deleted_in_the_pod_is_not_resurrected_by_a_returning_folder() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    let away = dir();
    write(a.path(), "Dir/x.md", b"x");
    write(a.path(), "keep.md", b"keep");
    push(&pod, a.path()).expect("r1");
    pull(&pod, b.path()).expect("B pulls r1");
    // A deletes the file.
    fs::remove_file(a.path().join("Dir/x.md")).expect("rm");
    push(&pod, a.path()).expect("r2");
    // On B the folder is a link while B pulls, then comes back as it was.
    fs::remove_dir_all(b.path().join("Dir")).expect("rm dir");
    symlink(away.path(), b.path().join("Dir")).expect("link");
    pull(&pod, b.path()).expect("B pulls r2");
    fs::remove_file(b.path().join("Dir")).expect("rm link");
    write(b.path(), "Dir/x.md", b"x");
    write(b.path(), "keep.md", b"keep edited");
    push(&pod, b.path()).expect("B pushes r3");
    let paths: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(paths, ["keep.md"], "the deleted file is not sent back");
    assert!(state(b.path()).files.contains_key("Dir/x.md"));
    pull(&pod, b.path()).expect("B pulls r3");
    assert!(
        !exists(b.path(), "Dir/x.md"),
        "the pod's deletion is applied"
    );
}

/// S7: a command that has published nothing says "holds no revision yet".
#[test]
fn s7_the_closing_line_names_a_vault_that_holds_no_revision() {
    let (pod, d) = (MemPod::default(), dir());
    write(d.path(), "new.md", b"new bytes");
    pod.max_body.set(Some(0));
    let report = push(&pod, d.path()).expect("the push ends");
    assert_eq!(report.revision, 0);
    assert_eq!(
        super::closing_line("main", &report),
        "vault main holds no revision yet"
    );
    let report = Report {
        revision: 4,
        up_to_date: true,
        ..Report::default()
    };
    assert_eq!(
        super::closing_line("main", &report),
        "vault main is up to date (revision 4)"
    );
}

// ------------------------------------------------ third review

/// Renaming a file to a name that clashes with the pod's must not lose the
/// file: the pod keeps its old name, its blob is not queued for deletion, and
/// the local file is reported.
#[test]
fn t1_a_rename_to_a_clashing_name_does_not_lose_the_file() {
    let (pod, a) = (MemPod::default(), dir());
    if !case_sensitive_or_skip(
        a.path(),
        "t1_a_rename_to_a_clashing_name_does_not_lose_the_file",
    ) {
        return;
    }
    write(a.path(), "note.md", b"note");
    write(a.path(), "x.md", b"precious");
    push(&pod, a.path()).expect("r1");
    fs::rename(a.path().join("x.md"), a.path().join("Note.md")).expect("rename");
    pod.clear_log();
    let report = push(&pod, a.path()).expect("the push ends");
    assert!(report.needs_attention(), "{report:?}");
    assert!(
        report.skipped.iter().any(|s| s.path == "Note.md"),
        "{report:?}"
    );
    let paths: Vec<_> = pod
        .manifest()
        .expect("m")
        .files
        .into_iter()
        .map(|e| e.path)
        .collect();
    assert_eq!(paths, ["note.md", "x.md"], "the pod keeps x.md");
    assert!(
        pod.writes().is_empty(),
        "nothing is written: {:?}",
        pod.writes()
    );
    assert!(!state(a.path()).pending_deletes.contains(&sha(b"precious")));
    assert!(pod.store.borrow().blobs.contains_key(&sha(b"precious")));
    // A second device does not lose it either.
    let b = dir();
    pull(&pod, b.path()).expect("B pulls");
    assert_eq!(read(b.path(), "x.md"), b"precious");
}

/// A rate-limited delete starts again from its first look, so a manifest
/// that names the blob in the meantime spares it.
#[test]
fn t2_a_rate_limited_delete_looks_again_before_it_is_sent_again() {
    let (pod, a) = (MemPod::default(), dir());
    write(a.path(), "a.md", b"v1");
    push(&pod, a.path()).expect("r1");
    write(a.path(), "a.md", b"v2");
    *pod.hook.borrow_mut() = Some(Box::new(|pod, op| {
        if matches!(op, Op::DeleteBlob(_)) {
            pod.budget.set(Some(0));
        }
    }));
    push(&pod, a.path()).expect_err("cut at the delete");
    *pod.hook.borrow_mut() = None;
    pod.budget.set(None);
    assert!(state(a.path()).pending_deletes.contains(&sha(b"v1")));
    // The first attempt is rate-limited; before the second, another device
    // publishes a manifest that names the blob.
    pod.delete_429.set(1);
    let attempts = std::rc::Rc::new(Cell::new(0u32));
    let count = std::rc::Rc::clone(&attempts);
    *pod.hook.borrow_mut() = Some(Box::new(move |pod, op| {
        if matches!(op, Op::DeleteBlob(_)) {
            count.set(count.get() + 1);
            if count.get() == 2 {
                other_device_names(pod, 3, &[("again.md", b"v1")]);
            }
        }
    }));
    let _ = push(&pod, a.path());
    *pod.hook.borrow_mut() = None;
    assert_eq!(attempts.get(), 2, "the delete was started again");
    assert!(
        pod.store.borrow().blobs.contains_key(&sha(b"v1")),
        "the blob a manifest names was not deleted on the old look"
    );
    // Without the other device, the second attempt deletes it.
    let (pod2, b) = (MemPod::default(), dir());
    write(b.path(), "a.md", b"v1");
    push(&pod2, b.path()).expect("r1");
    write(b.path(), "a.md", b"v2");
    pod2.delete_429.set(2);
    let report = push(&pod2, b.path()).expect("r2");
    assert_eq!(report.deleted_blobs, 1, "{report:?}");
    assert!(!pod2.store.borrow().blobs.contains_key(&sha(b"v1")));
}

/// A flush that fails after a pull has written its files saves nothing (so a
/// crash cannot leave new bases over lost renames), and the next pull does not
/// make a second conflict copy.
#[test]
fn t3_a_failed_flush_does_not_repeat_the_conflict_copy() {
    let (pod, a, b) = (MemPod::default(), dir(), dir());
    write(a.path(), "n.md", b"v1");
    push(&pod, a.path()).expect("r1");
    pull(&pod, b.path()).expect("B pulls r1");
    write(a.path(), "n.md", b"theirs");
    push(&pod, a.path()).expect("r2");
    write(b.path(), "n.md", b"mine");
    super::state::FAIL_FLUSH.with(|failing| failing.borrow_mut().push(b.path().to_path_buf()));
    let err = pull(&pod, b.path()).expect_err("the flush fails");
    super::state::FAIL_FLUSH.with(|failing| failing.borrow_mut().clear());
    assert!(err.to_string().contains("flushing"), "{err}");
    assert_eq!(state(b.path()).revision, 1, "the revision is not claimed");
    assert_eq!(
        state(b.path()).files.get("n.md").map(|f| f.sha256.clone()),
        Some(sha(b"v1")),
        "the bases are not saved either"
    );
    pull(&pod, b.path()).expect("the next pull");
    let copies: Vec<_> = tree(b.path())
        .into_keys()
        .filter(|p| p.contains("conflict"))
        .collect();
    assert_eq!(copies.len(), 1, "one conflict copy, not two: {copies:?}");
    assert_eq!(state(b.path()).revision, 2);
    assert_eq!(read(b.path(), "n.md"), b"theirs");
}
