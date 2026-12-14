//! Unit tests for the vault sync against an in-memory pod that records every
//! request and can be made to fail, or to change under the client's feet.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use super::manifest::{len_u64, Config, Entry, Manifest, MAX_MANIFEST_BYTES};
use super::remote::{vault_root, BlobPut, Fetched, ManifestCondition, Pod, WriteFailure};
use super::scan::sha256_hex;
use super::state::State;
use super::{Engine, Report};
use crate::error::CliError;

/// One request the fake pod saw.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    GetManifest,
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

#[derive(Default)]
struct Store {
    manifest: Option<(Vec<u8>, u64)>,
    blobs: BTreeMap<String, Vec<u8>>,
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
        self.manifest_bytes().map(|b| {
            Manifest::parse(&b, "main", Config::Left).expect("the pod's manifest is valid")
        })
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
                etag: Some(Self::etag(*v)),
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
        Ok(Some(Self::etag(version)))
    }

    fn put_blob(&self, sha256: &str, bytes: &[u8]) -> Result<BlobPut, WriteFailure> {
        if let Err(err) = self.begin(Op::PutBlob(sha256.to_owned())) {
            return Err(err.into());
        }
        if self.max_body.get().is_some_and(|max| bytes.len() > max) {
            return Err(WriteFailure::TooLarge);
        }
        let mut store = self.store.borrow_mut();
        if store.blobs.contains_key(sha256) {
            return Ok(BlobPut::Existed);
        }
        store.blobs.insert(sha256.to_owned(), bytes.to_vec());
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

    fn delete_blob(&self, sha256: &str) -> Result<(), CliError> {
        self.begin(Op::DeleteBlob(sha256.to_owned()))?;
        self.store.borrow_mut().blobs.remove(sha256);
        Ok(())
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
            Op::GetManifest | Op::PutManifest(_) => "manifest.json".to_owned(),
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
        skipped["medium.bin"].contains("limit on a write"),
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
    // Deep, long paths make a large manifest from few files.
    let folder = vec!["d".repeat(240); 12].join("/");
    fs::create_dir_all(d.path().join(&folder)).expect("deep");
    let count = 3_000;
    for i in 0..count {
        fs::write(
            d.path().join(&folder).join(format!("{i:05}.md")),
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
