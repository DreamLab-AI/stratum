//! The three-way comparison: what was last synced (the base), what the
//! folder holds now (local), and what the pod's manifest says (remote).
//!
//! These are pure functions of three maps, so every rule can be tested
//! without a pod or a folder.

use std::collections::{BTreeMap, BTreeSet};

use super::manifest::{check_path, in_editor_config, Config, Entry, Manifest};
use super::scan::{is_covered, Local};
use super::state::Base;

/// What a pull does with one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PullAction {
    /// Folder and pod agree; the base follows the pod's entry (none when
    /// both deleted the file).
    Converge(Option<Entry>),
    /// Only the pod changed: write its bytes.
    Apply(Entry),
    /// The pod removed the file and the folder's copy is the one last synced.
    Delete,
    /// Both changed to different bytes: the pod copy keeps the name, the
    /// folder's bytes are saved beside it.
    Conflict {
        /// The pod's entry.
        entry: Entry,
        /// The folder's digest.
        local_sha256: String,
    },
    /// The folder deleted the file, the pod changed it: the pod's bytes win.
    RestoreRemote(Entry),
    /// The pod deleted the file, the folder changed it: the folder's bytes win.
    KeepLocal,
    /// The path cannot be applied, with the reason.
    Hold(String),
}

/// Decides what a pull does with every path that needs a decision.
///
/// `skipped` holds the paths present in the folder that the scan could not
/// sync (a link, an unreadable file or folder): their state, and that of
/// everything under them, is unknown, so the pod's copy is neither applied
/// over them nor treated as deleted. Pod entries under `.obsidian/` are
/// ignored unless `config` syncs it.
pub(crate) fn plan_pull(
    base: &BTreeMap<String, Base>,
    local: &BTreeMap<String, Local>,
    skipped: &BTreeSet<&str>,
    remote: &Manifest,
    config: Config,
) -> BTreeMap<String, PullAction> {
    // A device that does not sync `.obsidian/` leaves the pod's entries
    // there alone.
    let remote_by_path: BTreeMap<&str, &Entry> = remote
        .files
        .iter()
        .filter(|entry| config == Config::Synced || !in_editor_config(&entry.path))
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let mut paths: BTreeSet<&str> = BTreeSet::new();
    paths.extend(base.keys().map(String::as_str));
    paths.extend(local.keys().map(String::as_str));
    paths.extend(remote_by_path.keys().copied());
    let mut plan = BTreeMap::new();
    for path in paths {
        let remote_entry = remote_by_path.get(path).copied();
        if is_covered(skipped, path) {
            // Nothing to hold back when the pod's copy is what was last
            // synced: there is nothing to apply.
            let pod_changed = remote_entry.map(|e| e.sha256.as_str())
                != base.get(path).map(|f| f.sha256.as_str());
            if remote_entry.is_some() && pod_changed {
                plan.insert(
                    path.to_owned(),
                    PullAction::Hold(
                        "something that cannot be synced is at this path in the folder".to_owned(),
                    ),
                );
            }
            continue;
        }
        let l = local.get(path).map(|f| f.sha256.as_str());
        let r = remote_entry.map(|e| e.sha256.as_str());
        let b = base.get(path).map(|f| f.sha256.as_str());
        let action = if l == r {
            if l.is_none() && b.is_none() {
                continue;
            }
            PullAction::Converge(remote_entry.cloned())
        } else if r == b {
            // Only the folder changed: a push's business.
            continue;
        } else if l == b {
            match remote_entry {
                Some(entry) => PullAction::Apply(entry.clone()),
                None => PullAction::Delete,
            }
        } else {
            match (l, remote_entry) {
                (Some(local_sha256), Some(entry)) => PullAction::Conflict {
                    entry: entry.clone(),
                    local_sha256: local_sha256.to_owned(),
                },
                (Some(_), None) => PullAction::KeepLocal,
                (None, Some(entry)) => PullAction::RestoreRemote(entry.clone()),
                (None, None) => continue,
            }
        };
        plan.insert(path.to_owned(), action);
    }
    plan
}

/// How a push changes the manifest for one path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    /// A file the pod does not have.
    Add(Entry),
    /// A file whose bytes differ from the pod's.
    Modify(Entry),
    /// A file deleted from the folder.
    Delete,
}

/// What a push would write.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PushPlan {
    pub(crate) changes: BTreeMap<String, Change>,
    /// Pairs of a deleted path and an added path with the same bytes.
    pub(crate) renames: Vec<(String, String)>,
    /// Paths whose file is as last synced but whose entry the pod has since
    /// removed: the pod's deletion, which the next pull applies here. A push
    /// neither sends them back nor forgets that they were synced.
    pub(crate) awaiting_pull: BTreeSet<String>,
}

/// Decides what a push changes, given that the pod's manifest `remote` is
/// the revision this folder last synced (the caller checks).
///
/// Paths in `held` (a pull could not apply them) and in `skipped` (the scan
/// could not read them, or a folder above them) are left exactly as the pod
/// has them. Entries the folder never holds (such as `.obsidian/` on a device
/// that does not sync it) are carried forward unchanged.
pub(crate) fn plan_push(
    base: &BTreeMap<String, Base>,
    local: &BTreeMap<String, Local>,
    skipped: &BTreeSet<&str>,
    held: &BTreeMap<String, String>,
    remote: &Manifest,
) -> PushPlan {
    let remote_by_path: BTreeMap<&str, &Entry> = remote
        .files
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let mut plan = PushPlan::default();
    for (path, file) in local {
        if held.contains_key(path) || is_covered(skipped, path) {
            continue;
        }
        let entry = Entry {
            path: path.clone(),
            pod: file.sha256.clone(),
            size: file.size,
            sha256: file.sha256.clone(),
        };
        match remote_by_path.get(path.as_str()) {
            Some(existing) if existing.sha256 == file.sha256 => {}
            Some(_) => {
                plan.changes.insert(path.clone(), Change::Modify(entry));
            }
            None if base.get(path).is_some_and(|b| b.sha256 == file.sha256) => {
                // Synced, unchanged, and gone from the pod: another device
                // deleted it while this folder could not be pulled into.
                plan.awaiting_pull.insert(path.clone());
            }
            None => {
                plan.changes.insert(path.clone(), Change::Add(entry));
            }
        }
    }
    for path in base.keys() {
        if local.contains_key(path)
            || held.contains_key(path)
            || is_covered(skipped, path)
            || !remote_by_path.contains_key(path.as_str())
        {
            continue;
        }
        plan.changes.insert(path.clone(), Change::Delete);
    }
    let mut deleted: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for path in plan
        .changes
        .iter()
        .filter(|(_, c)| **c == Change::Delete)
        .map(|(p, _)| p)
    {
        if let Some(entry) = remote_by_path.get(path.as_str()) {
            deleted.entry(entry.sha256.as_str()).or_default().push(path);
        }
    }
    for (path, change) in &plan.changes {
        if let Change::Add(entry) = change {
            if let Some(from) = deleted.get_mut(entry.sha256.as_str()).and_then(Vec::pop) {
                plan.renames.push((from.to_owned(), path.clone()));
            }
        }
    }
    plan.renames.sort();
    plan
}

/// The names of a manifest, to tell whether another can join it.
#[derive(Default)]
struct Names {
    /// Every file, by its case-folded path.
    files: BTreeMap<String, String>,
    /// Every folder (case-folded), with a file inside it.
    dirs: BTreeMap<String, String>,
}

impl Names {
    fn clash(&self, path: &str) -> Option<String> {
        let folded = path.to_ascii_lowercase();
        if let Some(other) = self.files.get(&folded) {
            return Some(format!("its name differs from {other:?} only by case"));
        }
        if let Some(inside) = self.dirs.get(&folded) {
            return Some(format!(
                "it is a file here, and a folder in the vault holding {inside:?}"
            ));
        }
        let mut end = 0;
        while let Some(at) = folded[end..].find('/') {
            end += at;
            if let Some(file) = self.files.get(&folded[..end]) {
                return Some(format!(
                    "it needs a folder where the vault has the file {file:?}"
                ));
            }
            end += 1;
        }
        None
    }

    fn add(&mut self, path: &str) {
        let folded = path.to_ascii_lowercase();
        let mut end = 0;
        while let Some(at) = folded[end..].find('/') {
            end += at;
            self.dirs
                .entry(folded[..end].to_owned())
                .or_insert_with(|| path.to_owned());
            end += 1;
        }
        self.files.insert(folded, path.to_owned());
    }
}

/// Removes from `plan` every added file whose name cannot share a manifest
/// with the names that stay: a name that differs from another only by case,
/// a file where the vault has a folder, a folder where it has a file. The
/// names that stay are the pod's entries (those under `.obsidian/` that a
/// device does not sync included) the plan does not delete, then the plan's
/// own additions in path order. Returns each removed path with the reason.
///
/// This is what keeps a push from publishing a manifest that
/// [`Manifest::parse`] would refuse, which would stop every device.
pub(crate) fn drop_clashes(remote: &Manifest, plan: &mut PushPlan) -> Vec<(String, String)> {
    let remote_sha: BTreeMap<&str, &str> = remote
        .files
        .iter()
        .map(|entry| (entry.path.as_str(), entry.sha256.as_str()))
        .collect();
    let mut dropped = Vec::new();
    // A deletion whose bytes were to go to a dropped name (a rename, or a
    // delete beside an add of the same bytes) is dropped with it: the pod
    // keeps the file, so the move is neither half done nor its blob queued
    // for deletion. A file that stays may in turn clash with an addition
    // that had been accepted, so this runs until nothing more changes.
    let mut dropped_shas: BTreeSet<String> = BTreeSet::new();
    loop {
        let mut names = Names::default();
        for entry in &remote.files {
            if plan.changes.get(&entry.path) != Some(&Change::Delete) {
                names.add(&entry.path);
            }
        }
        let adds: Vec<String> = plan
            .changes
            .iter()
            .filter(|(_, change)| matches!(change, Change::Add(_)))
            .map(|(path, _)| path.clone())
            .collect();
        for path in adds {
            match names.clash(&path) {
                Some(reason) => {
                    if let Some(Change::Add(entry)) = plan.changes.remove(&path) {
                        dropped_shas.insert(entry.sha256);
                    }
                    dropped.push((path, reason));
                }
                None => names.add(&path),
            }
        }
        let held_back: Vec<String> = plan
            .changes
            .iter()
            .filter(|(path, change)| {
                **change == Change::Delete
                    && remote_sha
                        .get(path.as_str())
                        .is_some_and(|sha| dropped_shas.contains(*sha))
            })
            .map(|(path, _)| path.clone())
            .collect();
        if held_back.is_empty() {
            break;
        }
        for path in held_back {
            plan.changes.remove(&path);
            dropped.push((
                path,
                "its deletion was not published, because the same bytes were to go to a name \
                 that cannot share the vault"
                    .to_owned(),
            ));
        }
    }
    plan.renames
        .retain(|(from, to)| plan.changes.contains_key(from) && plan.changes.contains_key(to));
    dropped
}

/// Applies `plan` to the pod's file list, giving the next revision's files.
pub(crate) fn apply_changes(remote: &Manifest, plan: &PushPlan) -> Vec<Entry> {
    let mut files: BTreeMap<String, Entry> = remote
        .files
        .iter()
        .map(|entry| (entry.path.clone(), entry.clone()))
        .collect();
    for (path, change) in &plan.changes {
        match change {
            Change::Add(entry) | Change::Modify(entry) => {
                files.insert(path.clone(), entry.clone());
            }
            Change::Delete => {
                files.remove(path);
            }
        }
    }
    files.into_values().collect()
}

/// The path a conflicting local version is saved under: the name with
/// `.conflict-<first 8 hex of its SHA-256>` before the extension.
///
/// With no extension the suffix is appended; a leading dot is kept as part
/// of the stem; with several dots the last one starts the extension. The
/// result depends only on the path and the bytes, so repeating the pull
/// makes the same name.
///
/// # Errors
///
/// A reason when the resulting name would not be acceptable in a manifest.
pub(crate) fn conflict_path(path: &str, local_sha256: &str) -> Result<String, &'static str> {
    let short = &local_sha256[..8];
    let (dir, name) = match path.rsplit_once('/') {
        Some((dir, name)) => (format!("{dir}/"), name),
        None => (String::new(), path),
    };
    let renamed = match name.rfind('.') {
        Some(at) if at > 0 => format!("{}.conflict-{short}{}", &name[..at], &name[at..]),
        _ => format!("{name}.conflict-{short}"),
    };
    let full = format!("{dir}{renamed}");
    check_path(&full, Config::Synced)?;
    if renamed.len() > 255 {
        return Err("the conflict name is longer than 255 bytes");
    }
    Ok(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(c: char) -> String {
        c.to_string().repeat(64)
    }

    fn entry(path: &str, c: char) -> Entry {
        Entry {
            path: path.to_owned(),
            pod: sha(c),
            sha256: sha(c),
            size: 1,
        }
    }

    fn base(items: &[(&str, char)]) -> BTreeMap<String, Base> {
        items
            .iter()
            .map(|(p, c)| {
                (
                    (*p).to_owned(),
                    Base {
                        sha256: sha(*c),
                        size: 1,
                    },
                )
            })
            .collect()
    }

    fn local(items: &[(&str, char)]) -> BTreeMap<String, Local> {
        items
            .iter()
            .map(|(p, c)| {
                (
                    (*p).to_owned(),
                    Local {
                        sha256: sha(*c),
                        size: 1,
                    },
                )
            })
            .collect()
    }

    fn remote(items: &[(&str, char)]) -> Manifest {
        Manifest::new("main", 2, items.iter().map(|(p, c)| entry(p, *c)).collect())
    }

    fn pull(
        b: &[(&str, char)],
        l: &[(&str, char)],
        r: &[(&str, char)],
    ) -> BTreeMap<String, PullAction> {
        plan_pull(
            &base(b),
            &local(l),
            &BTreeSet::new(),
            &remote(r),
            Config::Left,
        )
    }

    /// VS9, VS10: every case of the three-way comparison.
    #[test]
    fn the_pull_rules() {
        // Only the pod changed.
        let plan = pull(&[("a", '1')], &[("a", '1')], &[("a", '2')]);
        assert_eq!(plan["a"], PullAction::Apply(entry("a", '2')));
        // A new file in the pod.
        assert_eq!(
            pull(&[], &[], &[("n", '1')])["n"],
            PullAction::Apply(entry("n", '1'))
        );
        // Only the folder changed: nothing to pull.
        assert!(pull(&[("a", '1')], &[("a", '2')], &[("a", '1')]).is_empty());
        // The folder deleted, the pod did not change: nothing to pull.
        assert!(pull(&[("a", '1')], &[], &[("a", '1')]).is_empty());
        // Both changed to the same bytes.
        assert_eq!(
            pull(&[("a", '1')], &[("a", '2')], &[("a", '2')])["a"],
            PullAction::Converge(Some(entry("a", '2')))
        );
        // Both changed differently: a conflict.
        assert_eq!(
            pull(&[("a", '1')], &[("a", '2')], &[("a", '3')])["a"],
            PullAction::Conflict {
                entry: entry("a", '3'),
                local_sha256: sha('2')
            }
        );
        // Both created the same name differently, from no base.
        assert!(matches!(
            pull(&[], &[("a", '2')], &[("a", '3')])["a"],
            PullAction::Conflict { .. }
        ));
        // The pod removed it and the folder's copy is the synced one.
        assert_eq!(
            pull(&[("a", '1')], &[("a", '1')], &[])["a"],
            PullAction::Delete
        );
        // VS10: an edit beats a delete, whichever side deleted.
        assert_eq!(
            pull(&[("a", '1')], &[("a", '2')], &[])["a"],
            PullAction::KeepLocal
        );
        assert_eq!(
            pull(&[("a", '1')], &[], &[("a", '3')])["a"],
            PullAction::RestoreRemote(entry("a", '3'))
        );
        // Deleted on both sides.
        assert_eq!(
            pull(&[("a", '1')], &[], &[])["a"],
            PullAction::Converge(None)
        );
        // The pod renamed a to b; the folder is unchanged.
        let plan = pull(&[("a", '1')], &[("a", '1')], &[("b", '1')]);
        assert_eq!(plan["a"], PullAction::Delete);
        assert_eq!(plan["b"], PullAction::Apply(entry("b", '1')));
    }

    /// A path the scan could not read is neither overwritten nor deleted.
    #[test]
    fn a_skipped_path_is_held_not_overwritten() {
        let skipped: BTreeSet<&str> = ["a"].into();
        let plan = plan_pull(
            &base(&[("a", '1')]),
            &BTreeMap::new(),
            &skipped,
            &remote(&[("a", '2')]),
            Config::Left,
        );
        assert!(matches!(plan["a"], PullAction::Hold(_)));
        let plan = plan_pull(
            &base(&[("a", '1')]),
            &BTreeMap::new(),
            &skipped,
            &remote(&[]),
            Config::Left,
        );
        assert!(plan.is_empty(), "no deletion either: {plan:?}");
    }

    /// VS24: a folder the scan skipped hides its files: they are neither
    /// deleted from the pod nor overwritten from it.
    #[test]
    fn vs29_a_skipped_folder_protects_every_file_under_it() {
        let skipped: BTreeSet<&str> = ["Attachments"].into();
        let b = base(&[
            ("Attachments/x.png", '1'),
            ("Attachments/d/y.png", '2'),
            ("n.md", '3'),
        ]);
        let r = remote(&[
            ("Attachments/x.png", '1'),
            ("Attachments/d/y.png", '2'),
            ("n.md", '3'),
        ]);
        // The folder is a link now, so none of its files are in the scan.
        let l = local(&[("n.md", '3')]);
        let plan = plan_push(&b, &l, &skipped, &BTreeMap::new(), &r);
        assert!(plan.changes.is_empty(), "nothing is deleted: {plan:?}");
        // Without the skip the same state is a pair of deletions.
        let plan = plan_push(&b, &l, &BTreeSet::new(), &BTreeMap::new(), &r);
        assert_eq!(plan.changes.len(), 2);
        // A pull holds a changed pod entry under the folder, and does not
        // treat a missing one as a deletion.
        let changed = remote(&[("Attachments/x.png", '9'), ("n.md", '3')]);
        let pulled = plan_pull(&b, &l, &skipped, &changed, Config::Left);
        assert!(matches!(pulled["Attachments/x.png"], PullAction::Hold(_)));
        assert!(!pulled.contains_key("Attachments/d/y.png"), "{pulled:?}");
    }

    /// VS32: pod entries under `.obsidian/` are not this device's business
    /// unless it syncs that folder, and a push carries them forward.
    #[test]
    fn vs32_editor_config_entries_are_ignored_and_carried_forward() {
        let r = remote(&[(".obsidian/app.json", '7'), ("n.md", '1')]);
        let pulled = plan_pull(
            &base(&[]),
            &local(&[("n.md", '1')]),
            &BTreeSet::new(),
            &r,
            Config::Left,
        );
        assert!(
            !pulled.keys().any(|p| p.starts_with(".obsidian")),
            "ignored: {pulled:?}"
        );
        let pulled = plan_pull(
            &base(&[]),
            &local(&[("n.md", '1')]),
            &BTreeSet::new(),
            &r,
            Config::Synced,
        );
        assert!(pulled.contains_key(".obsidian/app.json"));
        // A push from a device that does not hold the folder keeps the entry.
        let plan = plan_push(
            &base(&[("n.md", '1')]),
            &local(&[("n.md", '2')]),
            &BTreeSet::new(),
            &BTreeMap::new(),
            &r,
        );
        let files = apply_changes(&r, &plan);
        let paths: Vec<_> = files.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, [".obsidian/app.json", "n.md"]);
    }

    /// A small deterministic generator for the property test.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self, below: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(self.0 >> 33).expect("fits") % below
        }
    }

    fn random_path(rng: &mut Lcg) -> String {
        const SEGMENTS: [&str; 6] = ["a", "A", "b", "B", "a.md", "A.md"];
        let depth = 1 + rng.next(3);
        (0..depth)
            .map(|_| SEGMENTS[rng.next(SEGMENTS.len())])
            .collect::<Vec<_>>()
            .join("/")
    }

    fn random_files(rng: &mut Lcg, most: usize) -> Vec<(String, char)> {
        (0..rng.next(most + 1))
            .map(|_| (random_path(rng), ['1', '2', '3'][rng.next(3)]))
            .collect()
    }

    /// C1: whatever the folder, the base and the pod hold, the manifest a push
    /// would publish always passes the reader's check.
    #[test]
    fn c1_a_planned_manifest_always_parses() {
        let mut rng = Lcg(7);
        let (mut valid, mut dropped_any) = (0, 0);
        for _ in 0..6_000 {
            let mut remote_items = random_files(&mut rng, 6);
            remote_items.sort();
            remote_items.dedup_by(|a, b| a.0 == b.0);
            let refs: Vec<(&str, char)> =
                remote_items.iter().map(|(p, c)| (p.as_str(), *c)).collect();
            let r = remote(&refs);
            if Manifest::parse(&r.to_bytes(), "main").is_err() {
                continue;
            }
            valid += 1;
            let local_items = random_files(&mut rng, 6);
            let mut l = BTreeMap::new();
            for (p, c) in &local_items {
                l.insert(
                    p.clone(),
                    Local {
                        sha256: sha(*c),
                        size: 1,
                    },
                );
            }
            // The base: a random part of what the pod holds.
            let b: BTreeMap<String, Base> = remote_items
                .iter()
                .filter(|_| rng.next(2) == 0)
                .map(|(p, c)| {
                    (
                        p.clone(),
                        Base {
                            sha256: sha(*c),
                            size: 1,
                        },
                    )
                })
                .collect();
            let mut plan = plan_push(&b, &l, &BTreeSet::new(), &BTreeMap::new(), &r);
            dropped_any += usize::from(!drop_clashes(&r, &mut plan).is_empty());
            let next = Manifest::new("main", 3, apply_changes(&r, &plan));
            assert!(
                Manifest::parse(&next.to_bytes(), "main").is_ok(),
                "remote {remote_items:?} local {local_items:?} base {:?} -> {:?}",
                b.keys().collect::<Vec<_>>(),
                next.files.iter().map(|e| &e.path).collect::<Vec<_>>()
            );
        }
        assert!(valid > 500 && dropped_any > 50, "{valid} {dropped_any}");
    }

    /// C1: the three ways a name cannot join a manifest, each dropped with a
    /// reason, against the pod's own entries and against each other.
    #[test]
    fn c1_clashing_names_are_dropped_not_published() {
        let r = remote(&[("note.md", '1'), ("Dir/x.md", '2')]);
        let b = base(&[("note.md", '1'), ("Dir/x.md", '2')]);
        let l = local(&[
            ("note.md", '1'),
            ("Dir/x.md", '2'),
            ("Note.md", '3'),
            ("dir", '4'),
            ("note.md/inner", '5'),
            ("fresh.md", '6'),
        ]);
        let mut plan = plan_push(&b, &l, &BTreeSet::new(), &BTreeMap::new(), &r);
        let dropped = drop_clashes(&r, &mut plan);
        let names: Vec<&str> = dropped.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(names, ["Note.md", "dir", "note.md/inner"], "{dropped:?}");
        assert_eq!(plan.changes.len(), 1, "{plan:?}");
        assert!(plan.changes.contains_key("fresh.md"));
        // A rename that is a case change is fine: the old name goes first.
        let r = remote(&[("note.md", '1')]);
        let mut plan = plan_push(
            &base(&[("note.md", '1')]),
            &local(&[("Note.md", '1')]),
            &BTreeSet::new(),
            &BTreeMap::new(),
            &r,
        );
        assert!(drop_clashes(&r, &mut plan).is_empty(), "{plan:?}");
        assert_eq!(plan.renames.len(), 1);
    }

    /// A file the pod deleted, unchanged here, is not sent back.
    #[test]
    fn a_file_the_pod_deleted_is_not_sent_back_by_a_push() {
        let plan = plan_push(
            &base(&[("gone.md", '1')]),
            &local(&[("gone.md", '1')]),
            &BTreeSet::new(),
            &BTreeMap::new(),
            &remote(&[("other.md", '2')]),
        );
        assert!(plan.changes.is_empty(), "{plan:?}");
        assert!(plan.awaiting_pull.contains("gone.md"));
        // Edited here, it is a real change and goes.
        let plan = plan_push(
            &base(&[("gone.md", '1')]),
            &local(&[("gone.md", '9')]),
            &BTreeSet::new(),
            &BTreeMap::new(),
            &remote(&[("other.md", '2')]),
        );
        assert!(plan.changes.contains_key("gone.md"));
    }

    /// A rename to a clashing name is dropped whole: the old name stays in
    /// the pod, so the file is not lost with the move.
    #[test]
    fn c1_a_rename_to_a_clashing_name_keeps_the_old_name() {
        let r = remote(&[("note.md", '1'), ("x.md", '2')]);
        let b = base(&[("note.md", '1'), ("x.md", '2')]);
        // x.md renamed to Note.md; another file deleted with the same bytes.
        let l = local(&[("note.md", '1'), ("Note.md", '2')]);
        let mut plan = plan_push(&b, &l, &BTreeSet::new(), &BTreeMap::new(), &r);
        assert_eq!(plan.renames.len(), 1, "paired as a rename: {plan:?}");
        let dropped = drop_clashes(&r, &mut plan);
        assert!(plan.changes.is_empty(), "{plan:?}");
        assert_eq!(plan.renames, []);
        assert_eq!(dropped.len(), 2, "{dropped:?}");
        let files = apply_changes(&r, &plan);
        assert!(files.iter().any(|e| e.path == "x.md"));
        // A deletion that shares the bytes but is not paired goes too.
        let r = remote(&[("note.md", '1'), ("x.md", '2'), ("y.md", '2')]);
        let b = base(&[("note.md", '1'), ("x.md", '2'), ("y.md", '2')]);
        let l = local(&[("note.md", '1'), ("Note.md", '2')]);
        let mut plan = plan_push(&b, &l, &BTreeSet::new(), &BTreeMap::new(), &r);
        drop_clashes(&r, &mut plan);
        assert!(plan.changes.is_empty(), "{plan:?}");
    }

    /// VS10, VS11: a delete is a change only when the file was synced; a
    /// rename is paired and moves no data.
    #[test]
    fn the_push_rules() {
        let r = remote(&[("a", '1'), ("b", '2'), ("c", '3')]);
        let plan = plan_push(
            &base(&[("a", '1'), ("b", '2'), ("c", '3')]),
            &local(&[("a2", '1'), ("b", '9'), ("c", '3'), ("d", '4')]),
            &BTreeSet::new(),
            &BTreeMap::new(),
            &r,
        );
        assert_eq!(plan.changes["a"], Change::Delete);
        assert_eq!(plan.changes["a2"], Change::Add(entry("a2", '1')));
        assert_eq!(plan.changes["b"], Change::Modify(entry("b", '9')));
        assert_eq!(plan.changes["d"], Change::Add(entry("d", '4')));
        assert!(!plan.changes.contains_key("c"));
        assert_eq!(plan.renames, [("a".to_owned(), "a2".to_owned())]);
        let files = apply_changes(&r, &plan);
        let paths: Vec<_> = files.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["a2", "b", "c", "d"]);

        // A file that was never synced and is not here is not a deletion.
        let plan = plan_push(
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &BTreeMap::new(),
            &r,
        );
        assert!(plan.changes.is_empty());

        // Held and skipped paths are left as the pod has them.
        let held: BTreeMap<String, String> = [("a".to_owned(), "why".to_owned())].into();
        let skipped: BTreeSet<&str> = ["b"].into();
        let plan = plan_push(
            &base(&[("a", '1'), ("b", '2')]),
            &local(&[("a", '5'), ("c", '3')]),
            &skipped,
            &held,
            &r,
        );
        assert!(plan.changes.is_empty(), "{plan:?}");
    }

    /// VS9: the conflict name, in every awkward case.
    #[test]
    fn the_conflict_name_is_deterministic_and_acceptable() {
        let h = format!("abcdef01{}", "0".repeat(56));
        for (path, want) in [
            ("a.md", "a.conflict-abcdef01.md"),
            ("dir/My Note.md", "dir/My Note.conflict-abcdef01.md"),
            ("README", "README.conflict-abcdef01"),
            (".hidden", ".hidden.conflict-abcdef01"),
            ("a.b.c.md", "a.b.c.conflict-abcdef01.md"),
            (".x.md", ".x.conflict-abcdef01.md"),
            ("d/e/f/g.tar.gz", "d/e/f/g.tar.conflict-abcdef01.gz"),
        ] {
            assert_eq!(conflict_path(path, &h).as_deref(), Ok(want), "{path}");
            assert_eq!(conflict_path(path, &h), conflict_path(path, &h));
        }
        let long = format!("{}.md", "n".repeat(250));
        assert!(conflict_path(&long, &h).is_err(), "too long once suffixed");
    }
}
