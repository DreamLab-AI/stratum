//! `stratum export`: a walk of the caller's own pod into a `.tar.zst`
//! archive and a manifest beside it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read as _, Seek as _, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use serde_json::{json, Value as Json};
use sha2::{Digest as _, Sha256};
use stratum_node_core::{NostrSecretKey, PodPath, Sha256Digest, UnixTime};

use crate::client::{self, MAX_RESPONSE_BYTES};
use crate::error::CliError;
use crate::exit;
use crate::gate::{self, GateClient, Head, Request, Route, ANY, LD_JSON, MAX_LISTING_BYTES};
use crate::listing::{self, Child};
use crate::origin::GateTarget;
use crate::output::sanitize;
use crate::session::Session;

/// The most entries an export holds before it stops: containers, resources
/// and ACLs together.
pub const MAX_EXPORT_ENTRIES: u64 = 100_000;

/// The most bytes of resource content an export holds before it stops:
/// 64 GiB.
pub const MAX_EXPORT_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// The `format` member of an export manifest.
pub const MANIFEST_FORMAT: &str = "stratum-pod-export";

/// The `format_version` member of an export manifest.
pub const MANIFEST_FORMAT_VERSION: u64 = 1;

/// The suffix appended to the archive's file name for the manifest.
pub const MANIFEST_SUFFIX: &str = ".manifest.json";

/// The zstd compression level: the library's default trade-off.
const ZSTD_LEVEL: i32 = 3;

/// Options for [`Session::export`].
#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    /// The archive to write (`-o`), conventionally `<name>.tar.zst`. The
    /// manifest is written beside it as `<archive>.manifest.json`.
    pub output: PathBuf,
    /// Replace an existing archive and manifest (`--force`).
    pub force: bool,
}

/// What an archived entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Container,
    Resource,
    Acl,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Resource => "resource",
            Self::Acl => "acl",
        }
    }
}

/// Why an entry is being fetched, which decides what a 404 means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reason {
    /// It was named in a listing: a 404 means it vanished.
    Listed,
    /// It is the ACL beside a container or resource: a 404 means there is
    /// none.
    Beside,
}

/// One archived entry.
#[derive(Debug, Clone)]
struct Entry {
    path: PodPath,
    kind: Kind,
    size: u64,
    sha256: Option<Sha256Digest>,
    content_type: Option<String>,
    etag: Option<String>,
}

impl Entry {
    fn to_json(&self) -> Json {
        json!({
            "path": self.path,
            "archive_path": archive_path(&self.path),
            "kind": self.kind.as_str(),
            "size": self.size,
            "sha256": self.sha256,
            "content_type": self.content_type,
        })
    }
}

/// The archive path of a pod path: the path without its leading `/`, so
/// the archive unpacks to `pods/<pk>/…` and `pods/<pk>.acl`.
fn archive_path(path: &PodPath) -> &str {
    path.as_str().trim_start_matches('/')
}

/// The files an export writes, and the temporary names it writes them under.
#[derive(Debug)]
struct Targets {
    archive: PathBuf,
    manifest: PathBuf,
    directory: PathBuf,
    archive_temp: PathBuf,
    manifest_temp: PathBuf,
    spool: PathBuf,
}

impl Targets {
    fn new(archive: &Path) -> Result<Self, CliError> {
        let name = archive
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .ok_or_else(|| CliError::Usage("-o must name an archive file".to_owned()))?;
        let directory = match archive.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
            _ => PathBuf::from("."),
        };
        let tag = hex::encode(&client::random_32()?[..6]);
        let mut manifest = archive.as_os_str().to_owned();
        manifest.push(MANIFEST_SUFFIX);
        Ok(Self {
            archive: archive.to_owned(),
            manifest: PathBuf::from(manifest),
            archive_temp: directory.join(format!(".{name}.partial-{tag}")),
            manifest_temp: directory.join(format!(".{name}.manifest-{tag}")),
            spool: directory.join(format!(".{name}.spool-{tag}")),
            directory,
        })
    }
}

/// Removes the temporary files of an export that did not finish.
#[derive(Debug, Default)]
struct Cleanup(Vec<PathBuf>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for path in &self.0 {
            // Best effort: these are our own temporary files.
            let _removed = fs::remove_file(path);
        }
    }
}

/// How a temporary file is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Written only: the archive and the manifest.
    Write,
    /// Written and read back: the spool.
    ReadWrite,
}

/// Creates a new `0600` file; an existing one is never opened.
fn create_private(path: &Path, access: Access) -> Result<File, CliError> {
    OpenOptions::new()
        .read(access == Access::ReadWrite)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|err| CliError::Local(format!("creating {} failed: {err}", path.display())))
}

/// A writer that hashes and counts what passes through it.
struct Hashing<W> {
    inner: W,
    hasher: Sha256,
    size: u64,
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hasher.update(&buf[..written]);
        self.size = self
            .size
            .saturating_add(u64::try_from(written).unwrap_or(u64::MAX));
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// The archive being written.
type Archive = tar::Builder<zstd::stream::write::Encoder<'static, Hashing<BufWriter<File>>>>;

/// Something listed that the walk did not follow.
#[derive(Debug, Clone)]
struct Skipped {
    listed_in: Option<PodPath>,
    id: String,
    reason: String,
}

/// The state of one walk.
struct Walk<'a> {
    gate: GateClient,
    key: &'a NostrSecretKey,
    root: PodPath,
    archive: Archive,
    spool: File,
    created_at: UnixTime,
    entries: Vec<Entry>,
    visited: BTreeSet<PodPath>,
    listings: BTreeMap<PodPath, BTreeSet<PodPath>>,
    skipped: Vec<Skipped>,
    vanished: Vec<PodPath>,
    changed: Vec<(PodPath, String)>,
    unverified: Vec<(PodPath, u16)>,
    total_bytes: u64,
}

impl Walk<'_> {
    /// Walks the pod breadth first from its root.
    fn run(&mut self) -> Result<(), CliError> {
        let root = self.root.clone();
        let root_acl = root
            .acl_path()
            .ok_or_else(|| CliError::Local("the pod root has no ACL path".to_owned()))?;
        self.visited.insert(root.clone());
        self.visited.insert(root_acl.clone());
        self.fetch(&root_acl, Reason::Beside, None)?;
        let mut queue = VecDeque::from([root.clone()]);
        while let Some(container) = queue.pop_front() {
            let Some(children) = self.list(&container)? else {
                continue;
            };
            self.add_container(&container)?;
            if container != root {
                if let Some(acl) = container.acl_path() {
                    if self.visited.insert(acl.clone()) {
                        self.fetch(&acl, Reason::Beside, Some(&container))?;
                    }
                }
            }
            let mut accepted = BTreeSet::new();
            for child in children {
                let path = match child {
                    Child::Accepted(path) => path,
                    Child::Refused { id, reason } => {
                        self.skipped.push(Skipped {
                            listed_in: Some(container.clone()),
                            id,
                            reason,
                        });
                        continue;
                    }
                };
                accepted.insert(path.clone());
                if !self.visited.insert(path.clone()) {
                    continue;
                }
                if path.is_container() {
                    queue.push_back(path);
                    continue;
                }
                let present = self.fetch(&path, Reason::Listed, Some(&container))?;
                if present {
                    if let Some(acl) = path.acl_path() {
                        if self.visited.insert(acl.clone()) {
                            self.fetch(&acl, Reason::Beside, Some(&container))?;
                        }
                    }
                }
            }
            self.listings.insert(container, accepted);
        }
        Ok(())
    }

    /// Reads a container's listing; `None` when it vanished or redirected.
    fn list(&mut self, container: &PodPath) -> Result<Option<Vec<Child>>, CliError> {
        let response = self.gate.fetch(
            &Request::new("GET", container.as_str(), LD_JSON),
            Some(self.key),
            MAX_LISTING_BYTES,
        )?;
        let head = &response.head;
        if head.is_success() {
            let origin = self.gate.target().origin().clone();
            return listing::children(&origin, container, &response.body).map(Some);
        }
        if *container == self.root {
            return Err(response.into_error(Route::Pod));
        }
        if head.status == 404 {
            self.vanished.push(container.clone());
            return Ok(None);
        }
        if head.is_redirect() {
            self.skip_redirect(container, None);
            return Ok(None);
        }
        Err(response.into_error(Route::Pod))
    }

    /// Records a redirect, which is never followed.
    fn skip_redirect(&mut self, path: &PodPath, listed_in: Option<&PodPath>) {
        self.skipped.push(Skipped {
            listed_in: listed_in.cloned(),
            id: path.to_string(),
            reason: "answered with a redirect, which is not followed".to_owned(),
        });
    }

    /// Refuses one more entry when the archive already holds the most.
    fn count_entry(&self) -> Result<(), CliError> {
        check_entry_limit(u64::try_from(self.entries.len()).unwrap_or(u64::MAX))
    }

    /// Adds a container's directory entry.
    fn add_container(&mut self, container: &PodPath) -> Result<(), CliError> {
        self.count_entry()?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o700);
        header.set_mtime(self.created_at.as_secs());
        self.archive
            .append_data(&mut header, archive_path(container), io::empty())
            .map_err(|err| archive_error(&err))?;
        self.entries.push(Entry {
            path: container.clone(),
            kind: Kind::Container,
            size: 0,
            sha256: None,
            content_type: None,
            etag: None,
        });
        Ok(())
    }

    /// Fetches a resource or ACL into the archive. Returns `false` when it
    /// is absent (a 404) or was skipped.
    fn fetch(
        &mut self,
        path: &PodPath,
        reason: Reason,
        listed_in: Option<&PodPath>,
    ) -> Result<bool, CliError> {
        self.count_entry()?;
        self.spool
            .set_len(0)
            .and_then(|()| self.spool.seek(SeekFrom::Start(0)).map(drop))
            .map_err(|err| spool_error(&err))?;
        let request = Request::new("GET", path.as_str(), ANY);
        let (head, outcome) = {
            let mut sink = BufWriter::new(&self.spool);
            let result =
                self.gate
                    .stream(&request, self.key, &mut sink, gate::MAX_RESOURCE_BYTES)?;
            sink.flush().map_err(|err| spool_error(&err))?;
            result
        };
        let streamed = match outcome {
            Ok(streamed) => streamed,
            Err(body) => {
                if head.status == 404 {
                    if reason == Reason::Listed {
                        self.vanished.push(path.clone());
                    }
                    return Ok(false);
                }
                if head.is_redirect() {
                    self.skip_redirect(path, listed_in);
                    return Ok(false);
                }
                return Err(gate::error_from(&head, &body, Route::Pod));
            }
        };
        self.total_bytes = self.total_bytes.saturating_add(streamed.size);
        check_byte_limit(self.total_bytes)?;
        if let Some(tag) = head.etag.as_deref().and_then(sha256_tag) {
            if tag != streamed.sha256 {
                self.changed.push((
                    path.clone(),
                    "the bytes received do not match the entity tag sent with them".to_owned(),
                ));
            }
        }
        self.spool
            .seek(SeekFrom::Start(0))
            .map_err(|err| spool_error(&err))?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(streamed.size);
        header.set_mode(0o600);
        header.set_mtime(self.created_at.as_secs());
        self.archive
            .append_data(
                &mut header,
                archive_path(path),
                (&self.spool).take(streamed.size),
            )
            .map_err(|err| archive_error(&err))?;
        let kind = if path.acl_path().is_none() {
            Kind::Acl
        } else {
            Kind::Resource
        };
        self.entries.push(Entry {
            path: path.clone(),
            kind,
            size: streamed.size,
            sha256: Some(streamed.sha256),
            content_type: head.content_type.as_deref().map(sanitize),
            etag: head.etag,
        });
        Ok(true)
    }

    /// After the walk: asks again for every resource's entity tag and every
    /// container's listing, and records what changed or vanished meanwhile.
    fn verify(&mut self) -> Result<(), CliError> {
        let files: Vec<Entry> = self
            .entries
            .iter()
            .filter(|entry| entry.kind != Kind::Container)
            .cloned()
            .collect();
        for entry in files {
            let response = self.gate.fetch(
                &Request::new("HEAD", entry.path.as_str(), ANY),
                Some(self.key),
                MAX_RESPONSE_BYTES,
            )?;
            let head: &Head = &response.head;
            if head.status == 404 {
                self.vanished.push(entry.path.clone());
            } else if head.is_success() {
                if let Some(now) = &head.etag {
                    let before = entry.etag.as_deref().and_then(sha256_tag).or(entry.sha256);
                    let differs = match (sha256_tag(now), before) {
                        (Some(now), Some(before)) => now != before,
                        _ => entry.etag.as_deref() != Some(now.as_str()),
                    };
                    if differs {
                        self.changed.push((
                            entry.path.clone(),
                            "its entity tag changed during the export".to_owned(),
                        ));
                    }
                }
            } else {
                self.unverified.push((entry.path.clone(), head.status));
            }
        }
        let listings = std::mem::take(&mut self.listings);
        for (container, before) in &listings {
            let response = self.gate.fetch(
                &Request::new("GET", container.as_str(), LD_JSON),
                Some(self.key),
                MAX_LISTING_BYTES,
            )?;
            if response.head.status == 404 {
                self.vanished.push(container.clone());
                continue;
            }
            if !response.head.is_success() {
                self.unverified
                    .push((container.clone(), response.head.status));
                continue;
            }
            let origin = self.gate.target().origin().clone();
            let now: BTreeSet<PodPath> = listing::children(&origin, container, &response.body)?
                .into_iter()
                .filter_map(|child| match child {
                    Child::Accepted(path) => Some(path),
                    Child::Refused { .. } => None,
                })
                .collect();
            if now != *before {
                self.changed.push((
                    container.clone(),
                    "its listing changed during the export".to_owned(),
                ));
            }
        }
        self.listings = listings;
        Ok(())
    }
}

/// Refuses another entry when `held` entries are already archived.
fn check_entry_limit(held: u64) -> Result<(), CliError> {
    if held >= MAX_EXPORT_ENTRIES {
        return Err(CliError::Local(format!(
            "export stopped: the pod holds more than {MAX_EXPORT_ENTRIES} entries; \
             nothing was written"
        )));
    }
    Ok(())
}

/// Refuses a walk whose content has grown to `total` bytes, past the limit.
fn check_byte_limit(total: u64) -> Result<(), CliError> {
    if total > MAX_EXPORT_BYTES {
        return Err(CliError::Local(format!(
            "export stopped: the pod holds more than {MAX_EXPORT_BYTES} bytes (64 GiB); \
             nothing was written"
        )));
    }
    Ok(())
}

/// Reads an entity tag that is the quoted SHA-256 of the body, as the pod
/// server sends; `None` for any other tag.
fn sha256_tag(etag: &str) -> Option<Sha256Digest> {
    let tag = etag.strip_prefix("W/").unwrap_or(etag);
    tag.strip_prefix('"')?.strip_suffix('"')?.parse().ok()
}

/// Maps a failure to write the archive.
fn archive_error(err: &io::Error) -> CliError {
    CliError::Local(format!("writing the archive failed: {err}"))
}

/// Maps a failure of the spool file.
fn spool_error(err: &io::Error) -> CliError {
    CliError::Local(format!("the export's temporary file failed: {err}"))
}

/// Refuses an existing file.
fn check_absent(path: &Path) -> Result<(), CliError> {
    if fs::symlink_metadata(path).is_ok() {
        return Err(CliError::Local(format!(
            "{} already exists; pass --force to replace it",
            path.display()
        )));
    }
    Ok(())
}

/// What a finished walk found, for the manifest and the report.
#[derive(Debug)]
struct Findings {
    root: PodPath,
    entries: Vec<Entry>,
    skipped: Vec<Skipped>,
    vanished: Vec<PodPath>,
    changed: Vec<(PodPath, String)>,
    unverified: Vec<(PodPath, u16)>,
    total_bytes: u64,
}

impl Findings {
    /// Splits a finished walk into the archive and what it found.
    fn from_walk(walk: Walk<'_>) -> (Archive, Self) {
        let findings = Self {
            root: walk.root,
            entries: walk.entries,
            skipped: walk.skipped,
            vanished: walk.vanished,
            changed: walk.changed,
            unverified: walk.unverified,
            total_bytes: walk.total_bytes,
        };
        (walk.archive, findings)
    }

    /// The ACLs that exist.
    fn acls(&self) -> Vec<&PodPath> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == Kind::Acl)
            .map(|entry| &entry.path)
            .collect()
    }

    /// Returns `true` when nothing changed, vanished or was skipped.
    fn is_complete(&self) -> bool {
        self.changed.is_empty() && self.vanished.is_empty() && self.skipped.is_empty()
    }

    /// The members the manifest and the report share.
    fn json_members(&self) -> serde_json::Map<String, Json> {
        let mut map = serde_json::Map::new();
        map.insert("total_bytes".to_owned(), json!(self.total_bytes));
        map.insert("acls".to_owned(), json!(self.acls()));
        map.insert(
            "changed".to_owned(),
            self.changed
                .iter()
                .map(|(path, why)| json!({"path": path, "reason": why}))
                .collect(),
        );
        map.insert("vanished".to_owned(), json!(self.vanished));
        map.insert(
            "skipped".to_owned(),
            self.skipped
                .iter()
                .map(|s| json!({"listed_in": s.listed_in, "id": s.id, "reason": s.reason}))
                .collect(),
        );
        map.insert(
            "unverified".to_owned(),
            self.unverified
                .iter()
                .map(|(path, status)| json!({"path": path, "status": status}))
                .collect(),
        );
        map
    }
}

/// Finishes the tar stream and the zstd frame, syncs the file, and returns
/// the archive's size and SHA-256.
fn finish_archive(archive: Archive) -> Result<(u64, Sha256Digest), CliError> {
    let encoder = archive.into_inner().map_err(|err| archive_error(&err))?;
    let mut hashing = encoder.finish().map_err(|err| archive_error(&err))?;
    hashing.flush().map_err(|err| archive_error(&err))?;
    let size = hashing.size;
    let digest: [u8; 32] = hashing.hasher.finalize().into();
    let file = hashing
        .inner
        .into_inner()
        .map_err(|err| archive_error(err.error()))?;
    file.sync_all().map_err(|err| archive_error(&err))?;
    Ok((size, Sha256Digest::from_bytes(digest)))
}

/// Writes the manifest under its temporary name, then renames the archive
/// and the manifest into place and syncs the directory.
fn install(targets: &Targets, manifest: &Json, cleanup: &mut Cleanup) -> Result<(), CliError> {
    let mut text = serde_json::to_vec_pretty(manifest)
        .map_err(|err| CliError::Local(format!("encoding the manifest failed: {err}")))?;
    text.push(b'\n');
    let mut file = create_private(&targets.manifest_temp, Access::Write)?;
    cleanup.0.push(targets.manifest_temp.clone());
    file.write_all(&text)
        .and_then(|()| file.sync_all())
        .map_err(|err| CliError::Local(format!("writing the manifest failed: {err}")))?;
    drop(file);
    fs::rename(&targets.archive_temp, &targets.archive).map_err(|err| {
        CliError::Local(format!(
            "moving the archive into place at {} failed: {err}",
            targets.archive.display()
        ))
    })?;
    fs::rename(&targets.manifest_temp, &targets.manifest).map_err(|err| {
        CliError::Local(format!(
            "moving the manifest into place at {} failed: {err}",
            targets.manifest.display()
        ))
    })?;
    File::open(&targets.directory)
        .and_then(|dir| dir.sync_all())
        .map_err(|err| {
            CliError::Local(format!(
                "the archive is in place, but syncing {} failed: {err}",
                targets.directory.display()
            ))
        })
}

impl Session {
    /// `stratum export -o <archive.tar.zst> [--force]`: walks the caller's
    /// own pod over signed requests and writes it as a tar archive
    /// compressed with zstd, with a manifest beside it.
    ///
    /// The walk starts at the pod root `/pods/<pk>/` and fetches the root
    /// ACL `/pods/<pk>.acl`. Each child a listing names under `ldp:contains`
    /// is resolved against the listing's own address and followed only if
    /// the result is on the canonical origin, parses as a pod path under the
    /// Step 2 rules, is in the caller's own pod and lies under the container
    /// listed; anything else is skipped and reported. Redirects are never
    /// followed. For every container and resource the ACL beside it is
    /// asked for (a 404 means none). No entry is fetched twice.
    ///
    /// The archive holds `pods/<pk>/…` (containers as directories) and
    /// `pods/<pk>.acl`, so it unpacks to the bytes that were written. The
    /// manifest, `<archive>.manifest.json`, lists every entry's path, kind,
    /// size, SHA-256 and content type, which ACLs exist, the archive's own
    /// size and SHA-256, and what was skipped. The export is not a snapshot:
    /// after the walk each resource's entity tag and each container's
    /// listing is asked for again, and entries that changed or vanished are
    /// reported. The walk stops with an error at 100,000 entries or 64 GiB.
    ///
    /// Both files are written under temporary names in the target directory
    /// (mode `0600`) and renamed into place only once complete; an existing
    /// archive or manifest is replaced only with `force`.
    ///
    /// # Errors
    ///
    /// [`CliError::Local`] when a target exists without `force`, a limit is
    /// reached or a file cannot be written; [`CliError::ExportIncomplete`]
    /// (after both files are written) when anything changed, vanished or
    /// was skipped; and key, transport and server errors.
    pub fn export(&self, target: &GateTarget, options: &ExportOptions) -> Result<u8, CliError> {
        let key = self.key()?;
        let me = key.public();
        let targets = Targets::new(&options.output)?;
        if !options.force {
            check_absent(&targets.archive)?;
            check_absent(&targets.manifest)?;
        }

        let mut cleanup = Cleanup::default();
        let archive_file = create_private(&targets.archive_temp, Access::Write)?;
        cleanup.0.push(targets.archive_temp.clone());
        let spool = create_private(&targets.spool, Access::ReadWrite)?;
        cleanup.0.push(targets.spool.clone());
        let encoder = zstd::stream::write::Encoder::new(
            Hashing {
                inner: BufWriter::new(archive_file),
                hasher: Sha256::new(),
                size: 0,
            },
            ZSTD_LEVEL,
        )
        .map_err(|err| archive_error(&err))?;
        let created_at = client::now()?;
        let mut walk = Walk {
            gate: GateClient::new(target.clone()).with_busy_retries(*self.output()),
            key: &key,
            root: PodPath::pod_root(&me),
            archive: tar::Builder::new(encoder),
            spool,
            created_at,
            entries: Vec::new(),
            visited: BTreeSet::new(),
            listings: BTreeMap::new(),
            skipped: Vec::new(),
            vanished: Vec::new(),
            changed: Vec::new(),
            unverified: Vec::new(),
            total_bytes: 0,
        };
        self.output()
            .note(&format!("exporting {} from {}", walk.root, target.origin()))?;
        walk.run()?;
        walk.verify()?;
        let (archive, findings) = Findings::from_walk(walk);
        let (archive_size, archive_sha256) = finish_archive(archive)?;

        let archive_name = targets
            .archive
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut manifest = json!({
            "format": MANIFEST_FORMAT,
            "format_version": MANIFEST_FORMAT_VERSION,
            "origin": target.origin().as_str(),
            "owner": me,
            "pod_root": findings.root,
            "created_at": created_at,
            "archive": {"name": archive_name, "size": archive_size, "sha256": archive_sha256},
            "entries": findings.entries.iter().map(Entry::to_json).collect::<Vec<_>>(),
        });
        if let Json::Object(map) = &mut manifest {
            map.extend(findings.json_members());
        }
        install(&targets, &manifest, &mut cleanup)?;
        drop(cleanup);
        self.report_export(&targets, archive_size, archive_sha256, &findings)
    }

    /// Prints what an export wrote and found.
    fn report_export(
        &self,
        targets: &Targets,
        archive_size: u64,
        archive_sha256: Sha256Digest,
        findings: &Findings,
    ) -> Result<u8, CliError> {
        let mut report = json!({
            "archive": targets.archive.display().to_string(),
            "manifest": targets.manifest.display().to_string(),
            "archive_size": archive_size,
            "archive_sha256": archive_sha256,
            "entries": findings.entries.len(),
        });
        if let Json::Object(map) = &mut report {
            map.extend(findings.json_members());
        }
        self.output().json(&report)?;
        self.output().line(&format!(
            "archive: {} ({archive_size} bytes, sha256 {archive_sha256})",
            targets.archive.display()
        ))?;
        self.output()
            .line(&format!("manifest: {}", targets.manifest.display()))?;
        self.output().line(&format!(
            "entries: {} ({} bytes of content, {} ACLs)",
            findings.entries.len(),
            findings.total_bytes,
            findings.acls().len()
        ))?;
        for (path, why) in &findings.changed {
            self.output().line(&format!("changed: {path}: {why}"))?;
        }
        for path in &findings.vanished {
            self.output().line(&format!("vanished: {path}"))?;
        }
        for s in &findings.skipped {
            let place = s
                .listed_in
                .as_ref()
                .map(|p| format!(" (listed in {p})"))
                .unwrap_or_default();
            self.output()
                .line(&format!("skipped: {:?}{place}: {}", s.id, s.reason))?;
        }
        for (path, status) in &findings.unverified {
            self.output()
                .line(&format!("not rechecked: {path}: HTTP {status}"))?;
        }
        if findings.is_complete() {
            return Ok(exit::OK);
        }
        Err(CliError::ExportIncomplete(format!(
            "the archive is written, but {} entries changed, {} vanished and {} listed children \
             were skipped during the walk; the manifest lists them",
            findings.changed.len(),
            findings.vanished.len(),
            findings.skipped.len()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_tags_are_read_as_quoted_digests() {
        let hex = "ab".repeat(32);
        let digest: Sha256Digest = hex.parse().expect("digest");
        assert_eq!(sha256_tag(&format!("\"{hex}\"")), Some(digest));
        assert_eq!(sha256_tag(&format!("W/\"{hex}\"")), Some(digest));
        assert_eq!(sha256_tag(&hex), None);
        assert_eq!(sha256_tag("\"abc\""), None);
    }

    #[test]
    fn the_walk_stops_at_the_limits() {
        assert!(check_entry_limit(MAX_EXPORT_ENTRIES - 1).is_ok());
        let err = check_entry_limit(MAX_EXPORT_ENTRIES).expect_err("the 100,001st entry");
        assert!(err.to_string().contains("100000 entries"), "{err}");
        assert!(check_byte_limit(MAX_EXPORT_BYTES).is_ok());
        let err = check_byte_limit(MAX_EXPORT_BYTES + 1).expect_err("one byte over 64 GiB");
        assert!(err.to_string().contains("64 GiB"), "{err}");
        assert_eq!(err.exit_code(), exit::FAILURE);
    }

    #[test]
    fn targets_sit_beside_the_archive() {
        let targets = Targets::new(Path::new("out/pod.tar.zst")).expect("targets");
        assert_eq!(targets.manifest, Path::new("out/pod.tar.zst.manifest.json"));
        assert_eq!(targets.directory, Path::new("out"));
        assert!(targets
            .archive_temp
            .to_string_lossy()
            .starts_with("out/.pod.tar.zst.partial-"));
        let bare = Targets::new(Path::new("pod.tar.zst")).expect("targets");
        assert_eq!(bare.directory, Path::new("."));
    }
}
