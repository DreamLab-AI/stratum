//! `stratum vault push|pull|sync|status <dir>`: mirror a folder that a note
//! editor (Obsidian) edits into the member's own pod.
//!
//! The command is member-side only: it signs every request with the
//! member's own key file through the gate, and needs no change to the node,
//! the gate or the pod path grammar. See the step 5 contract
//! (`docs/expectations/step-5.md`, rows VS1 to VS36) and the guide for the
//! layout, the manifest format, the conflict rule and the limits.
//!
//! # Layout in the pod
//!
//! Under `vault/<name>/`: `manifest.json`, the one mutable resource (the
//! current revision), and `blobs/<sha256 hex>`, one immutable resource per
//! distinct file content. A real file name never becomes a pod name: it is
//! carried verbatim inside the manifest.

mod manifest;
mod merge;
mod remote;
mod scan;
mod state;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

use self::manifest::{
    in_editor_config, len_u64, Config, Entry, Manifest, MAX_FILE_BYTES, MAX_MANIFEST_BYTES,
};
use self::merge::{
    apply_changes, conflict_path, drop_clashes, plan_pull, plan_push, Change, PullAction,
};
use self::remote::{BlobPut, DeleteOutcome, GatePod, Head, ManifestCondition, Pod, WriteFailure};
use self::scan::{hash_file, is_covered, read_all, scan, sha256_hex, Scan, Skipped};
use self::state::{ensure_private_dir, Base, Lock, State};
use crate::error::CliError;
use crate::exit;
use crate::gate::GateClient;
use crate::origin::GateTarget;
use crate::output::sanitize;
use crate::session::Session;

/// The default vault name.
pub const DEFAULT_VAULT_NAME: &str = "main";

/// Which folder to sync, and how.
#[derive(Debug, Clone)]
pub struct VaultOptions {
    /// The folder a note editor edits. It must exist and must not be a
    /// symbolic link.
    pub dir: PathBuf,
    /// The vault name: `a-z 0-9 -`, at most 64 characters. The vault lives
    /// at `vault/<name>/` in the member's own pod.
    pub name: String,
    /// Sync the editor configuration folder `.obsidian/` too. Decided when a
    /// folder is first synced and recorded in its state.
    pub include_obsidian_config: bool,
}

/// What a command did, for the report.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) revision: u64,
    pub(crate) pulled: Vec<String>,
    pub(crate) deleted_locally: Vec<String>,
    pub(crate) pushed: Vec<String>,
    pub(crate) removed: Vec<String>,
    pub(crate) renamed: Vec<(String, String)>,
    pub(crate) conflicts: Vec<(String, String)>,
    pub(crate) notes: Vec<String>,
    pub(crate) skipped: Vec<Skipped>,
    pub(crate) held: Vec<(String, String)>,
    pub(crate) repaired: Vec<String>,
    pub(crate) unrepaired: Vec<String>,
    pub(crate) deleted_blobs: usize,
    pub(crate) up_to_date: bool,
    /// A report of what would be done, from `status`: nothing was.
    pub(crate) dry_run: bool,
}

impl Report {
    /// Whether the person needs to look at something.
    pub(crate) fn needs_attention(&self) -> bool {
        !self.conflicts.is_empty()
            || !self.skipped.is_empty()
            || !self.held.is_empty()
            || !self.unrepaired.is_empty()
    }

    fn json(&self, command: &str) -> serde_json::Value {
        json!({
            "command": command,
            "revision": self.revision,
            "up_to_date": self.up_to_date,
            "pulled": self.pulled,
            "deleted_locally": self.deleted_locally,
            "pushed": self.pushed,
            "removed": self.removed,
            "renamed": self.renamed.iter().map(|(a, b)| json!({"from": a, "to": b})).collect::<Vec<_>>(),
            "conflicts": self.conflicts.iter().map(|(p, c)| json!({"path": p, "conflict_file": c})).collect::<Vec<_>>(),
            "notes": self.notes,
            "skipped": self.skipped.iter().map(|s| json!({"path": s.path, "reason": s.reason})).collect::<Vec<_>>(),
            "held": self.held.iter().map(|(p, r)| json!({"path": p, "reason": r})).collect::<Vec<_>>(),
            "repaired_blobs": self.repaired.len(),
            "unrepaired_blobs": self.unrepaired,
            "deleted_blobs": self.deleted_blobs,
            "needs_attention": self.needs_attention(),
        })
    }

    fn lines(&self) -> Vec<String> {
        let mut out = Vec::new();
        let count = |label: &str, items: &[String]| {
            (!items.is_empty()).then(|| format!("{label}: {}", items.len()))
        };
        let (to_folder, from_folder, to_pod, from_vault) = if self.dry_run {
            (
                "a pull would write to the folder",
                "a pull would delete from the folder",
                "a push would send to the pod",
                "a push would remove from the vault",
            )
        } else {
            (
                "written to the folder",
                "deleted from the folder",
                "sent to the pod",
                "removed from the vault",
            )
        };
        out.extend(count(to_folder, &self.pulled));
        out.extend(count(from_folder, &self.deleted_locally));
        out.extend(count(to_pod, &self.pushed));
        out.extend(count(from_vault, &self.removed));
        for (from, to) in &self.renamed {
            out.push(format!(
                "renamed (no data moved): {} -> {}",
                sanitize(from),
                sanitize(to)
            ));
        }
        for (path, file) in &self.conflicts {
            out.push(format!(
                "CONFLICT {}: the pod's copy keeps the name; your version is saved as {}",
                sanitize(path),
                sanitize(file)
            ));
        }
        for (path, reason) in &self.held {
            out.push(format!(
                "NOT APPLIED {}: {}",
                sanitize(path),
                sanitize(reason)
            ));
        }
        for skipped in &self.skipped {
            out.push(format!(
                "SKIPPED {}: {}",
                sanitize(&skipped.path),
                sanitize(&skipped.reason)
            ));
        }
        for note in &self.notes {
            out.push(format!("note: {}", sanitize(note)));
        }
        if !self.repaired.is_empty() {
            out.push(format!(
                "repaired {} blob(s) missing from the pod",
                self.repaired.len()
            ));
        }
        for what in &self.unrepaired {
            out.push(format!("CANNOT REPAIR {}", sanitize(what)));
        }
        if self.deleted_blobs > 0 {
            out.push(format!(
                "deleted {} superseded blob(s) from the pod",
                self.deleted_blobs
            ));
        }
        out
    }
}

/// Whether [`Engine::locate`] makes the folders a path needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Locate {
    Existing,
    Create,
}

/// What making sure of a blob found.
enum Repair {
    Present,
    Written,
    Unavailable,
}

/// How a pull fails to stage a revision.
enum StageError {
    /// A blob is missing or does not match the manifest.
    Incomplete(String),
    /// Anything else.
    Other(CliError),
}

/// The most one write may carry on a node that keeps the default
/// `limits.max_pod_body_bytes` (16 MiB). The client cannot read the node's
/// setting, so this is only used to word a reset connection.
const DEFAULT_NODE_BODY_LIMIT: u64 = 16 * 1024 * 1024;

/// How a manifest write did not publish.
enum Unpublished {
    /// The pod refused it (412, 413): nothing was published.
    Refused(CliError),
    /// The answer is not known, or the pod holds something else now: what
    /// was recorded in the state stays, because every delete re-reads the
    /// manifest and drops what it names.
    Unknown(CliError),
}

/// Runs the sync against `pod`.
pub(crate) struct Engine<'a> {
    pub(crate) pod: &'a dyn Pod,
    pub(crate) root: &'a Path,
    pub(crate) member: String,
    pub(crate) origin: String,
    pub(crate) name: String,
    pub(crate) include_obsidian_config: bool,
}

/// How many times a rate-limited delete is started again before the run stops.
const MAX_RATE_LIMITED: u32 = 5;

/// The last line a vault command prints.
pub(crate) fn closing_line(name: &str, report: &Report) -> String {
    if report.up_to_date && !report.needs_attention() {
        format!("vault {name} is up to date (revision {})", report.revision)
    } else if report.revision == 0 {
        format!("vault {name} holds no revision yet")
    } else {
        format!("vault {name} at revision {}", report.revision)
    }
}

fn precondition(message: &str) -> CliError {
    CliError::Server {
        status: 412,
        code: "precondition_failed".to_owned(),
        message: message.to_owned(),
        details: Vec::new(),
    }
}

fn io_err(what: &str, path: &Path, err: &std::io::Error) -> CliError {
    CliError::Local(format!("{what} {} failed: {err}", path.display()))
}

impl Engine<'_> {
    fn config(&self) -> Config {
        Config::from(self.include_obsidian_config)
    }

    fn check_folder(&self) -> Result<(), CliError> {
        let meta = fs::symlink_metadata(self.root)
            .map_err(|err| io_err("reading the folder", self.root, &err))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(CliError::Usage(format!(
                "{} is not a folder (a symbolic link to one is refused: give the folder itself)",
                self.root.display()
            )));
        }
        Ok(())
    }

    /// Takes the exclusive lock every command that changes the folder, the
    /// state or the pod holds while it runs. `status` does not take it.
    ///
    /// # Errors
    ///
    /// [`CliError::VaultBusy`] (exit 70) when another vault command holds it.
    pub(crate) fn lock(&self) -> Result<Lock, CliError> {
        self.check_folder()?;
        Lock::acquire(self.root)
    }

    /// Checks the folder and loads (or starts) its state.
    pub(crate) fn open_state(&self) -> Result<State, CliError> {
        self.check_folder()?;
        match State::load(self.root)? {
            Some(state) => {
                state.check_owner(&self.member, &self.origin, &self.name, self.config())?;
                Ok(state)
            }
            None => Ok(State::fresh(
                &self.member,
                &self.origin,
                &self.name,
                self.config(),
            )),
        }
    }

    fn read_manifest(&self) -> Result<Option<(Manifest, Option<String>)>, CliError> {
        let Some(fetched) = self.pod.get_manifest()? else {
            return Ok(None);
        };
        let manifest = Manifest::parse(&fetched.bytes, &self.name)
            .map_err(|err| CliError::Refused(format!("the pod's manifest is refused: {err}")))?;
        Ok(Some((manifest, fetched.etag)))
    }

    /// Releases every hold whose reason is gone: the pod's copy is back to
    /// what was last synced, so a local edit is no longer in the way of a
    /// pull and the next push sends it. Returns whether any was released.
    fn release_held(state: &mut State, remote: &Manifest) -> bool {
        let remote_by_path: BTreeMap<&str, &str> = remote
            .files
            .iter()
            .map(|e| (e.path.as_str(), e.sha256.as_str()))
            .collect();
        let files = &state.files;
        let before = state.held.len();
        state.held.retain(|path, _| {
            remote_by_path.get(path.as_str()).copied()
                != files.get(path).map(|base| base.sha256.as_str())
        });
        state.held.len() != before
    }

    /// Refuses a manifest that is older than, or different from at the same
    /// revision as, the one last synced.
    fn check_revision(
        &self,
        state: &State,
        manifest: &Manifest,
        etag: Option<&String>,
    ) -> Result<(), CliError> {
        let older = manifest.revision < state.revision;
        let altered = manifest.revision == state.revision && etag != state.manifest_etag.as_ref();
        if older || altered {
            return Err(CliError::Refused(format!(
                "the pod's manifest is revision {}, but this folder last synced revision {} \
                 ({}); nothing was changed. If the pod was restored from an older backup, move {} \
                 away and sync again: every difference then comes back as a conflict that keeps \
                 both versions",
                manifest.revision,
                state.revision,
                if older {
                    "older"
                } else {
                    "the same revision with other contents"
                },
                State::dir(self.root).display()
            )));
        }
        Ok(())
    }

    // ------------------------------------------------------------ pull

    /// Applies the pod's revision to the folder. Never writes to the pod.
    pub(crate) fn pull(&self, report: &mut Report) -> Result<(), CliError> {
        let mut state = self.open_state()?;
        let state_dir = State::dir(self.root);
        let mut attempt = 0;
        let (manifest, etag, plan, staging) = loop {
            let Some((manifest, etag)) = self.read_manifest()? else {
                if state.revision > 0 {
                    return Err(CliError::Refused(format!(
                        "the pod holds no manifest, but this folder last synced revision {}; \
                         nothing was changed. To sync this folder afresh, move {} away",
                        state.revision,
                        state_dir.display()
                    )));
                }
                report.notes.push("the pod holds no vault yet".to_owned());
                report.up_to_date = true;
                return Ok(());
            };
            self.check_revision(&state, &manifest, etag.as_ref())?;
            Self::release_held(&mut state, &manifest);
            if etag.is_none() {
                return Err(CliError::Protocol(
                    "the pod answered no entity tag for the manifest, so the vault cannot be \
                     written conditionally"
                        .to_owned(),
                ));
            }
            let found = scan(self.root, Config::from(state.include_obsidian_config))
                .map_err(|err| io_err("reading the folder", self.root, &err))?;
            report.skipped.clone_from(&found.skipped);
            let skipped = found.skipped_paths();
            let plan = plan_pull(
                &state.files,
                &found.files,
                &skipped,
                &manifest,
                Config::from(state.include_obsidian_config),
            );
            match self.stage(&plan, &state_dir) {
                Ok(staging) => break (manifest, etag, plan, staging),
                Err(StageError::Incomplete(why)) => {
                    attempt += 1;
                    if attempt >= 2 {
                        return Err(CliError::Local(format!(
                            "revision {} of the vault is incomplete ({why}); nothing was changed. \
                             A device that holds the bytes repairs it by running \
                             `stratum vault repair <folder>`",
                            manifest.revision
                        )));
                    }
                }
                Err(StageError::Other(err)) => return Err(err),
            }
        };
        self.apply(&mut state, &plan, &staging, report);
        // The folders the files went into are flushed before the state says
        // they are there: a crash must not leave a state at the new revision
        // over the old bytes.
        let flushed = self.flush_applied(&plan);
        let _cleanup = fs::remove_dir_all(&staging);
        let _cleanup = fs::remove_dir_all(state_dir.join("tmp"));
        if let Err(err) = flushed {
            // The bases of what was written are saved, so the next pull finds
            // the folder and the pod agreeing (no second conflict copy); the
            // revision is not claimed, so the next pull goes over it again
            // and flushes.
            state.save(self.root)?;
            return Err(err);
        }
        report.up_to_date = plan.is_empty();
        state.revision = manifest.revision;
        state.manifest_etag = etag;
        state.save(self.root)?;
        report.revision = manifest.revision;
        Ok(())
    }

    /// Flushes every folder (and each folder above it, up to the root) that a
    /// write, a conflict copy or a deletion of `plan` touched.
    fn flush_applied(&self, plan: &BTreeMap<String, PullAction>) -> Result<(), CliError> {
        let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
        for (path, action) in plan {
            if !matches!(
                action,
                PullAction::Apply(_)
                    | PullAction::RestoreRemote(_)
                    | PullAction::Delete
                    | PullAction::Conflict { .. }
            ) {
                continue;
            }
            let mut dir = self.root.join(path);
            while dir.pop() && dir.starts_with(self.root) {
                dirs.insert(dir.clone());
                if dir == self.root {
                    break;
                }
            }
        }
        for dir in dirs {
            if dir.is_dir() {
                state::sync_dir(&dir)?;
            }
        }
        Ok(())
    }

    /// Reads every blob the plan needs into a staging folder, checking each
    /// against the manifest. Nothing in the vault folder changes.
    fn stage(
        &self,
        plan: &BTreeMap<String, PullAction>,
        state_dir: &Path,
    ) -> Result<PathBuf, StageError> {
        let staging = state_dir.join("stage");
        let _removed = fs::remove_dir_all(&staging);
        ensure_private_dir(&staging).map_err(StageError::Other)?;
        ensure_private_dir(&state_dir.join("tmp")).map_err(StageError::Other)?;
        let mut needed: BTreeMap<&str, u64> = BTreeMap::new();
        for action in plan.values() {
            match action {
                PullAction::Apply(entry)
                | PullAction::RestoreRemote(entry)
                | PullAction::Conflict { entry, .. } => {
                    needed.insert(entry.sha256.as_str(), entry.size);
                }
                _ => {}
            }
        }
        for (sha, size) in needed {
            let bytes = match self.pod.get_blob(sha, MAX_FILE_BYTES + 1) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => {
                    return Err(StageError::Incomplete(format!(
                        "blob {} is missing",
                        &sha[..12]
                    )))
                }
                Err(err) => return Err(StageError::Other(err)),
            };
            if len_u64(bytes.len()) != size || sha256_hex(&bytes) != sha {
                return Err(StageError::Incomplete(format!(
                    "blob {} does not match the manifest",
                    &sha[..12]
                )));
            }
            let path = staging.join(sha);
            fs::write(&path, &bytes)
                .map_err(|err| StageError::Other(io_err("staging", &path, &err)))?;
        }
        Ok(staging)
    }

    fn apply(
        &self,
        state: &mut State,
        plan: &BTreeMap<String, PullAction>,
        staging: &Path,
        report: &mut Report,
    ) {
        let mut counter = 0u32;
        let mut tmp = |root: &Path| {
            counter += 1;
            State::dir(root).join("tmp").join(format!("t{counter}"))
        };
        for (path, action) in plan {
            let outcome: Result<(), String> = match action {
                PullAction::Converge(entry) => {
                    Self::set_base(state, path, entry.as_ref());
                    Ok(())
                }
                PullAction::Apply(entry) | PullAction::RestoreRemote(entry) => {
                    let expect = state.files.get(path).map(|b| b.sha256.clone());
                    let expect = if matches!(action, PullAction::RestoreRemote(_)) {
                        None
                    } else {
                        expect
                    };
                    self.write_file(
                        path,
                        &staging.join(&entry.sha256),
                        expect.as_deref(),
                        &tmp(self.root),
                    )
                    .map(|()| {
                        Self::set_base(state, path, Some(entry));
                        report.pulled.push(path.clone());
                        if matches!(action, PullAction::RestoreRemote(_)) {
                            report.notes.push(format!(
                                "{path} was deleted here and changed in the pod: the pod's \
                                     version was restored"
                            ));
                        }
                    })
                }
                PullAction::Delete => {
                    let expect = state.files.get(path).map(|b| b.sha256.clone());
                    self.delete_file(path, expect.as_deref()).map(|()| {
                        state.files.remove(path);
                        state.held.remove(path);
                        report.deleted_locally.push(path.clone());
                    })
                }
                PullAction::KeepLocal => {
                    state.files.remove(path);
                    state.held.remove(path);
                    report.notes.push(format!(
                        "{path} was deleted in the pod and changed here: your version is kept \
                         and will be sent by the next push"
                    ));
                    Ok(())
                }
                PullAction::Conflict {
                    entry,
                    local_sha256,
                } => self
                    .keep_both(
                        path,
                        local_sha256,
                        &staging.join(&entry.sha256),
                        &tmp(self.root),
                    )
                    .map(|saved| {
                        Self::set_base(state, path, Some(entry));
                        report.pulled.push(path.clone());
                        report.conflicts.push((path.clone(), saved));
                    }),
                PullAction::Hold(reason) => Err(reason.clone()),
            };
            if let Err(reason) = outcome {
                state.held.insert(path.clone(), reason.clone());
                report.held.push((path.clone(), reason));
            }
        }
    }

    /// Sets the base of `path` to the pod's entry (or removes it) and clears
    /// any hold.
    fn set_base(state: &mut State, path: &str, entry: Option<&Entry>) {
        state.held.remove(path);
        match entry {
            Some(entry) => {
                state.files.insert(
                    path.to_owned(),
                    Base {
                        sha256: entry.sha256.clone(),
                        size: entry.size,
                    },
                );
            }
            None => {
                state.files.remove(path);
            }
        }
    }

    /// Walks the parents of `rel` under the root without following a link.
    /// With [`Locate::Create`], missing folders are made.
    fn locate(&self, rel: &str, mode: Locate) -> Result<PathBuf, String> {
        let parts: Vec<&str> = rel.split('/').collect();
        let (last, parents) = parts.split_last().ok_or("the path is empty")?;
        let mut current = self.root.to_path_buf();
        for part in parents {
            current.push(part);
            match fs::symlink_metadata(&current) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err("a symbolic link is on the path".to_owned())
                }
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return Err("a file is where a folder is needed".to_owned()),
                Err(err)
                    if err.kind() == std::io::ErrorKind::NotFound && mode == Locate::Create =>
                {
                    fs::create_dir(&current).map_err(|e| format!("cannot create a folder: {e}"))?;
                }
                Err(err) => return Err(format!("cannot read the path: {err}")),
            }
        }
        current.push(last);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                Err("a symbolic link is at this path".to_owned())
            }
            Ok(meta) if meta.is_dir() => Err("a folder is at this path".to_owned()),
            Ok(_) => Ok(current),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(current),
            Err(err) => Err(format!("cannot read the path: {err}")),
        }
    }

    /// The digest of the file at `target`, or `None` when there is none.
    fn current(target: &Path) -> Result<Option<String>, String> {
        match fs::symlink_metadata(target) {
            Ok(_) => hash_file(target)
                .map(|local| Some(local.sha256))
                .map_err(|err| format!("cannot read it: {err}")),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("cannot read it: {err}")),
        }
    }

    /// Writes the staged bytes to `rel`, only if the file is still what the
    /// plan saw (`expect`: its digest, or none for an absent file).
    fn write_file(
        &self,
        rel: &str,
        staged: &Path,
        expect: Option<&str>,
        temp: &Path,
    ) -> Result<(), String> {
        let target = self.locate(rel, Locate::Create)?;
        if Self::current(&target)?.as_deref() != expect {
            return Err("it changed while the sync ran".to_owned());
        }
        copy_durable(staged, temp).map_err(|err| format!("cannot write it: {err}"))?;
        fs::rename(temp, &target).map_err(|err| {
            let _gone = fs::remove_file(temp);
            format!("cannot write it: {err}")
        })
    }

    /// Deletes `rel` if it still has the digest `expect`, then removes the
    /// folders it leaves empty.
    fn delete_file(&self, rel: &str, expect: Option<&str>) -> Result<(), String> {
        let target = match self.locate(rel, Locate::Existing) {
            Ok(target) => target,
            Err(_) if !self.root.join(rel).exists() => return Ok(()),
            Err(why) => return Err(why),
        };
        match Self::current(&target)? {
            None => return Ok(()),
            Some(digest) if Some(digest.as_str()) != expect => {
                return Err("it changed while the sync ran".to_owned())
            }
            Some(_) => {}
        }
        fs::remove_file(&target).map_err(|err| format!("cannot delete it: {err}"))?;
        let mut dir = target.parent();
        while let Some(parent) = dir {
            if parent == self.root || fs::remove_dir(parent).is_err() {
                break;
            }
            dir = parent.parent();
        }
        Ok(())
    }

    /// A conflict: saves the folder's version beside `rel`, then lets the
    /// pod's bytes take the name. Returns the saved name.
    fn keep_both(
        &self,
        rel: &str,
        local_sha256: &str,
        staged: &Path,
        temp: &Path,
    ) -> Result<String, String> {
        let saved = conflict_path(rel, local_sha256).map_err(str::to_owned)?;
        let original = self.locate(rel, Locate::Existing)?;
        let target = self.locate(&saved, Locate::Create)?;
        if Self::current(&original)?.as_deref() != Some(local_sha256) {
            return Err("it changed while the sync ran".to_owned());
        }
        match Self::current(&target)? {
            Some(existing) if existing == local_sha256 => {}
            Some(_) => {
                return Err(format!(
                    "a different file is already named {saved}, so your version cannot be saved \
                     there; move one of them and pull again"
                ))
            }
            None => {
                copy_durable(&original, temp)
                    .map_err(|err| format!("cannot save your version: {err}"))?;
                if Self::current(temp)?.as_deref() != Some(local_sha256) {
                    let _gone = fs::remove_file(temp);
                    return Err("it changed while the sync ran".to_owned());
                }
                // A hard link fails if the name exists, so a file made in the
                // meantime is never replaced.
                let linked = fs::hard_link(temp, &target);
                let _gone = fs::remove_file(temp);
                linked.map_err(|err| format!("cannot save your version as {saved}: {err}"))?;
            }
        }
        let second = temp.with_extension("b");
        self.write_file(rel, staged, Some(local_sha256), &second)?;
        Ok(saved)
    }

    // ------------------------------------------------------------ push

    /// Sends the folder's changes to the pod as a new revision.
    #[expect(
        clippy::too_many_lines,
        reason = "one protocol, read top to bottom: check, upload, record, publish, repair, clean up"
    )]
    pub(crate) fn push(&self, report: &mut Report) -> Result<(), CliError> {
        let mut state = self.open_state()?;
        self.finish_pending_deletes(&mut state, report)?;
        let found = scan(self.root, Config::from(state.include_obsidian_config))
            .map_err(|err| io_err("reading the folder", self.root, &err))?;
        report.skipped.clone_from(&found.skipped);

        let (remote, etag) = if let Some((manifest, etag)) = self.read_manifest()? {
            self.check_revision(&state, &manifest, etag.as_ref())?;
            if manifest.revision != state.revision || etag != state.manifest_etag {
                return Err(precondition(
                    "the pod holds a newer revision than this folder last synced: run \
                     `stratum vault pull` first",
                ));
            }
            (manifest, etag)
        } else {
            if state.revision > 0 {
                return Err(CliError::Refused(format!(
                    "the pod holds no manifest, but this folder last synced revision {}; \
                     nothing was changed",
                    state.revision
                )));
            }
            (Manifest::new(&self.name, 0, Vec::new()), None)
        };

        let skipped = found.skipped_paths();
        let named_now: BTreeSet<String> = remote.files.iter().map(|e| e.pod.clone()).collect();
        self.verify_relied(&mut state, &named_now, &found, report)?;
        let mut plan = plan_push(&state.files, &found.files, &skipped, &state.held, &remote);
        // A name that cannot share a manifest with the others is reported and
        // left out, never published: readers refuse such a manifest whole.
        let clashes = drop_clashes(&remote, &mut plan);
        let any_clash = !clashes.is_empty();
        for (path, reason) in clashes {
            report.skipped.push(Skipped { path, reason });
        }
        if plan.changes.is_empty() {
            report.revision = remote.revision;
            if any_clash {
                report.notes.push(format!(
                    "nothing was published: every change had a name that cannot share the \
                     vault, so it stays at revision {}",
                    remote.revision
                ));
            } else {
                report.up_to_date = true;
            }
            return Ok(());
        }

        // The manifest is built, and its size checked, before any blob is
        // written.
        let mut files = apply_changes(&remote, &plan);
        let size = len_u64(
            Manifest::new(&self.name, remote.revision + 1, files.clone())
                .to_bytes()
                .len(),
        );
        if size > MAX_MANIFEST_BYTES {
            return Err(CliError::Usage(format!(
                "this vault would need a manifest of {size} bytes ({} files); the most a manifest \
                 may have is {MAX_MANIFEST_BYTES} bytes. Nothing was sent",
                files.len()
            )));
        }
        Self::check_publishable(&Manifest::new(
            &self.name,
            remote.revision + 1,
            files.clone(),
        ))?;

        // Blobs first.
        let named: BTreeSet<&str> = remote.files.iter().map(|e| e.pod.as_str()).collect();
        let mut relied: BTreeMap<String, String> = BTreeMap::new();
        let mut dropped: BTreeSet<String> = BTreeSet::new();
        let mut uploaded: BTreeSet<String> = BTreeSet::new();
        for (path, change) in &plan.changes {
            let (Change::Add(entry) | Change::Modify(entry)) = change else {
                continue;
            };
            // A blob the current manifest names is already in the pod and is
            // never deleted while it is named: a rename moves no data.
            if named.contains(entry.sha256.as_str()) {
                relied
                    .entry(entry.sha256.clone())
                    .or_insert_with(|| path.clone());
                uploaded.insert(entry.sha256.clone());
                continue;
            }
            if uploaded.contains(&entry.sha256) {
                continue;
            }
            match self.upload(path, entry, &mut relied) {
                Ok(()) => {
                    uploaded.insert(entry.sha256.clone());
                }
                Err(why) => {
                    dropped.insert(path.clone());
                    report.skipped.push(Skipped {
                        path: path.clone(),
                        reason: why,
                    });
                }
            }
        }
        // A path whose blob could not be sent keeps the pod's entry.
        for path in &dropped {
            plan.changes.remove(path);
        }
        plan.renames
            .retain(|(from, to)| plan.changes.contains_key(from) && plan.changes.contains_key(to));
        if plan.changes.is_empty() {
            // Every upload failed: nothing is published, and the report
            // says so rather than naming a revision that was not made.
            report.revision = remote.revision;
            report.notes.push(format!(
                "nothing was published: no file could be sent, so the vault stays at revision {}",
                remote.revision
            ));
            return Ok(());
        }
        files = apply_changes(&remote, &plan);
        let next = Manifest::new(&self.name, remote.revision + 1, files);
        Self::check_publishable(&next)?;
        let bytes = next.to_bytes();

        // Record the deletes before the manifest is written, so an
        // interrupted push finishes them.
        let new_pods: BTreeSet<&str> = next.files.iter().map(|e| e.pod.as_str()).collect();
        let superseded: BTreeSet<String> = remote
            .files
            .iter()
            .map(|e| e.pod.clone())
            .filter(|pod| !new_pods.contains(pod.as_str()))
            .collect();
        let before = (state.pending_deletes.clone(), state.relied.clone());
        state.pending_deletes.extend(superseded);
        state.relied.extend(relied);
        state.save(self.root)?;

        let condition = match &etag {
            Some(tag) => ManifestCondition::IfMatch(tag),
            None => ManifestCondition::Create,
        };
        let new_etag = match self.publish(&bytes, condition, report) {
            Ok(tag) => tag,
            Err(Unpublished::Refused(err)) => {
                // Nothing was published: the old revision stands, so nothing
                // is deleted.
                (state.pending_deletes, state.relied) = before;
                state.save(self.root)?;
                return Err(err);
            }
            // Whether it landed is not known: the saved lists stay, and
            // the next run deletes and checks only what the manifest then
            // in the pod does not name.
            Err(Unpublished::Unknown(err)) => return Err(err),
        };

        // Base: the new manifest, except where a path is held or skipped.
        let mut files: BTreeMap<String, Base> = BTreeMap::new();
        for entry in &next.files {
            // The editor configuration folder is not this folder's business
            // unless it syncs it: the entries stay in the manifest only.
            if Config::from(state.include_obsidian_config) == Config::Left
                && in_editor_config(&entry.path)
            {
                continue;
            }
            let keep_old =
                state.held.contains_key(&entry.path) || is_covered(&skipped, &entry.path);
            if keep_old {
                if let Some(old) = state.files.get(&entry.path) {
                    files.insert(entry.path.clone(), old.clone());
                }
            } else {
                files.insert(
                    entry.path.clone(),
                    Base {
                        sha256: entry.sha256.clone(),
                        size: entry.size,
                    },
                );
            }
        }
        // A file the pod deleted while this folder could not be pulled into
        // stays recorded as synced, so the next pull deletes it here.
        for path in &plan.awaiting_pull {
            if let Some(old) = state.files.get(path) {
                files.insert(path.clone(), old.clone());
            }
        }
        state.files = files;
        state.revision = next.revision;
        state.manifest_etag = Some(new_etag);
        state.save(self.root)?;
        report.revision = next.revision;
        report.renamed.clone_from(&plan.renames);
        for (path, change) in &plan.changes {
            match change {
                Change::Add(_) | Change::Modify(_) => report.pushed.push(path.clone()),
                Change::Delete => report.removed.push(path.clone()),
            }
        }

        // Every blob this push relied on as already present must still be
        // there now that the manifest names it. The list is in the state, so
        // a push cut off here is finished by the next one.
        let named_next: BTreeSet<String> = next.files.iter().map(|e| e.pod.clone()).collect();
        self.verify_relied(&mut state, &named_next, &found, report)?;
        self.finish_pending_deletes(&mut state, report)
    }

    /// Round-trips the manifest through the reader's own check, so a push
    /// never publishes one that every device (this one included) would
    /// refuse: such a vault could not be pulled or repaired again.
    fn check_publishable(next: &Manifest) -> Result<(), CliError> {
        Manifest::parse(&next.to_bytes(), &next.vault)
            .map(|_| ())
            .map_err(|err| {
                CliError::Local(format!(
                "the manifest this push would publish is one a reader refuses ({err}); nothing \
                 was sent"
            ))
            })
    }

    /// Writes the manifest. A write whose outcome is not known (an error
    /// after the body was sent, a relayed 503, an answer with no tag) is
    /// settled by reading the manifest back: the pod's bytes are compared
    /// with what was sent, never assumed.
    fn publish(
        &self,
        bytes: &[u8],
        condition: ManifestCondition<'_>,
        report: &mut Report,
    ) -> Result<String, Unpublished> {
        let failure = match self.pod.put_manifest(bytes, condition) {
            Ok(Some(tag)) => return Ok(tag),
            Ok(None) => None,
            Err(WriteFailure::Precondition) => {
                return Err(Unpublished::Refused(precondition(
                    "another device pushed first, so nothing was published: run \
                     `stratum vault pull`, then push again",
                )))
            }
            Err(WriteFailure::TooLarge) => {
                return Err(Unpublished::Refused(CliError::Usage(format!(
                    "the node refused the manifest ({} bytes) as too large for one resource; \
                     nothing was published",
                    bytes.len()
                ))))
            }
            Err(WriteFailure::Failed(err)) => Some(err),
        };
        let unknown = |failure: Option<CliError>, why: &str| {
            Unpublished::Unknown(failure.unwrap_or_else(|| CliError::Protocol(why.to_owned())))
        };
        match self.pod.get_manifest() {
            Ok(Some(back)) if back.bytes == bytes => match back.etag {
                Some(tag) => {
                    if failure.is_some() {
                        report.notes.push(
                            "the manifest write was answered with an error, but the pod holds \
                             exactly the manifest that was sent: it is published"
                                .to_owned(),
                        );
                    }
                    Ok(tag)
                }
                None => Err(Unpublished::Unknown(CliError::Protocol(
                    "the pod answered no entity tag for the manifest, so the vault cannot be \
                     written conditionally"
                        .to_owned(),
                ))),
            },
            Ok(Some(back)) => {
                let unchanged = matches!(
                    condition,
                    ManifestCondition::IfMatch(tag) if back.etag.as_deref() == Some(tag)
                );
                if unchanged {
                    // The manifest is the one this push was based on: the
                    // write never arrived, and nothing was published.
                    report.notes.push(
                        "the manifest write did not arrive: the pod still holds the previous \
                         revision. Run the command again"
                            .to_owned(),
                    );
                    Err(unknown(
                        failure,
                        "the manifest write was not applied and the pod gave no reason",
                    ))
                } else {
                    Err(Unpublished::Unknown(precondition(
                        "the pod holds a different manifest now (another device pushed): run \
                         `stratum vault pull`, then push again",
                    )))
                }
            }
            Ok(None) | Err(_) => {
                report.notes.push(
                    "the manifest write ended without a clear answer and the pod could not be \
                     read back: whether it was published is not known. Run `stratum vault sync` \
                     again to settle it; nothing is deleted until the manifest has been read"
                        .to_owned(),
                );
                Err(unknown(
                    failure,
                    "the pod answered no entity tag and holds no manifest",
                ))
            }
        }
    }

    /// Makes sure `sha` is in the pod, writing it again from the folder if it
    /// is missing. The bytes come from `path` if it still has them, else from
    /// any file of the folder with the same digest.
    fn restore_blob(&self, sha: &str, path: &str, found: &Scan) -> Result<Repair, CliError> {
        if self.pod.has_blob(sha)? {
            return Ok(Repair::Present);
        }
        let candidates = std::iter::once(path).chain(
            found
                .files
                .iter()
                .filter(|(_, local)| local.sha256 == sha)
                .map(|(p, _)| p.as_str()),
        );
        for candidate in candidates {
            if let Ok(bytes) = read_checked(self.root, candidate, sha) {
                return match self.pod.put_blob(sha, &bytes) {
                    Ok(BlobPut::Created) => Ok(Repair::Written),
                    Ok(BlobPut::Existed) => Ok(Repair::Present),
                    Err(WriteFailure::Failed(err)) => Err(err),
                    Err(_) => Ok(Repair::Unavailable),
                };
            }
        }
        Ok(Repair::Unavailable)
    }

    /// Checks the blobs recorded in the state as relied on, for those the
    /// manifest `named` names, and writes again any that is missing. Blobs
    /// not named were never published and are forgotten.
    fn verify_relied(
        &self,
        state: &mut State,
        named: &BTreeSet<String>,
        found: &Scan,
        report: &mut Report,
    ) -> Result<(), CliError> {
        if state.relied.is_empty() {
            return Ok(());
        }
        let todo: Vec<(String, String)> = state
            .relied
            .iter()
            .filter(|(sha, _)| named.contains(*sha))
            .map(|(sha, path)| (sha.clone(), path.clone()))
            .collect();
        let mut result = Ok(());
        for (sha, path) in todo {
            match self.restore_blob(&sha, &path, found) {
                Ok(Repair::Present) => {}
                Ok(Repair::Written) => report.repaired.push(sha.clone()),
                Ok(Repair::Unavailable) => report.unrepaired.push(format!(
                    "blob {} is missing from the pod and no file here has its bytes",
                    &sha[..12]
                )),
                Err(err) => {
                    result = Err(err);
                    break;
                }
            }
            state.relied.remove(&sha);
        }
        if result.is_ok() {
            state.relied.clear();
        }
        state.save(self.root)?;
        result
    }

    /// Writes again every blob the pod's current manifest names that is
    /// missing from the pod, from the files of this folder that have the same
    /// digest. Changes neither the folder, the manifest nor the state.
    pub(crate) fn repair(&self, report: &mut Report) -> Result<(), CliError> {
        let state = self.open_state()?;
        let config = Config::from(state.include_obsidian_config);
        let Some((manifest, _)) = self.read_manifest()? else {
            report.notes.push("the pod holds no vault yet".to_owned());
            report.up_to_date = true;
            return Ok(());
        };
        report.revision = manifest.revision;
        let found =
            scan(self.root, config).map_err(|err| io_err("reading the folder", self.root, &err))?;
        report.skipped.clone_from(&found.skipped);
        let mut seen = BTreeSet::new();
        for entry in &manifest.files {
            // Entries this folder does not sync are another device's to repair.
            if config == Config::Left && in_editor_config(&entry.path) {
                continue;
            }
            if !seen.insert(entry.pod.as_str()) {
                continue;
            }
            match self.restore_blob(&entry.pod, &entry.path, &found)? {
                Repair::Present => {}
                Repair::Written => report.repaired.push(entry.pod.clone()),
                Repair::Unavailable => report.unrepaired.push(format!(
                    "{} (blob {}): missing from the pod and this folder does not hold those bytes",
                    entry.path,
                    &entry.pod[..12]
                )),
            }
        }
        report.up_to_date = report.repaired.is_empty() && report.unrepaired.is_empty();
        Ok(())
    }

    /// Sends one blob with `If-None-Match: *`; a blob already there is
    /// recorded in `relied` with a path that holds its bytes.
    fn upload(
        &self,
        path: &str,
        entry: &Entry,
        relied: &mut BTreeMap<String, String>,
    ) -> Result<(), String> {
        let bytes = read_checked(self.root, path, &entry.sha256)?;
        match self.pod.put_blob(&entry.sha256, &bytes) {
            Ok(BlobPut::Created) => Ok(()),
            Ok(BlobPut::Existed) => {
                relied.insert(entry.sha256.clone(), path.to_owned());
                Ok(())
            }
            Err(WriteFailure::TooLarge) => Err(format!(
                "the node refuses a body of {} bytes: it is over the node's limit on one write \
                 (limits.max_pod_body_bytes, 16 MiB unless the operator changed it)",
                entry.size
            )),
            Err(WriteFailure::Failed(err @ CliError::Unreachable { .. }))
                if entry.size > DEFAULT_NODE_BODY_LIMIT =>
            {
                Err(format!(
                    "the connection was reset while sending {} bytes, which is probably over the \
                     node's limit on one write (limits.max_pod_body_bytes, 16 MiB unless the \
                     operator changed it): {}",
                    entry.size,
                    sanitize(&err.to_string())
                ))
            }
            Err(WriteFailure::Precondition) => Err("the pod refused the write".to_owned()),
            Err(WriteFailure::Failed(err)) => Err(sanitize(&err.to_string())),
        }
    }

    /// The entity tag and the pod names of the manifest the pod holds now
    /// (none when there is no manifest).
    fn named_now(&self) -> Result<(Option<String>, BTreeSet<String>), CliError> {
        match self.pod.get_manifest()? {
            Some(fetched) => {
                let manifest = Manifest::parse(&fetched.bytes, &self.name).map_err(|err| {
                    CliError::Refused(format!(
                        "the pod's manifest is refused, so no blob is deleted: {err}"
                    ))
                })?;
                Ok((
                    fetched.etag,
                    manifest.files.into_iter().map(|e| e.pod).collect(),
                ))
            }
            None => Ok((None, BTreeSet::new())),
        }
    }

    /// Deletes the blobs recorded as superseded, dropping every blob the
    /// pod's manifest names.
    ///
    /// A delete cannot be taken back, and another device may push a
    /// manifest that names a blob (the same bytes under a new name) at any
    /// moment. So the manifest is read once for the list, and then before
    /// EACH delete its entity tag is compared with a `HEAD` (the body, up to
    /// 8 MiB, is read again only when the tag has changed, and the list is
    /// cut down again). That check comes after the blob's own `HEAD`, and
    /// the `DELETE` is sent once, never retried inside the client: a gate
    /// that rate-limits it makes the whole delete start again from its first
    /// look. What remains is the gap between the last look and the
    /// conditional `DELETE`: the client's pacing (120 ms), plus the
    /// `DELETE`'s own round trip (bounded by the client's response timeout),
    /// plus, when the tag had changed, the full read of a manifest of up to
    /// 8 MiB that comes first. It cannot be closed from the client, because
    /// the pod offers no delete that is conditional on another resource;
    /// `stratum vault repair` writes a blob lost in it back from any folder
    /// that holds its bytes.
    fn finish_pending_deletes(
        &self,
        state: &mut State,
        report: &mut Report,
    ) -> Result<(), CliError> {
        if state.pending_deletes.is_empty() {
            return Ok(());
        }
        let (tag, named) = self.named_now()?;
        state.pending_deletes.retain(|sha| !named.contains(sha));
        let todo: Vec<String> = state.pending_deletes.iter().cloned().collect();
        let mut result = Ok(());
        let known = std::cell::RefCell::new(tag);
        let pending = std::cell::RefCell::new(std::mem::take(&mut state.pending_deletes));
        for sha in todo {
            if !pending.borrow().contains(&sha) {
                continue;
            }
            let mut still_free = || -> Result<bool, CliError> {
                let now = self.pod.head_manifest()?;
                let unchanged = matches!(
                    &now,
                    Some(Head { etag: Some(tag) }) if known.borrow().as_deref() == Some(tag.as_str())
                );
                if !unchanged {
                    let (fresh, named) = self.named_now()?;
                    *known.borrow_mut() = fresh;
                    pending.borrow_mut().retain(|p| !named.contains(p));
                }
                Ok(pending.borrow().contains(&sha))
            };
            // A rate-limited delete starts again from its first look.
            let mut limited = 0;
            let outcome = loop {
                match self.pod.delete_blob(&sha, &mut still_free) {
                    Ok(DeleteOutcome::Busy { wait }) if limited < MAX_RATE_LIMITED => {
                        limited += 1;
                        std::thread::sleep(wait);
                    }
                    Ok(DeleteOutcome::Busy { .. }) => {
                        break Err(CliError::Local(
                            "the gate kept rate-limiting the delete of an old blob; it stays \
                             queued for the next run"
                                .to_owned(),
                        ))
                    }
                    other => break other,
                }
            };
            match outcome {
                Ok(deleted) => {
                    pending.borrow_mut().remove(&sha);
                    if deleted == DeleteOutcome::Deleted {
                        report.deleted_blobs += 1;
                    }
                }
                Err(err) => {
                    result = Err(err);
                    break;
                }
            }
        }
        state.pending_deletes = pending.into_inner();
        state.save(self.root)?;
        result
    }

    // ---------------------------------------------------------- status

    /// What a pull and a push would do. Writes nothing, to the folder or the pod.
    pub(crate) fn status(&self, report: &mut Report) -> Result<(), CliError> {
        report.dry_run = true;
        let state = self.open_state()?;
        let found = scan(self.root, Config::from(state.include_obsidian_config))
            .map_err(|err| io_err("reading the folder", self.root, &err))?;
        report.skipped.clone_from(&found.skipped);
        let skipped = found.skipped_paths();
        let Some((remote, etag)) = self.read_manifest()? else {
            report.notes.push(if state.revision > 0 {
                format!(
                    "the pod holds no manifest, but this folder last synced revision {}",
                    state.revision
                )
            } else {
                "the pod holds no vault yet; a push would create revision 1".to_owned()
            });
            let plan = plan_push(
                &state.files,
                &found.files,
                &skipped,
                &state.held,
                &Manifest::new(&self.name, 0, Vec::new()),
            );
            report.held = state
                .held
                .iter()
                .map(|(path, reason)| (path.clone(), reason.clone()))
                .collect();
            report.pushed = plan.changes.keys().cloned().collect();
            return Ok(());
        };
        self.check_revision(&state, &remote, etag.as_ref())?;
        report.revision = remote.revision;
        let mut held_now = state.clone();
        Self::release_held(&mut held_now, &remote);
        let pull = plan_pull(
            &state.files,
            &found.files,
            &skipped,
            &remote,
            Config::from(state.include_obsidian_config),
        );
        for (path, action) in &pull {
            match action {
                PullAction::Converge(_) | PullAction::KeepLocal => {}
                PullAction::Apply(_) | PullAction::RestoreRemote(_) => {
                    report.pulled.push(path.clone());
                }
                PullAction::Delete => report.deleted_locally.push(path.clone()),
                PullAction::Conflict { local_sha256, .. } => {
                    let saved = conflict_path(path, local_sha256)
                        .unwrap_or_else(|why| format!("(no name: {why})"));
                    report.conflicts.push((path.clone(), saved));
                }
                PullAction::Hold(reason) => report.held.push((path.clone(), reason.clone())),
            }
        }
        for (path, reason) in &held_now.held {
            if !report.held.iter().any(|(held, _)| held == path) {
                report.held.push((path.clone(), reason.clone()));
            }
        }
        if remote.revision == state.revision && etag == state.manifest_etag {
            let plan = plan_push(
                &state.files,
                &found.files,
                &skipped,
                &held_now.held,
                &remote,
            );
            for (path, change) in &plan.changes {
                match change {
                    Change::Add(_) | Change::Modify(_) => report.pushed.push(path.clone()),
                    Change::Delete => report.removed.push(path.clone()),
                }
            }
            report.renamed = plan.renames;
        } else {
            report
                .notes
                .push("the pod has a newer revision: pull before pushing".to_owned());
        }
        report.up_to_date = report.pulled.is_empty()
            && report.deleted_locally.is_empty()
            && report.pushed.is_empty()
            && report.removed.is_empty()
            && report.conflicts.is_empty();
        if !state.pending_deletes.is_empty() {
            report.notes.push(format!(
                "{} superseded blob(s) will be deleted by the next push",
                state.pending_deletes.len()
            ));
        }
        Ok(())
    }
}

/// Copies `from` to `to` and flushes `to` to disk, so a rename of it into the
/// folder never leaves a name pointing at bytes that were not written.
fn copy_durable(from: &Path, to: &Path) -> Result<(), std::io::Error> {
    fs::copy(from, to)?;
    fs::File::open(to)?.sync_all()
}

/// Reads `rel` under `root` without following a link, checking its digest.
fn read_checked(root: &Path, rel: &str, sha256: &str) -> Result<Vec<u8>, String> {
    let mut current = root.to_path_buf();
    for part in rel.split('/') {
        current.push(part);
        let meta =
            fs::symlink_metadata(&current).map_err(|err| format!("cannot read it: {err}"))?;
        if meta.file_type().is_symlink() {
            return Err("it is now a symbolic link".to_owned());
        }
    }
    let bytes = read_all(&current).map_err(|err| format!("cannot read it: {err}"))?;
    if sha256_hex(&bytes) != sha256 {
        return Err("it changed while the sync ran".to_owned());
    }
    Ok(bytes)
}

impl Session {
    fn vault_run(
        &self,
        target: &GateTarget,
        options: &VaultOptions,
        command: &str,
    ) -> Result<u8, CliError> {
        let key = self.key()?;
        let member = key.public().to_hex();
        let gate = GateClient::new(target.clone())?.with_busy_retries(*self.output());
        // Writes get a client that never sends a write again after a 503.
        let writer = GateClient::new(target.clone())?;
        let pod = GatePod::new(gate, writer, key, &options.name)?;
        let engine = Engine {
            pod: &pod,
            root: &options.dir,
            member,
            origin: target.origin().as_str(),
            name: options.name.clone(),
            include_obsidian_config: options.include_obsidian_config,
        };
        // Every command that changes the folder, the state or the pod holds
        // the lock for the whole command (a sync holds it across its pull
        // and its push); `status` reads only and takes none.
        let _lock = if command == "status" {
            None
        } else {
            Some(engine.lock()?)
        };
        let mut report = Report::default();
        let result = match command {
            "pull" => engine.pull(&mut report),
            "push" => engine.push(&mut report),
            "status" => engine.status(&mut report),
            "repair" => engine.repair(&mut report),
            _ => engine
                .pull(&mut report)
                .and_then(|()| engine.push(&mut report)),
        };
        // What was done before a failure is still worth saying.
        for line in report.lines() {
            self.output().note(&line)?;
        }
        result?;
        self.output().json(&report.json(command))?;
        self.output().line(&closing_line(&options.name, &report))?;
        if report.needs_attention() && command != "status" {
            return Ok(exit::VAULT_ATTENTION);
        }
        Ok(exit::OK)
    }

    /// `stratum vault pull <dir>`: applies the pod's current revision to the
    /// folder, keeping both versions of anything changed on both sides.
    /// Never writes to the pod.
    ///
    /// # Errors
    ///
    /// [`CliError::Usage`] for a folder or name that is refused, a revision
    /// that is incomplete or refused as hostile, and key, transport and
    /// server errors.
    pub fn vault_pull(&self, target: &GateTarget, options: &VaultOptions) -> Result<u8, CliError> {
        self.vault_run(target, options, "pull")
    }

    /// `stratum vault push <dir>`: publishes the folder's changes as a new
    /// revision (blobs first, the manifest last, all writes conditional).
    /// Refuses, with exit 31, when the pod holds a newer revision.
    ///
    /// # Errors
    ///
    /// As [`vault_pull`](Self::vault_pull); `precondition_failed` when
    /// another device pushed first.
    pub fn vault_push(&self, target: &GateTarget, options: &VaultOptions) -> Result<u8, CliError> {
        self.vault_run(target, options, "push")
    }

    /// `stratum vault sync <dir>`: a pull, then a push.
    ///
    /// # Errors
    ///
    /// As [`vault_pull`](Self::vault_pull) and [`vault_push`](Self::vault_push).
    pub fn vault_sync(&self, target: &GateTarget, options: &VaultOptions) -> Result<u8, CliError> {
        self.vault_run(target, options, "sync")
    }

    /// `stratum vault repair <dir>`: writes again any blob the pod's current
    /// manifest names that is missing from the pod, from the files of this
    /// folder that hold the same bytes. Changes neither the folder nor the
    /// manifest. Exit 69 when a blob cannot be repaired from this folder.
    ///
    /// # Errors
    ///
    /// As [`vault_pull`](Self::vault_pull).
    pub fn vault_repair(
        &self,
        target: &GateTarget,
        options: &VaultOptions,
    ) -> Result<u8, CliError> {
        self.vault_run(target, options, "repair")
    }

    /// `stratum vault status <dir>`: what a pull and a push would do. Writes
    /// nothing to the folder or the pod.
    ///
    /// # Errors
    ///
    /// As [`vault_pull`](Self::vault_pull).
    pub fn vault_status(
        &self,
        target: &GateTarget,
        options: &VaultOptions,
    ) -> Result<u8, CliError> {
        self.vault_run(target, options, "status")
    }
}
