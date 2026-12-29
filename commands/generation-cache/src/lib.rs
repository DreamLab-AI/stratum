//! A content-addressed cache and receipt ledger for files produced by generative models.
//!
//! # The problem
//!
//! Speech, music, image and video generators are often paid per call, not reproducible, or
//! both: the same text sent twice to a speech model can come back as two different takes.
//! Once a take has been reviewed and accepted, regenerating it costs money and can silently
//! change what was approved. This crate keys every generated file by the request that made
//! it, keeps the first complete take on disk, and records each generation call in an
//! append-only ledger. The cache therefore means "keep the take that was reviewed", not
//! "reproducible", and the misses in the ledger are the bill.
//!
//! # The key
//!
//! A [`Request`] is hashed as SHA-256 over the canonical JSON ([`canonical_json`]: object
//! keys sorted, no insignificant whitespace) of the document
//!
//! ```text
//! ["generation-request/1", provider, {"model": model, "weights": [sha256...]},
//!  params, [sha256 of each input file's bytes...], text-or-null]
//! ```
//!
//! Everything that can change the output must go into it: the provider, the model identity
//! and version, the SHA-256 of local weight files, every parameter including the seed, the
//! hash of each input file's *bytes* (not its name) in the order the generator consumes
//! them, and the text or prompt. Anything left out is a way for two different outputs to
//! share one key. The schema tag [`REQUEST_TAG`] opens the document, so a change of layout
//! changes every key.
//!
//! # On-disk layout
//!
//! [`Cache::in_root`] places the cache at `<root>/cache/generation/`. An entry lives at
//! `<root>/cache/generation/<aa>/<hash>/`, where `<aa>` is the first two hex digits of the
//! hash, and holds the output files plus `complete.json`:
//!
//! ```text
//! {"schema": "generation-complete/1", "request_sha256": "<hash>",
//!  "request": <the request document>, "outputs": {"<name>": "<sha256>", ...}}
//! ```
//!
//! # Completeness and verification
//!
//! [`Cache::store`] writes the outputs and then `complete.json` into a hidden staging
//! directory beside the entry, and renames that directory into place. A crash therefore
//! never leaves a complete-looking partial entry. [`Cache::lookup`] returns
//! [`Lookup::Hit`] only when `complete.json` parses, names this request, its stored request
//! document hashes to the key, it lists at least one output, and every listed output exists
//! with exactly the listed SHA-256. Any other entry is [`Lookup::Stale`] (with the reason),
//! which callers treat as a miss; the next `store` replaces it.
//!
//! Verification catches accidental damage: a truncated write, an edited output, a missing
//! file. It is not an integrity boundary against someone who can write to the cache, who
//! can rewrite an output and its digest together.
//!
//! # Concurrency
//!
//! The first complete take wins. When `store` finds a verified entry for the same request,
//! whether it was there before or another writer's rename landed first, it discards its own
//! outputs and returns the existing entry. Writers in one process and across processes use
//! distinct staging directories.
//!
//! What is *not* guaranteed:
//!
//! - Two concurrent misses for one request both call the generator and both pay; the cache
//!   decides which take is kept, it does not deduplicate the calls. There is no lock.
//! - The `store` command line appends a `miss` receipt line even when its own take was
//!   dropped, because the call was made; that line's `output_sha256` is the kept take's.
//! - Replacing a *stale* entry is not atomic: if two writers both find the same stale entry,
//!   the later one can remove the earlier one's fresh take and publish its own. First take
//!   wins holds when the first take lands where there was no entry or a verified one.
//! - A writer that is killed leaves its staging directory (`.<hash>.tmp-<pid>-<n>`) in the
//!   bucket. Nothing clears it unless a later writer takes the same name; it is never read
//!   as an entry.
//!
//! # The ledger
//!
//! [`append_receipt`] adds one JSON line ([`ReceiptLine`]) per request to a JSONL file,
//! conventionally [`RECEIPT_FILE`] in the root. [`ledger_spend`] sums the recorded cloud
//! misses for a provider, and [`Tally`] counts hits and misses for a run's closing line.
//!
//! A ledger is only ever appended to, and only when it is one: [`append_receipt`] creates
//! the file when it is absent and otherwise requires a regular file, reached by a name that
//! is not a symbolic link, with a single hard link, in which every non-blank line parses as
//! a [`ReceiptLine`]. Anything else is refused with an error that names the path, and is
//! left untouched. A path with `cache/generation` among its directories is refused as
//! well: a ledger inside a cache could sit in an entry's place and be removed with it.
//!
//! The whole ledger is read, in a stream, each time a line is appended (about a third of a
//! second per 100 MB). Writers in several processes may append at once, and may all start
//! on an absent ledger: one creates it and the others open that file.
//!
//! # Symbolic links and the root
//!
//! The cache never reads or writes through a symbolic link below its root. [`Cache`] opens
//! the root once per call and then opens `cache`, `generation`, the bucket `<aa>`, the entry
//! `<hash>` and the files inside the entry one path component at a time, relative to the
//! directory handle it already holds and without following links (`openat` with
//! `O_NOFOLLOW` on Unix; the handle-relative equivalent on Windows, both through the
//! [`cap-std`](https://crates.io/crates/cap-std) crate; run on Linux, and only
//! type-checked for Windows and macOS). A symbolic link at any of those
//! levels makes [`Cache::lookup`] and [`Cache::store`] fail with an error that names the
//! link; nothing is read, written or removed through it. A link swapped in after the check
//! fails the open instead of redirecting it. Levels the call does not touch (other buckets,
//! other entries) are not inspected.
//!
//! What the contract is, by entry point:
//!
//! - [`Cache::in_root`] takes any directory as the root; links in the path *to* the root
//!   are followed, since choosing the root is the caller's decision. Everything below it is
//!   held to the rule above.
//! - [`append_receipt`], [`ledger_spend`] and [`sha256_file`] take arbitrary paths, in or
//!   out of any root; the directory part is followed as given. `append_receipt` applies
//!   the ledger checks above to the file itself.
//! - [`Root::rel`] and [`Root::resolve`] are lexical: they refuse `..` and absolute paths
//!   outside the root, and do not look for links.
//! - [`run_cli`] confines every path to its root: each `FILE` it is given, the cache and
//!   the ledger are opened through one handle on the root, component by component, and a
//!   symbolic link at any level below the root is refused, wherever it points. One
//!   spelling is followed, as [`Root::rel`] describes: an absolute path that does not
//!   begin with the canonical root is canonicalised first and must then lie inside the
//!   root. `store` also refuses a ledger that is one of its own input or output files, or
//!   that lies at or below the cache directory.
//!
//! An entry that is itself a symbolic link, or whose `complete.json` or a listed output is
//! one, is an error and not [`Lookup::Stale`]: it is not replaced. A link put in place
//! while a call runs is refused too, but may be reported in the operating system's words
//! (`Too many levels of symbolic links`), with the path.
//!
//! Files are opened without waiting (`O_NONBLOCK` on Unix) and their type, identity and
//! link count are read from the open handle, so a FIFO or a device in a file's place is
//! refused and does not block the call.
//!
//! [`Entry::dir`] and [`Entry::path`] are plain paths. They were free of links when the
//! entry was verified; a caller that opens them later by name relies on nobody having
//! changed the cache in between.
//!
//! # Example
//!
//! ```
//! use generation_cache::{Cache, Lookup, Request};
//! use serde_json::json;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let root = std::env::temp_dir().join(format!("generation-cache-doc-{}", std::process::id()));
//! std::fs::create_dir_all(&root)?;
//! let cache = Cache::in_root(&root);
//!
//! let mut request = Request::new("pocket", "pocket-tts-1", json!({"voice": "alba", "seed": 1}));
//! request.text = Some("Hello.".to_owned());
//!
//! assert_eq!(cache.lookup(&request)?, Lookup::Miss);
//! // ... call the generator once, then keep its take:
//! let stored = cache.store(&request, &[("speech.wav", b"RIFF....".as_slice())])?;
//!
//! let Lookup::Hit(entry) = cache.lookup(&request)? else { panic!("expected a hit") };
//! assert_eq!(entry, stored);
//! assert_eq!(std::fs::read(entry.path("speech.wav"))?, b"RIFF....");
//!
//! std::fs::remove_dir_all(&root)?;
//! # Ok(())
//! # }
//! ```
//!
//! # Command line
//!
//! The `generation-cache` binary wraps [`run_cli`] with `key`, `lookup` and `store`
//! subcommands; see [`USAGE`]. Its root is `--root DIR`, else `$GENERATION_ROOT`
//! ([`ROOT_ENV`]), else the current directory, and every path it reads, writes or prints is
//! confined to that root ([`Root`]) and reached without following a symbolic link.
#![deny(missing_docs)]

mod args;
mod confine;
mod root;

pub use root::{ROOT_ENV, Root, resolve_root, take_root_option};

use confine::{Anchor, Child, FileId, Opened};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    error::Error,
    ffi::OsString,
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Schema tag that opens every request document, so a change of layout changes every key.
pub const REQUEST_TAG: &str = "generation-request/1";
/// Schema of `complete.json` inside a cache entry.
pub const COMPLETE_SCHEMA: &str = "generation-complete/1";
/// Default name of the receipt ledger inside the root.
pub const RECEIPT_FILE: &str = "generation-receipt.jsonl";

/// Lower-case hex SHA-256 of `bytes`.
///
/// ```
/// assert_eq!(
///     generation_cache::sha256_hex(b"abc"),
///     "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
/// );
/// ```
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Lower-case hex SHA-256 of a file, streamed so multi-gigabyte weights are not loaded whole.
///
/// `path` is opened as given, links included: this function is not confined to any root.
///
/// ```
/// let file = std::env::temp_dir().join(format!("generation-cache-doc-sha-{}", std::process::id()));
/// std::fs::write(&file, b"abc")?;
/// assert_eq!(generation_cache::sha256_file(&file)?, generation_cache::sha256_hex(b"abc"));
/// std::fs::remove_file(&file)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Fails, naming the path, when the file cannot be read or is not a regular file. A FIFO is
/// refused, not waited for.
pub fn sha256_file(path: &Path) -> Result<String> {
    let file = open_regular(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    sha256_reader(file).map_err(|e| format!("cannot read {}: {e}", path.display()).into())
}

/// Open the regular file `path`, links followed, and refuse anything else without waiting: a
/// plain open of a FIFO that nobody writes to would never return.
fn open_regular(path: &Path) -> std::io::Result<fs::File> {
    // The name first, because opening a device can have an effect; then what was opened.
    regular(&fs::metadata(path)?)?;
    open_unseen(path)
}

/// The open itself, for a name that may no longer be what it was.
fn open_unseen(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // The flag's type differs between platforms; it is a small positive constant on all.
        #[allow(clippy::unnecessary_cast, clippy::cast_possible_wrap)]
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    let file = options.read(true).open(path)?;
    regular(&file.metadata()?)?;
    Ok(file)
}

fn regular(meta: &fs::Metadata) -> std::io::Result<()> {
    if meta.is_file() {
        return Ok(());
    }
    Err(std::io::Error::new(
        ErrorKind::InvalidInput,
        "not a regular file",
    ))
}

/// Lower-case hex SHA-256 of everything `reader` yields, streamed.
fn sha256_reader(mut reader: impl Read) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Whether `text` is a 64-character lower-case or upper-case hex digest.
///
/// ```
/// use generation_cache::{is_sha256, sha256_hex};
/// assert!(is_sha256(&sha256_hex(b"x")));
/// assert!(!is_sha256("weights/model.safetensors"));
/// ```
#[must_use]
pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Write `value` as canonical JSON: object keys sorted, no insignificant whitespace.
fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String((*key).clone()).to_string());
                out.push(':');
                write_canonical(&map[*key], out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// Canonical JSON text of `value` (sorted keys, compact).
///
/// ```
/// use generation_cache::canonical_json;
/// let a = serde_json::json!({"b": 1, "a": [true, {"d": null, "c": "x"}]});
/// assert_eq!(canonical_json(&a), r#"{"a":[true,{"c":"x","d":null}],"b":1}"#);
/// ```
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

/// Everything that determines a generated asset.
///
/// ```
/// use generation_cache::{Request, sha256_hex};
/// let mut request = Request::new("comfyui", "sdxl-1.0", serde_json::json!({"seed": 7}));
/// request.input_sha256.push(sha256_hex(b"the reference image's bytes"));
/// request.text = Some("a prompt".to_owned());
/// assert_eq!(request.hash().len(), 64);
/// ```
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// Provider id, for example `pocket`, `comfyui` or `elevenlabs`.
    pub provider: String,
    /// Model id and version.
    pub model: String,
    /// SHA-256 of each weight file, when the model is a set of local weights.
    pub weights: Vec<String>,
    /// Parameters including the seed. Anything that changes the output belongs here.
    pub params: Value,
    /// SHA-256 of every input file's bytes, in the order the generator consumes them.
    pub input_sha256: Vec<String>,
    /// The spoken text or prompt, if the request has one.
    pub text: Option<String>,
}

impl Request {
    /// A request with no weights, inputs or text.
    #[must_use]
    pub fn new(provider: &str, model: &str, params: Value) -> Self {
        Self {
            provider: provider.to_owned(),
            model: model.to_owned(),
            weights: Vec::new(),
            params,
            input_sha256: Vec::new(),
            text: None,
        }
    }

    /// The document that is hashed; see the crate documentation for its layout.
    ///
    /// ```
    /// use generation_cache::{Request, canonical_json};
    /// let request = Request::new("pocket", "pocket-tts", serde_json::json!({"voice": "alba"}));
    /// assert_eq!(
    ///     canonical_json(&request.document()),
    ///     r#"["generation-request/1","pocket",{"model":"pocket-tts","weights":[]},{"voice":"alba"},[],null]"#
    /// );
    /// ```
    #[must_use]
    pub fn document(&self) -> Value {
        json!([
            REQUEST_TAG,
            self.provider,
            {"model": self.model, "weights": self.weights},
            self.params,
            self.input_sha256,
            self.text,
        ])
    }

    /// The request hash: SHA-256 of the canonical document.
    ///
    /// ```
    /// use serde_json::json;
    /// use generation_cache::Request;
    /// let a = Request::new("pocket", "pocket-tts", json!({"voice": "alba", "seed": 1}));
    /// let b = Request::new("pocket", "pocket-tts", json!({"seed": 1, "voice": "alba"}));
    /// let c = Request::new("pocket", "pocket-tts", json!({"voice": "alba", "seed": 2}));
    /// assert_eq!(a.hash(), b.hash());
    /// assert_ne!(a.hash(), c.hash());
    /// ```
    #[must_use]
    pub fn hash(&self) -> String {
        sha256_hex(canonical_json(&self.document()).as_bytes())
    }
}

/// Whether a request ran on local hardware or was sent to a remote service.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// A local service.
    Local,
    /// A remote, usually paid, API.
    Cloud,
}

/// Whether a request was served from the cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheState {
    /// Served from a verified cache entry; no generation call was made.
    Hit,
    /// A generation call was made.
    Miss,
}

/// A verified cache entry.
///
/// The paths are plain paths below the root the [`Cache`] was given. No level of them was
/// a symbolic link when the entry was verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The entry directory.
    pub dir: PathBuf,
    /// The request hash the entry answers.
    pub request_sha256: String,
    /// Output file name to SHA-256, in name order.
    pub outputs: BTreeMap<String, String>,
}

impl Entry {
    /// Path of an output file.
    #[must_use]
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

/// The result of looking a request up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// A complete entry whose output hashes were re-verified.
    Hit(Entry),
    /// Nothing is cached.
    Miss,
    /// An entry exists but failed verification; the reason is given. Treated as a miss.
    Stale(String),
}

/// The generation cache under a root directory.
///
/// See the crate documentation for the layout and for how symbolic links are refused.
#[derive(Clone, Debug)]
pub struct Cache {
    root: PathBuf,
    dir: PathBuf,
}

/// The directories between the root and the buckets.
const CACHE_LEVELS: [&str; 2] = ["cache", "generation"];
/// The marker file written last into an entry.
const COMPLETE_FILE: &str = "complete.json";

/// Distinguishes staging directories of writers in one process.
static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Cache {
    /// The cache at `<root>/cache/generation`. Nothing is created until the first store.
    ///
    /// `root` may be any directory; links in the path to it are followed. Below it, no
    /// level the cache touches may be a symbolic link.
    ///
    /// ```
    /// use generation_cache::{Cache, Request};
    /// let cache = Cache::in_root(std::path::Path::new("production"));
    /// let hash = Request::new("pocket", "pocket-tts-1", serde_json::json!({})).hash();
    /// assert!(cache.entry_dir(&hash).starts_with("production/cache/generation"));
    /// ```
    #[must_use]
    pub fn in_root(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            dir: root.join(CACHE_LEVELS[0]).join(CACHE_LEVELS[1]),
        }
    }

    /// Directory that holds (or would hold) the entry for `hash`.
    ///
    /// The path is only computed; nothing is opened.
    ///
    /// # Panics
    ///
    /// Panics when `hash` is shorter than two bytes or its first two bytes are not a
    /// character boundary. Every [`Request::hash`] is 64 hex digits.
    #[must_use]
    pub fn entry_dir(&self, hash: &str) -> PathBuf {
        self.dir.join(&hash[..2]).join(hash)
    }

    /// Look a request up, re-verifying every output hash.
    ///
    /// A missing entry is [`Lookup::Miss`] and a damaged one is [`Lookup::Stale`]; neither
    /// is an error.
    ///
    /// # Errors
    ///
    /// Fails, naming the path, when `cache`, `cache/generation`, the bucket, the entry,
    /// `complete.json` or a listed output is a symbolic link, when a level above the entry
    /// exists and is not a directory, or on an unexpected I/O error. Nothing is read
    /// through a link.
    pub fn lookup(&self, request: &Request) -> Result<Lookup> {
        match Anchor::ambient(&self.root)? {
            Some(root) => self.lookup_at(&root, request),
            None => Ok(Lookup::Miss),
        }
    }

    /// The open bucket directory for `hash` below `root`: `cache/generation/<aa>`.
    ///
    /// `None` when a level is absent and `create` is false. Fails when a level is a
    /// symbolic link or is not a directory.
    fn bucket(root: &Anchor, hash: &str, create: bool) -> Result<Option<Anchor>> {
        root.descend(&[CACHE_LEVELS[0], CACHE_LEVELS[1], &hash[..2]], create)
    }

    /// Fail when the cache below `root` reaches the entry for `hash` through a symbolic
    /// link at the cache, bucket or entry level. Nothing is created.
    pub(crate) fn refuse_links(root: &Anchor, hash: &str) -> Result<()> {
        if let Some(bucket) = Self::bucket(root, hash, false)? {
            bucket.dir(hash)?;
        }
        Ok(())
    }

    /// [`Cache::lookup`] below an already open root.
    pub(crate) fn lookup_at(&self, root: &Anchor, request: &Request) -> Result<Lookup> {
        let hash = request.hash();
        match Self::bucket(root, &hash, false)? {
            Some(bucket) => self.verify(&bucket, &hash),
            None => Ok(Lookup::Miss),
        }
    }

    /// Verify the entry for `hash` inside its open bucket.
    fn verify(&self, bucket: &Anchor, hash: &str) -> Result<Lookup> {
        let entry = match bucket.dir(hash)? {
            Child::Absent => return Ok(Lookup::Miss),
            Child::Other => return Ok(Lookup::Stale("entry is not a directory".into())),
            Child::Dir(entry) => entry,
        };
        let mut bytes = Vec::new();
        let read = match entry.open(COMPLETE_FILE)? {
            Opened::File(mut marker) => marker.file.read_to_end(&mut bytes).is_ok(),
            Opened::Absent | Opened::Other => false,
        };
        if !read {
            return Ok(Lookup::Stale("incomplete entry (no complete.json)".into()));
        }
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(Lookup::Stale("complete.json is not valid JSON".into()));
        };
        if value["schema"] != COMPLETE_SCHEMA || value["request_sha256"] != hash {
            return Ok(Lookup::Stale(
                "complete.json answers a different request".into(),
            ));
        }
        if sha256_hex(canonical_json(&value["request"]).as_bytes()) != hash {
            return Ok(Lookup::Stale(
                "stored request does not hash to the key".into(),
            ));
        }
        let Some(listed) = value["outputs"].as_object().filter(|o| !o.is_empty()) else {
            return Ok(Lookup::Stale("complete.json lists no outputs".into()));
        };
        let mut outputs = BTreeMap::new();
        for (name, digest) in listed {
            let Some(digest) = digest.as_str() else {
                return Ok(Lookup::Stale(format!("{name}: digest is not a string")));
            };
            if !valid_name(name) {
                return Ok(Lookup::Stale(format!("{name}: unsafe output name")));
            }
            let Opened::File(file) = entry.open(name)? else {
                return Ok(Lookup::Stale(format!("{name}: output file missing")));
            };
            match sha256_reader(file.file) {
                Ok(actual) if actual == digest => {
                    outputs.insert(name.clone(), actual);
                }
                Ok(_) => {
                    return Ok(Lookup::Stale(format!(
                        "{name}: bytes no longer match their hash"
                    )));
                }
                Err(_) => return Ok(Lookup::Stale(format!("{name}: output file unreadable"))),
            }
        }
        Ok(Lookup::Hit(Entry {
            dir: self.entry_dir(hash),
            request_sha256: hash.to_owned(),
            outputs,
        }))
    }

    /// Store outputs for a request and return the verified entry that is now cached.
    ///
    /// The entry is built in a sibling staging directory and renamed into place after
    /// `complete.json` is written, so a crash never leaves a complete-looking partial entry.
    /// If a verified entry for the request already exists, it is kept and returned and
    /// `outputs` are discarded (first take wins); a stale entry is replaced. Output names
    /// must be plain file names of ASCII letters, digits, `.`, `_` and `-`, not starting
    /// with `.` and not `complete.json`.
    ///
    /// The root is created when it does not exist, as are `cache`, `cache/generation` and
    /// the bucket. Every level is opened without following links, and the staging
    /// directory, the files in it and the final rename are all relative to the open bucket.
    ///
    /// # Errors
    ///
    /// Fails when there are no outputs, an output name is not allowed, or the disk refuses
    /// the write. Fails, naming the path and writing nothing through it, when `cache`,
    /// `cache/generation`, the bucket or the entry is a symbolic link, or when a level
    /// above the entry exists and is not a directory.
    pub fn store(&self, request: &Request, outputs: &[(&str, &[u8])]) -> Result<Entry> {
        check_outputs(outputs)?;
        let root = match Anchor::ambient(&self.root)? {
            Some(root) => root,
            None => {
                fs::create_dir_all(&self.root)
                    .map_err(|e| format!("cannot create {}: {e}", self.root.display()))?;
                Anchor::ambient(&self.root)?
                    .ok_or_else(|| format!("{} does not exist", self.root.display()))?
            }
        };
        self.store_at(&root, request, outputs)
    }

    /// [`Cache::store`] below an already open root.
    pub(crate) fn store_at(
        &self,
        root: &Anchor,
        request: &Request,
        outputs: &[(&str, &[u8])],
    ) -> Result<Entry> {
        check_outputs(outputs)?;
        let hash = request.hash();
        let bucket = Self::bucket(root, &hash, true)?
            .ok_or_else(|| format!("cannot open the cache bucket for {hash}"))?;
        // A linked entry is refused before anything is written beside it.
        bucket.dir(&hash)?;
        let staging = format!(
            ".{hash}.tmp-{}-{}",
            std::process::id(),
            STAGING_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let result = self.publish(request, &hash, &bucket, &staging, outputs);
        let _ = bucket.remove_tree(&staging);
        result
    }

    /// Fill `staging` and rename it to the entry, or return the entry that beat it there.
    fn publish(
        &self,
        request: &Request,
        hash: &str,
        bucket: &Anchor,
        staging: &str,
        outputs: &[(&str, &[u8])],
    ) -> Result<Entry> {
        // A writer that crashed can leave a staging directory with this name behind; no live
        // writer shares the (process id, counter) pair, so it is safe to clear.
        let _ = bucket.remove_tree(staging);
        let stage = bucket.create_dir(staging)?;
        // A name given twice keeps its last bytes, as it always has.
        let unique: BTreeMap<&str, &[u8]> = outputs.iter().copied().collect();
        let mut digests = serde_json::Map::new();
        for (name, bytes) in unique {
            stage.write_new(name, bytes)?;
            digests.insert(name.to_owned(), json!(sha256_hex(bytes)));
        }
        let complete = json!({
            "schema": COMPLETE_SCHEMA,
            "request_sha256": hash,
            "request": request.document(),
            "outputs": digests,
        });
        stage.write_new(COMPLETE_FILE, &serde_json::to_vec_pretty(&complete)?)?;
        match self.verify(bucket, hash)? {
            // The first complete take is the one that may already have been used and
            // reviewed: a later writer of the same request keeps it and drops its own.
            Lookup::Hit(entry) => return Ok(entry),
            Lookup::Miss => {}
            Lookup::Stale(_) => bucket.remove_tree(hash)?,
        }
        if let Err(error) = bucket.rename(staging, hash) {
            // A concurrent writer may have finished first; accept its entry if it verifies.
            return match self.verify(bucket, hash)? {
                Lookup::Hit(entry) => Ok(entry),
                _ => Err(format!(
                    "cannot publish cache entry {}: {error}",
                    bucket.shown(hash).display()
                )
                .into()),
            };
        }
        match self.verify(bucket, hash)? {
            Lookup::Hit(entry) => Ok(entry),
            other => Err(format!(
                "stored entry {} failed verification: {other:?}",
                bucket.shown(hash).display()
            )
            .into()),
        }
    }
}

/// Refuse an empty set of outputs or an output name that is not allowed.
fn check_outputs(outputs: &[(&str, &[u8])]) -> Result<()> {
    if outputs.is_empty() {
        return Err("a cache entry needs at least one output".into());
    }
    if let Some((name, _)) = outputs.iter().find(|(name, _)| !valid_name(name)) {
        return Err(format!("unsafe cache output name {name:?}").into());
    }
    Ok(())
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "complete.json"
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// One line of the receipt ledger.
///
/// Serialised as one compact JSON object, for example:
///
/// ```text
/// {"request_sha256":"9f2c…","provider":"pocket","model":"pocket-tts-1","tier":"local",
///  "cache":"miss","cost_usd":0.0,"gpu_seconds":null,"output_sha256":"41d0…","data_classes":[]}
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReceiptLine {
    /// The request hash.
    pub request_sha256: String,
    /// Provider id.
    pub provider: String,
    /// Model id.
    pub model: String,
    /// Local or cloud.
    pub tier: Tier,
    /// Hit or miss.
    pub cache: CacheState,
    /// Money spent in US dollars (an estimate for cloud calls, `0` for hits and local calls).
    pub cost_usd: f64,
    /// GPU seconds, when the provider reports them.
    pub gpu_seconds: Option<f64>,
    /// SHA-256 of the primary (first by name) output.
    pub output_sha256: Option<String>,
    /// Labels for the classes of data that left the machine, for example `narration_text`;
    /// empty for local requests. The vocabulary belongs to the caller.
    pub data_classes: Vec<String>,
}

/// A receipt ledger that has passed the checks, open for appending.
struct Ledger {
    file: fs::File,
    /// The identity of the open file.
    id: FileId,
    shown: PathBuf,
    /// Whether the last existing line lacks its newline.
    unterminated: bool,
}

/// How often [`Ledger::open`] goes round when the file appears or vanishes under it.
const LEDGER_OPEN_ATTEMPTS: u32 = 64;
/// How often, and at what interval, a last line caught half-written is read again.
const LEDGER_TAIL_WAITS: u32 = 100;
const LEDGER_TAIL_WAIT: std::time::Duration = std::time::Duration::from_millis(10);

impl Ledger {
    /// Open the ledger `name` in `dir`, creating it when absent.
    ///
    /// An existing ledger must be a regular file, not reached through a symbolic link,
    /// with one hard link, whose non-blank lines all parse as [`ReceiptLine`]. The checks
    /// are made on the open handle that is later written to.
    ///
    /// Several writers may start on an absent ledger at once: the one whose exclusive
    /// create fails because another's succeeded opens that file instead, with the same
    /// checks. A ledger is never removed here, since another writer may hold it open.
    fn open(dir: &Anchor, name: &Path) -> Result<Self> {
        let shown = dir.shown(name);
        for _ in 0..LEDGER_OPEN_ATTEMPTS {
            if let Some(handle) = dir.open_append(name)? {
                return Self::check(handle, shown);
            }
            match dir.try_create_new(name) {
                Ok(handle) => {
                    return Ok(Self {
                        file: handle.file,
                        id: handle.id,
                        shown,
                        unterminated: false,
                    });
                }
                // Another writer created it between the two calls: open theirs.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("cannot create {}: {e}", shown.display()).into()),
            }
        }
        Err(format!(
            "{} kept appearing and vanishing while it was being opened",
            shown.display()
        )
        .into())
    }

    /// Check an open file as a ledger: one hard link, and every line a receipt.
    ///
    /// The whole file is read, in a stream, on every call: the cost grows with the ledger
    /// (about a third of a second per 100 MB). A line that another writer is in the middle
    /// of appending is waited for, briefly, instead of being taken for damage.
    fn check(handle: confine::Handle, shown: PathBuf) -> Result<Self> {
        if handle.links != 1 {
            // A second name for the same file may lie anywhere on the file system:
            // appending here would append there too.
            return Err(format!(
                "{} has {} hard links, so it is also a file somewhere else; refusing to append to it",
                shown.display(),
                handle.links
            )
            .into());
        }
        let unreadable = |e: std::io::Error| format!("cannot read {}: {e}", shown.display());
        let mut reader = BufReader::new(&handle.file);
        let (mut line, mut number, mut offset, mut waits) = (Vec::new(), 0usize, 0u64, 0u32);
        let mut unterminated = false;
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line).map_err(unreadable)?;
            if read == 0 {
                break;
            }
            let complete = line.ends_with(b"\n");
            let blank = line.iter().all(u8::is_ascii_whitespace);
            if !blank && serde_json::from_slice::<ReceiptLine>(&line).is_err() {
                if !complete && waits < LEDGER_TAIL_WAITS {
                    // The last line, without its newline: a concurrent append may be
                    // part-way through. Read it again from its start.
                    waits += 1;
                    std::thread::sleep(LEDGER_TAIL_WAIT);
                    reader.seek(SeekFrom::Start(offset)).map_err(unreadable)?;
                    continue;
                }
                return Err(format!(
                    "{}: line {} is not a receipt line, so this file is not a receipt ledger; refusing to append to it",
                    shown.display(),
                    number + 1
                )
                .into());
            }
            number += 1;
            offset += read as u64;
            unterminated = !complete;
        }
        Ok(Self {
            file: handle.file,
            id: handle.id,
            shown,
            unterminated,
        })
    }

    /// Append one receipt line with a single write.
    fn append(&mut self, line: &ReceiptLine) -> Result<()> {
        let mut text = String::new();
        if self.unterminated {
            text.push('\n');
        }
        text.push_str(&serde_json::to_string(line)?);
        text.push('\n');
        self.file
            .write_all(text.as_bytes())
            .map_err(|e| format!("cannot append to {}: {e}", self.shown.display()))?;
        self.unterminated = false;
        Ok(())
    }
}

/// The message for a ledger that lies inside a generation cache.
fn ledger_in_cache(shown: &Path) -> Box<dyn Error> {
    format!(
        "the ledger {} is inside a generation cache ({}/{}), where it could be taken for an entry and removed; refusing it",
        shown.display(),
        CACHE_LEVELS[0],
        CACHE_LEVELS[1]
    )
    .into()
}

/// Append one line to the receipt ledger, creating it if needed.
///
/// `path` may be anywhere: the directory part is opened as given. The file itself must be
/// absent, in which case it is created, or be a receipt ledger: a regular file whose name
/// is not a symbolic link, with exactly one hard link, in which every non-blank line parses
/// as a [`ReceiptLine`]. The checks are made on the handle that is then appended to. When
/// the last existing line lacks its newline, one is written first.
///
/// A path with `cache/generation` among its directories is refused: this function does not
/// know a root, and by its names that path is inside a generation cache, where a ledger
/// could sit in an entry's place and be removed with it.
///
/// The whole file is read, in a stream, on every call, so the cost grows with the ledger.
/// Several processes may call this for one ledger at once, including when it is absent.
///
/// ```
/// use generation_cache::{CacheState, ReceiptLine, Tier, append_receipt};
/// let dir = std::env::temp_dir().join(format!("generation-cache-doc-ledger-{}", std::process::id()));
/// std::fs::create_dir_all(&dir)?;
/// let line = ReceiptLine {
///     request_sha256: "ab".repeat(32),
///     provider: "pocket".to_owned(),
///     model: "pocket-tts-1".to_owned(),
///     tier: Tier::Local,
///     cache: CacheState::Miss,
///     cost_usd: 0.0,
///     gpu_seconds: None,
///     output_sha256: None,
///     data_classes: Vec::new(),
/// };
/// append_receipt(&dir.join("generation-receipt.jsonl"), &line)?;
///
/// // A file that is not a ledger is refused and left as it was.
/// std::fs::write(dir.join("notes.txt"), "not a ledger\n")?;
/// assert!(append_receipt(&dir.join("notes.txt"), &line).is_err());
/// assert_eq!(std::fs::read_to_string(dir.join("notes.txt"))?, "not a ledger\n");
/// std::fs::remove_dir_all(&dir)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Fails, naming the path and leaving the file untouched, when it lies inside a
/// `cache/generation` directory, is a symbolic link, is
/// not a regular file, has more than one hard link, or holds a line that is not a receipt;
/// and when the file cannot be opened, created or written.
pub fn append_receipt(path: &Path, line: &ReceiptLine) -> Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| format!("{} has no file name", path.display()))?;
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    // The library does not know the root, so it goes by the names in the path: nothing
    // below a `cache/generation` directory is a ledger.
    let names: Vec<_> = parent.components().map(Component::as_os_str).collect();
    if names
        .windows(2)
        .any(|pair| pair[0] == CACHE_LEVELS[0] && pair[1] == CACHE_LEVELS[1])
    {
        return Err(ledger_in_cache(path));
    }
    let dir = Anchor::ambient(parent)?
        .ok_or_else(|| format!("directory {} does not exist", parent.display()))?;
    Ledger::open(&dir, Path::new(name))?.append(line)
}

/// Cumulative spend recorded in the ledger for one cloud provider, in US dollars.
///
/// Only cloud misses count. A missing ledger is zero spend; an unreadable line is an error,
/// because silently skipping it could let a spend cap be exceeded. The file is only read,
/// and `path` is opened as given, links included.
///
/// ```
/// use generation_cache::{CacheState, ReceiptLine, Tier, append_receipt, ledger_spend};
/// let dir = std::env::temp_dir().join(format!("generation-cache-doc-spend-{}", std::process::id()));
/// std::fs::create_dir_all(&dir)?;
/// let ledger = dir.join("generation-receipt.jsonl");
/// assert_eq!(ledger_spend(&ledger, "fal")?, 0.0);
/// let line = ReceiptLine {
///     request_sha256: "ab".repeat(32),
///     provider: "fal".to_owned(),
///     model: "m".to_owned(),
///     tier: Tier::Cloud,
///     cache: CacheState::Miss,
///     cost_usd: 0.5,
///     gpu_seconds: None,
///     output_sha256: None,
///     data_classes: vec!["narration_text".to_owned()],
/// };
/// append_receipt(&ledger, &line)?;
/// append_receipt(&ledger, &line)?;
/// assert_eq!(ledger_spend(&ledger, "fal")?, 1.0);
/// std::fs::remove_dir_all(&dir)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Fails on an I/O error other than a missing file, on a path that is not a regular file, or on
/// a line that is not a receipt.
pub fn ledger_spend(path: &Path, provider: &str) -> Result<f64> {
    let read = open_regular(path).and_then(|mut file| {
        let mut text = String::new();
        file.read_to_string(&mut text).map(|_| text)
    });
    let text = match read {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0.0),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display()).into()),
    };
    let mut total = 0.0;
    for (index, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let receipt: ReceiptLine = serde_json::from_str(line)
            .map_err(|e| format!("{}: line {}: {e}", path.display(), index + 1))?;
        if receipt.provider == provider
            && receipt.tier == Tier::Cloud
            && receipt.cache == CacheState::Miss
        {
            total += receipt.cost_usd;
        }
    }
    Ok(total)
}

/// Counts of hits and misses in a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    /// Requests served from the cache.
    pub hits: u32,
    /// Requests that made a generation call.
    pub misses: u32,
}

impl Tally {
    /// Count one request.
    ///
    /// ```
    /// use generation_cache::{CacheState, Tally};
    /// let mut tally = Tally::default();
    /// tally.record(CacheState::Hit);
    /// assert_eq!(tally, Tally { hits: 1, misses: 0 });
    /// ```
    pub fn record(&mut self, state: CacheState) {
        match state {
            CacheState::Hit => self.hits += 1,
            CacheState::Miss => self.misses += 1,
        }
    }

    /// The closing line of a run.
    ///
    /// ```
    /// use generation_cache::{CacheState, Tally};
    /// let mut tally = Tally::default();
    /// tally.record(CacheState::Miss);
    /// tally.record(CacheState::Hit);
    /// assert_eq!(tally.summary(), "1 generation calls; that is the bill (1 cache hits)");
    /// ```
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "{} generation calls; that is the bill ({} cache hits)",
            self.misses, self.hits
        )
    }
}

// ---- generation-cache command line ---------------------------------------------------------

/// Usage text of `generation-cache`.
pub const USAGE: &str = "\
generation-cache — key, look up and store generated assets by request hash

usage:
  generation-cache [--root DIR] key    --provider P [--model M] [--params FILE] [--input FILE]...
                                       [--weight FILE-OR-SHA256]... [--text TEXT]
  generation-cache [--root DIR] lookup (same request flags as key)
  generation-cache [--root DIR] store  (same request flags) --output FILE... [--tier local|cloud]
                                       [--cost-usd N] [--gpu-seconds N] [--receipt FILE]

key     prints the request hash.
lookup  prints the cache directory and exits 0 on a verified hit; exits 1 on a miss.
store   copies the --output files into the cache, verifies them and appends one receipt line
        (default <root>/generation-receipt.jsonl). Cloud-tier receipts are written by the tool
        that made the paid call, not by this command.

The root is --root DIR, else the tool's root environment variable, else the current
directory. Every FILE is resolved under the root; printed paths are root-relative.
No FILE, and no level of the cache (cache, cache/generation, the bucket, the entry), may be
or pass through a symbolic link below the root: all three commands refuse one and name it.
An absolute FILE that does not begin with the canonical root is canonicalised first (which
follows links) and must then lie inside the root. The ledger must be absent (it is then
created) or a regular file with one hard link whose lines are all receipt lines; it may
not be one of the same command's --params, --input, --weight or --output files, and may
not lie at or below cache/generation.
";

/// The flags whose values are files the command reads.
const FILE_FLAGS: [&str; 4] = ["--params", "--input", "--weight", "--output"];

fn build_request(args: &args::Args, root: &Root) -> Result<Request> {
    let params = match args.get("--params") {
        Some(file) => {
            let mut bytes = Vec::new();
            root.open_file(Path::new(file))?
                .file
                .read_to_end(&mut bytes)
                .map_err(|e| format!("--params {file}: {e}"))?;
            serde_json::from_slice(&bytes).map_err(|e| format!("--params {file}: {e}"))?
        }
        None => json!({}),
    };
    let mut request = Request::new(
        args.require("--provider")?,
        args.get("--model").unwrap_or(""),
        params,
    );
    for input in args.all("--input") {
        let file = root.open_file(Path::new(input))?.file;
        request
            .input_sha256
            .push(sha256_reader(file).map_err(|e| format!("--input {input}: {e}"))?);
    }
    for weight in args.all("--weight") {
        // Weights kept outside the root are given by their SHA-256, not by path.
        request.weights.push(if is_sha256(weight) {
            weight.to_ascii_lowercase()
        } else {
            root.open_file(Path::new(weight))
                .and_then(|handle| sha256_reader(handle.file).map_err(Into::into))
                .map_err(|e| {
                    format!("--weight {weight}: {e} (a weight outside the root must be given as its SHA-256)")
                })?
        });
    }
    request.text = args.get("--text").map(str::to_owned);
    Ok(request)
}

/// Every file named on the command line as something to read: the flag and its value.
fn named_files(args: &args::Args) -> impl Iterator<Item = (&'static str, &str)> {
    FILE_FLAGS.into_iter().flat_map(move |flag| {
        args.all(flag)
            .iter()
            .filter(move |value| !(flag == "--weight" && is_sha256(value)))
            .map(move |value| (flag, value.as_str()))
    })
}

/// Write `text` to standard output. `print!` would panic when it is full or has no reader.
fn print_out(text: &str) -> Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(text.as_bytes())
        .and_then(|()| out.flush())
        .map_err(|e| format!("cannot write to standard output: {e}").into())
}

/// Write a line to standard error. A failure is ignored: it must not change the exit status.
fn complain(line: &str) {
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// Run the `generation-cache` command line on `raw` (the arguments after the program name).
///
/// `root_env` names the environment variable consulted when `--root` is absent; the
/// `generation-cache` binary passes [`ROOT_ENV`]. Output goes to standard output, and a
/// lookup miss prints `miss <hash>` to standard error.
///
/// The root is resolved and opened once. Every `FILE` argument, the cache levels for the
/// request (for `key`, `lookup` and `store` alike) and the ledger are then opened through
/// that handle without following symbolic links; see the crate documentation.
///
/// ```
/// use std::ffi::OsString;
/// let root = std::env::temp_dir().join(format!("generation-cache-doc-cli-{}", std::process::id()));
/// std::fs::create_dir_all(&root)?;
/// let args = |verb: &str| -> Vec<OsString> {
///     ["--root", root.to_str().unwrap(), verb, "--provider", "pocket", "--text", "Hello."]
///         .map(OsString::from)
///         .into()
/// };
/// // Nothing is cached yet: `lookup` reports a miss as `Ok(false)`.
/// assert!(!generation_cache::run_cli(args("lookup"), generation_cache::ROOT_ENV)?);
/// assert!(generation_cache::run_cli(args("key"), generation_cache::ROOT_ENV)?);
/// std::fs::remove_dir_all(&root)?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Fails with a one-line message, naming the path where there is one, on a bad argument, a
/// path outside the root, a symbolic link, a ledger that is not acceptable, or an I/O
/// error, one from standard output included. A lookup miss is reported through the returned
/// exit status, not an error: `Ok(false)` means "miss".
pub fn run_cli(raw: Vec<OsString>, root_env: &str) -> Result<bool> {
    use args::{Args, Flag, wants_help};
    if wants_help(&raw) || raw.is_empty() {
        print_out(&format!("{USAGE}Root environment variable: {root_env}\n"))?;
        return Ok(true);
    }
    let mut raw = raw;
    let root = Root::new(&take_root_option(&mut raw, root_env)?)?;
    if raw.is_empty() {
        return Err("expected a command: key, lookup or store; see --help".into());
    }
    let verb = raw
        .remove(0)
        .into_string()
        .map_err(|_| "arguments must be UTF-8")?;
    let args = Args::parse(
        raw,
        &[
            Flag::Single("--provider"),
            Flag::Single("--model"),
            Flag::Single("--params"),
            Flag::Single("--text"),
            Flag::Single("--tier"),
            Flag::Single("--cost-usd"),
            Flag::Single("--gpu-seconds"),
            Flag::Single("--receipt"),
            Flag::Repeated("--input"),
            Flag::Repeated("--weight"),
            Flag::Repeated("--output"),
        ],
    )?;
    let request = build_request(&args, &root)?;
    let cache = Cache::in_root(root.dir());
    // Every command, `key` included, refuses a cache that reaches this request's entry
    // through a symbolic link.
    Cache::refuse_links(root.anchor(), &request.hash())?;
    match verb.as_str() {
        "key" => {
            print_out(&format!("{}\n", request.hash()))?;
            Ok(true)
        }
        "lookup" => match cache.lookup_at(root.anchor(), &request)? {
            Lookup::Hit(entry) => {
                print_out(&format!("{}\n", root.rel(&entry.dir)?))?;
                Ok(true)
            }
            Lookup::Miss => {
                complain(&format!("miss {}", request.hash()));
                Ok(false)
            }
            Lookup::Stale(reason) => {
                complain(&format!("miss {} (stale entry: {reason})", request.hash()));
                Ok(false)
            }
        },
        "store" => {
            let tier = match args.get("--tier").unwrap_or("local") {
                "local" => Tier::Local,
                "cloud" => {
                    return Err("cloud-tier receipts are written by the tool that made the paid call, not by this command".into());
                }
                other => return Err(format!("--tier must be local or cloud, not {other:?}").into()),
            };
            // Check every flag before the take is cached: a stored entry without its receipt
            // line would be a call missing from the bill.
            let cost_usd = args.number::<f64>("--cost-usd")?.unwrap_or(0.0);
            let gpu_seconds = args.number::<f64>("--gpu-seconds")?;
            let receipt = args.get("--receipt").unwrap_or(RECEIPT_FILE);
            let receipt_rel = root.rel(Path::new(receipt))?;
            // A ledger inside the cache could sit where an entry goes, and be removed as a
            // stale one with its lines.
            let cache_rel = CACHE_LEVELS.join("/");
            if receipt_rel
                .strip_prefix(&cache_rel)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            {
                return Err(ledger_in_cache(Path::new(receipt)));
            }
            // The ledger is appended to, so it may not be a file this call reads.
            let also_input = |flag: &str| -> Box<dyn Error> {
                format!(
                    "the ledger {receipt} is also given as {flag}; refusing to append a receipt line to an input of the same call"
                )
                .into()
            };
            for (flag, value) in named_files(&args) {
                if root.rel(Path::new(value))? == receipt_rel {
                    return Err(also_input(flag));
                }
            }
            let mut files = Vec::new();
            for output in args.all("--output") {
                let relative = root.rel(Path::new(output))?;
                let name = relative.rsplit('/').next().unwrap_or(&relative).to_owned();
                let mut bytes = Vec::new();
                root.open_file(Path::new(output))?
                    .file
                    .read_to_end(&mut bytes)
                    .map_err(|e| format!("--output {output}: {e}"))?;
                files.push((name, bytes));
            }
            let borrowed: Vec<(&str, &[u8])> = files
                .iter()
                .map(|(n, b)| (n.as_str(), b.as_slice()))
                .collect();
            check_outputs(&borrowed)?;
            // The ledger is opened and checked before the take is cached, and the line is
            // written to that same handle afterwards.
            let (ledger_dir, ledger_name, passed) = root.anchor().parent_of(&receipt_rel)?;
            // The cache directory under another spelling of its name (a case-insensitive
            // file system, say) is still the cache.
            if let Some(cache_dir) = root.anchor().descend(&CACHE_LEVELS, false)? {
                if passed.contains(&cache_dir.id()?) {
                    return Err(ledger_in_cache(Path::new(receipt)));
                }
            }
            let mut ledger = Ledger::open(&ledger_dir, Path::new(ledger_name))?;
            // The same file under another spelling of its name is still an input.
            for (flag, value) in named_files(&args) {
                if root.open_file(Path::new(value))?.id == ledger.id {
                    return Err(also_input(flag));
                }
            }
            let entry = cache.store_at(root.anchor(), &request, &borrowed)?;
            ledger.append(&ReceiptLine {
                request_sha256: entry.request_sha256.clone(),
                provider: request.provider.clone(),
                model: request.model.clone(),
                tier,
                cache: CacheState::Miss,
                cost_usd,
                gpu_seconds,
                output_sha256: entry.outputs.values().next().cloned(),
                data_classes: Vec::new(),
            })?;
            print_out(&format!("{}\n", root.rel(&entry.dir)?))?;
            Ok(true)
        }
        other => Err(format!("unknown command {other:?}; expected key, lookup or store").into()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fresh directory under the system temporary directory, removed on drop.
    pub(crate) struct Scratch(pub(crate) PathBuf);

    impl Scratch {
        pub(crate) fn new(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "{tag}-{}-{nonce}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        pub(crate) fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The case a look at the name cannot catch: the name has become a FIFO by the time it
    /// is opened.
    #[cfg(unix)]
    #[test]
    fn a_fifo_put_there_after_the_look_is_not_waited_for() {
        let s = Scratch::new("gc-late-fifo");
        let pipe = s.path("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        if !made.is_ok_and(|status| status.success()) {
            // No `mkfifo` program here: nothing to open.
            return;
        }
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(open_unseen(&pipe).map(|_| ())));
        let opened = wait
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the open waited for a writer");
        assert_eq!(opened.unwrap_err().to_string(), "not a regular file");
    }

    const UNSET: &str = "GENERATION_CACHE_TEST_NEVER_SET";

    fn request() -> Request {
        let mut r = Request::new(
            "comfyui",
            "sdxl-1.0",
            json!({"seed": 7, "graph": {"b": 1, "a": 2}}),
        );
        r.input_sha256.push(sha256_hex(b"screenshot-v1"));
        r.text = Some("a prompt".into());
        r
    }

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn sha256_matches_the_fips_180_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let s = Scratch::new("gc-sha");
        fs::write(s.path("f"), b"abc").unwrap();
        assert_eq!(sha256_file(&s.path("f")).unwrap(), sha256_hex(b"abc"));
        assert!(sha256_file(&s.path("missing")).is_err());
    }

    #[test]
    fn the_hash_is_pinned_so_a_layout_change_is_deliberate() {
        let r = Request::new("pocket", "pocket-tts", json!({"voice": "alba"}));
        assert_eq!(
            canonical_json(&r.document()),
            r#"["generation-request/1","pocket",{"model":"pocket-tts","weights":[]},{"voice":"alba"},[],null]"#
        );
        assert_eq!(
            r.hash(),
            sha256_hex(canonical_json(&r.document()).as_bytes())
        );
    }

    #[test]
    fn every_ingredient_changes_the_key() {
        let base = request().hash();
        let mut seed = request();
        seed.params["seed"] = json!(8);
        let mut input = request();
        input.input_sha256 = vec![sha256_hex(b"screenshot-v2")];
        let mut weight = request();
        weight.weights.push(sha256_hex(b"w"));
        let mut text = request();
        text.text = Some("another".into());
        let mut model = request();
        model.model = "sdxl-1.1".into();
        let mut provider = request();
        provider.provider = "fal".into();
        for (name, changed) in [
            ("seed", seed),
            ("input", input),
            ("weight", weight),
            ("text", text),
            ("model", model),
            ("provider", provider),
        ] {
            assert_ne!(changed.hash(), base, "{name} must change the key");
        }
    }

    #[test]
    fn store_then_lookup_hits_under_the_two_digit_fan_out() {
        let s = Scratch::new("gc-hit");
        let cache = Cache::in_root(&s.0);
        let r = request();
        assert_eq!(cache.lookup(&r).unwrap(), Lookup::Miss);
        let stored = cache.store(&r, &[("audio.wav", b"RIFFxxxx")]).unwrap();
        let Lookup::Hit(hit) = cache.lookup(&r).unwrap() else {
            panic!("expected a hit")
        };
        assert_eq!(hit, stored);
        assert_eq!(fs::read(hit.path("audio.wav")).unwrap(), b"RIFFxxxx");
        assert_eq!(hit.outputs["audio.wav"], sha256_hex(b"RIFFxxxx"));
        assert_eq!(
            stored.dir,
            s.0.join("cache/generation")
                .join(&r.hash()[..2])
                .join(r.hash())
        );
        let leftovers: Vec<_> = fs::read_dir(stored.dir.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 1, "staging left behind: {leftovers:?}");
    }

    #[test]
    fn a_tampered_output_is_not_a_hit() {
        let s = Scratch::new("gc-tamper");
        let cache = Cache::in_root(&s.0);
        let r = request();
        let stored = cache.store(&r, &[("audio.wav", b"RIFFxxxx")]).unwrap();
        fs::write(stored.path("audio.wav"), b"tampered").unwrap();
        assert!(
            matches!(cache.lookup(&r).unwrap(), Lookup::Stale(why) if why.contains("no longer match"))
        );
        fs::remove_file(stored.path("audio.wav")).unwrap();
        assert!(matches!(cache.lookup(&r).unwrap(), Lookup::Stale(why) if why.contains("missing")));
    }

    #[test]
    fn an_edited_complete_json_is_not_a_hit() {
        let s = Scratch::new("gc-marker");
        let cache = Cache::in_root(&s.0);
        let r = request();
        let stored = cache.store(&r, &[("audio.wav", b"RIFFxxxx")]).unwrap();
        let marker = stored.path("complete.json");
        let original: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
        type Edit = fn(&mut Value);
        let edits: [(&str, Edit); 4] = [
            ("digest", |v| {
                v["outputs"]["audio.wav"] = json!("00".repeat(32))
            }),
            ("request", |v| v["request"][1] = json!("other-provider")),
            ("schema", |v| v["schema"] = json!("generation-complete/0")),
            ("outputs", |v| v["outputs"] = json!({})),
        ];
        for (what, edit) in edits {
            let mut value = original.clone();
            edit(&mut value);
            fs::write(&marker, serde_json::to_vec(&value).unwrap()).unwrap();
            assert!(
                matches!(cache.lookup(&r).unwrap(), Lookup::Stale(_)),
                "edited {what} must not be a hit"
            );
        }
        fs::write(&marker, b"{not json").unwrap();
        assert!(matches!(cache.lookup(&r).unwrap(), Lookup::Stale(_)));
        fs::write(&marker, serde_json::to_vec(&original).unwrap()).unwrap();
        assert!(matches!(cache.lookup(&r).unwrap(), Lookup::Hit(_)));
    }

    #[test]
    fn a_leftover_staging_directory_does_not_block_a_store() {
        let s = Scratch::new("gc-leftover");
        let cache = Cache::in_root(&s.0);
        let r = request();
        let hash = r.hash();
        let parent = cache.entry_dir(&hash).parent().unwrap().to_path_buf();
        let next = STAGING_COUNTER.load(Ordering::Relaxed);
        // Plant leftovers for the next few counter values this process could use.
        for n in next..next + 64 {
            let dir = parent.join(format!(".{hash}.tmp-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("take.wav"), b"crashed").unwrap();
        }
        let entry = cache.store(&r, &[("take.wav", b"fresh")]).unwrap();
        assert_eq!(fs::read(entry.path("take.wav")).unwrap(), b"fresh");
    }

    #[test]
    fn the_first_complete_take_wins() {
        let s = Scratch::new("gc-first");
        let cache = Cache::in_root(&s.0);
        let r = request();
        let first = cache.store(&r, &[("take.wav", b"first take")]).unwrap();
        let second = cache
            .store(&r, &[("take.wav", b"second take"), ("extra.txt", b"x")])
            .unwrap();
        assert_eq!(second, first);
        assert_eq!(fs::read(first.path("take.wav")).unwrap(), b"first take");
        assert!(!first.path("extra.txt").exists());
    }

    #[test]
    fn concurrent_writers_in_one_process_agree_on_one_take() {
        let s = Scratch::new("gc-race");
        let cache = Cache::in_root(&s.0);
        let r = request();
        let entries: Vec<Entry> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|i| {
                    let (cache, r) = (&cache, &r);
                    scope.spawn(move || {
                        let bytes = format!("take {i}").into_bytes();
                        cache.store(r, &[("take.wav", &bytes)]).unwrap()
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(entries.iter().all(|e| e == &entries[0]));
        let Lookup::Hit(kept) = cache.lookup(&r).unwrap() else {
            panic!("expected a hit")
        };
        assert_eq!(kept, entries[0]);
        let leftovers = fs::read_dir(kept.dir.parent().unwrap()).unwrap().count();
        assert_eq!(leftovers, 1, "staging directories left behind");
    }

    #[test]
    fn a_partial_entry_without_complete_json_is_stale_and_can_be_replaced() {
        let s = Scratch::new("gc-partial");
        let cache = Cache::in_root(&s.0);
        let r = request();
        fs::create_dir_all(cache.entry_dir(&r.hash())).unwrap();
        fs::write(cache.entry_dir(&r.hash()).join("out.bin"), b"half").unwrap();
        assert!(matches!(cache.lookup(&r).unwrap(), Lookup::Stale(_)));
        let entry = cache.store(&r, &[("out.bin", b"1")]).unwrap();
        assert!(matches!(cache.lookup(&r).unwrap(), Lookup::Hit(_)));
        assert_eq!(fs::read(entry.path("out.bin")).unwrap(), b"1");
    }

    #[test]
    fn unsafe_output_names_and_empty_outputs_are_refused() {
        let s = Scratch::new("gc-names");
        let cache = Cache::in_root(&s.0);
        for name in ["../x", "a/b", "complete.json", ".hidden", "", "sp ace"] {
            assert!(
                cache.store(&request(), &[(name, b"x")]).is_err(),
                "{name:?}"
            );
        }
        assert!(cache.store(&request(), &[]).is_err());
        assert_eq!(cache.lookup(&request()).unwrap(), Lookup::Miss);
    }

    #[test]
    fn the_ledger_sums_cloud_misses_for_one_provider_across_appends() {
        let s = Scratch::new("gc-ledger");
        let path = s.path(RECEIPT_FILE);
        assert_eq!(ledger_spend(&path, "fal").unwrap(), 0.0);
        let line = |provider: &str, tier, cache, cost| ReceiptLine {
            request_sha256: "ab".repeat(32),
            provider: provider.into(),
            model: "m".into(),
            tier,
            cache,
            cost_usd: cost,
            gpu_seconds: None,
            output_sha256: None,
            data_classes: vec!["narration_text".into()],
        };
        append_receipt(&path, &line("fal", Tier::Cloud, CacheState::Miss, 0.5)).unwrap();
        append_receipt(&path, &line("fal", Tier::Cloud, CacheState::Hit, 0.0)).unwrap();
        append_receipt(&path, &line("fal", Tier::Cloud, CacheState::Miss, 0.25)).unwrap();
        append_receipt(
            &path,
            &line("elevenlabs", Tier::Cloud, CacheState::Miss, 9.0),
        )
        .unwrap();
        append_receipt(&path, &line("pocket", Tier::Local, CacheState::Miss, 0.0)).unwrap();
        assert_eq!(ledger_spend(&path, "fal").unwrap(), 0.75);
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 5);
        assert!(text.lines().next().unwrap().contains(
            r#""tier":"cloud","cache":"miss","cost_usd":0.5,"gpu_seconds":null,"output_sha256":null,"data_classes":["narration_text"]"#
        ));
        fs::write(&path, "not json\n").unwrap();
        assert!(
            ledger_spend(&path, "fal").is_err(),
            "a damaged ledger must not read as zero spend"
        );
    }

    #[test]
    fn tally_counts_misses_as_the_bill() {
        let mut t = Tally::default();
        for state in [CacheState::Miss, CacheState::Miss, CacheState::Hit] {
            t.record(state);
        }
        assert_eq!(t, Tally { hits: 1, misses: 2 });
        assert!(
            t.summary()
                .starts_with("2 generation calls; that is the bill")
        );
    }

    #[test]
    fn the_cli_hashes_input_bytes_not_names() {
        let s = Scratch::new("gc-cli");
        fs::write(s.path("shot.png"), b"v1").unwrap();
        let args = || {
            os(&[
                "--root",
                s.0.to_str().unwrap(),
                "key",
                "--provider",
                "comfyui",
                "--input",
                "shot.png",
            ])
        };
        let parse = |raw: Vec<OsString>| {
            let mut raw = raw;
            let root = take_root_option(&mut raw, UNSET).unwrap();
            raw.remove(0);
            let a = args::Args::parse(
                raw,
                &[
                    args::Flag::Single("--provider"),
                    args::Flag::Repeated("--input"),
                ],
            )
            .unwrap();
            build_request(&a, &Root::new(&root).unwrap())
                .unwrap()
                .hash()
        };
        let before = parse(args());
        fs::write(s.path("shot.png"), b"v2").unwrap();
        assert_ne!(parse(args()), before);
        assert!(run_cli(args(), UNSET).unwrap());
    }

    #[test]
    fn a_cli_store_with_a_bad_flag_caches_nothing() {
        let s = Scratch::new("gc-cli-bad");
        fs::write(s.path("out.wav"), b"RIFF").unwrap();
        let root = s.0.to_str().unwrap();
        let cmd = |verb: &str, extra: &[&str]| {
            let mut v = os(&["--root", root, verb, "--provider", "pocket"]);
            v.extend(os(extra));
            v
        };
        for bad in [
            &["--output", "out.wav", "--cost-usd", "abc"][..],
            &["--output", "out.wav", "--gpu-seconds", "abc"][..],
            &["--output", "out.wav", "--receipt", "../r"][..],
        ] {
            assert!(run_cli(cmd("store", bad), UNSET).is_err(), "{bad:?}");
            assert!(
                !run_cli(cmd("lookup", &[]), UNSET).unwrap(),
                "{bad:?} cached a take"
            );
            assert!(!s.path(RECEIPT_FILE).exists());
        }
    }

    #[test]
    fn the_cli_lookup_misses_then_store_hits_and_writes_one_receipt() {
        let s = Scratch::new("gc-cli-store");
        fs::write(s.path("out.wav"), b"RIFF").unwrap();
        let root = s.0.to_str().unwrap();
        let request = ["--provider", "pocket", "--model", "m", "--text", "hi"];
        let cmd = |verb: &str, extra: &[&str]| {
            let mut v = os(&["--root", root, verb]);
            v.extend(os(&request));
            v.extend(os(extra));
            v
        };
        assert!(!run_cli(cmd("lookup", &[]), UNSET).unwrap());
        assert!(
            run_cli(
                cmd("store", &["--output", "out.wav", "--cost-usd", "0"]),
                UNSET
            )
            .unwrap()
        );
        assert!(run_cli(cmd("lookup", &[]), UNSET).unwrap());
        let ledger = fs::read_to_string(s.path(RECEIPT_FILE)).unwrap();
        let line: ReceiptLine = serde_json::from_str(ledger.trim_end()).unwrap();
        assert_eq!(line.cache, CacheState::Miss);
        assert_eq!(line.tier, Tier::Local);
        assert_eq!(line.output_sha256, Some(sha256_hex(b"RIFF")));
        assert!(
            run_cli(
                cmd("store", &["--output", "out.wav", "--tier", "cloud"]),
                UNSET
            )
            .is_err()
        );
        assert!(run_cli(cmd("store", &["--output", "../out.wav"]), UNSET).is_err());
        assert!(
            run_cli(
                cmd("store", &["--output", "out.wav", "--receipt", "../r"]),
                UNSET
            )
            .is_err()
        );
        assert!(run_cli(cmd("frobnicate", &[]), UNSET).is_err());
        assert!(run_cli(os(&["--root", root]), UNSET).is_err());
    }
}

/// Compiles and runs the README's Rust example as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
