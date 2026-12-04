//! Keystore version 2: a directory of key records, each replaced whole.
//!
//! The `keys` directory holds:
//!
//! - `keystore`: the version marker, `stratum-keystore-dir v2\n`;
//! - `recipients`: the export recipients, one `age1pq1…` per line, written
//!   by the `signer-recipients` one-off and never by a socket;
//! - one file per key, named by its public key as 64 lower-case hex digits,
//!   mode `0600`. The node key's file is the version 1 keystore format
//!   (header line, hex secret line). An application key's file is those two
//!   lines followed by six state lines, in this order:
//!
//! ```text
//! stratum-keystore v1 secp256k1-bip340
//! <64 lower-case hex digits of the secret>
//! installation <1 to 64 of a-z 0-9 ->
//! owner <64 lower-case hex digits>
//! generation <decimal>
//! origin <http or https origin>
//! rev <decimal, at least 1>
//! state enabled|disabled
//! ```
//!
//! Every write is a whole-file replacement through the open directory
//! handle: a temporary `.tmp-…` file is created exclusively with mode
//! `0600`, written and synced, renamed (or, for a new file, hard-linked)
//! over the final name, and the directory is synced. A crash therefore
//! leaves the old record or the new one, never a mixture, plus at most a
//! temporary file that the next start removes.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::Write as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use rustix::fs::{self as rfs, AtFlags, Mode, OFlags};
use rustix::io::Errno;
use stratum_node_core::DidNostr;
use zeroize::Zeroizing;

use crate::backup::{PqRecipient, MAX_BACKUP_RECIPIENTS};
use crate::keystore::{self, Created, KeyMaterial, KeystoreError, KeystoreFormatError, StateDir};
use crate::testpoint;
use crate::wire::KeyState;

/// The name of the version marker inside the `keys` directory.
pub const KEYS_MARKER_FILE: &str = "keystore";

/// The keystore directory format version this crate writes and reads.
pub const KEYS_FORMAT_VERSION: u32 = 2;

/// The name of the export recipients file inside the `keys` directory.
pub const RECIPIENTS_FILE: &str = "recipients";

/// The most application keys one keystore holds. A create beyond it is
/// refused, and the export import bound is derived from it, so every export
/// the signer makes can be imported again.
pub const MAX_APP_KEYS: usize = 4096;

/// The most directory entries a scan reads: every application key, the node
/// key, the marker and the recipients file, and room for leftover
/// temporaries and damaged entries. A directory holding more is refused
/// before any record is read.
pub(crate) const MAX_DIR_ENTRIES: usize = MAX_APP_KEYS + 64;

/// The fixed start of the marker, before the version number.
const MARKER_PREFIX: &str = "stratum-keystore-dir v";

/// The prefix of every temporary file this module writes.
const TEMP_PREFIX: &str = ".tmp-";

/// The longest key record accepted: the version 1 lines (102 bytes) and six
/// state lines whose longest values are bounded below.
pub(crate) const MAX_RECORD_LEN: usize = 1024;

/// The longest marker or recipients file accepted.
const MAX_SMALL_FILE_LEN: usize = 64 * 1024;

/// The longest installation identifier.
const MAX_INSTALLATION_LEN: usize = 64;

/// The longest origin.
const MAX_ORIGIN_LEN: usize = 256;

/// The attributes an application key is bound to at creation, which never
/// change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppKeyMeta {
    pub(crate) installation: String,
    pub(crate) owner: DidNostr,
    pub(crate) generation: u64,
    pub(crate) origin: String,
}

/// An application key and its state, as one record.
pub(crate) struct AppRecord {
    pub(crate) material: KeyMaterial,
    pub(crate) meta: AppKeyMeta,
    pub(crate) rev: u64,
    pub(crate) state: KeyState,
}

impl AppRecord {
    /// Serialises the record: the version 1 lines, then the state lines.
    pub(crate) fn encode(&self) -> Zeroizing<Vec<u8>> {
        let mut out = self.material.encode();
        let state = match self.state {
            KeyState::Enabled => "enabled",
            _ => "disabled",
        };
        let tail = format!(
            "installation {}\nowner {}\ngeneration {}\norigin {}\nrev {}\nstate {state}\n",
            self.meta.installation,
            self.meta.owner.to_hex(),
            self.meta.generation,
            self.meta.origin,
            self.rev,
        );
        out.extend_from_slice(tail.as_bytes());
        out
    }
}

/// One parsed key file.
pub(crate) enum Record {
    /// The node key: the version 1 lines only.
    Node(KeyMaterial),
    /// An application key.
    App(AppRecord),
}

impl Record {
    /// The public key of the record's secret.
    pub(crate) fn pk(&self) -> DidNostr {
        match self {
            Self::Node(material) => material.did(),
            Self::App(record) => record.material.did(),
        }
    }

    /// Parses a key file.
    pub(crate) fn decode(content: &[u8]) -> Result<Self, KeystoreFormatError> {
        let text = std::str::from_utf8(content).map_err(|_| KeystoreFormatError::Malformed)?;
        let body = text
            .strip_suffix('\n')
            .ok_or(KeystoreFormatError::Malformed)?;
        let lines: Vec<&str> = body.split('\n').collect();
        match lines.len() {
            2 => KeyMaterial::decode(content).map(Self::Node),
            8 => {
                let split = lines[0].len() + lines[1].len() + 2;
                let material = KeyMaterial::decode(&content[..split])?;
                let field = |index: usize, name: &str| {
                    lines[index]
                        .strip_prefix(name)
                        .and_then(|rest| rest.strip_prefix(' '))
                        .ok_or(KeystoreFormatError::Malformed)
                };
                let installation = field(2, "installation")?;
                let owner = field(3, "owner")?;
                let generation = parse_decimal(field(4, "generation")?)?;
                let origin = field(5, "origin")?;
                let rev = parse_decimal(field(6, "rev")?)?;
                let state = match field(7, "state")? {
                    "enabled" => KeyState::Enabled,
                    "disabled" => KeyState::Disabled,
                    _ => return Err(KeystoreFormatError::Malformed),
                };
                if !valid_installation(installation) || !valid_origin(origin) || rev == 0 {
                    return Err(KeystoreFormatError::Malformed);
                }
                if owner.len() != 64 || !is_lower_hex(owner) {
                    return Err(KeystoreFormatError::Malformed);
                }
                let owner =
                    DidNostr::from_hex(owner).map_err(|_| KeystoreFormatError::Malformed)?;
                Ok(Self::App(AppRecord {
                    material,
                    meta: AppKeyMeta {
                        installation: installation.to_owned(),
                        owner,
                        generation,
                        origin: origin.to_owned(),
                    },
                    rev,
                    state,
                }))
            }
            _ => Err(KeystoreFormatError::Malformed),
        }
    }

    /// Serialises the record.
    pub(crate) fn encode(&self) -> Zeroizing<Vec<u8>> {
        match self {
            Self::Node(material) => material.encode(),
            Self::App(record) => record.encode(),
        }
    }
}

/// Parses a canonical decimal number: digits only, no leading zero.
fn parse_decimal(text: &str) -> Result<u64, KeystoreFormatError> {
    if text.is_empty()
        || !text.bytes().all(|b| b.is_ascii_digit())
        || (text.len() > 1 && text.starts_with('0'))
    {
        return Err(KeystoreFormatError::Malformed);
    }
    text.parse().map_err(|_| KeystoreFormatError::Malformed)
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `name` is the file name of a key record: 64 lower-case hex.
pub(crate) fn is_key_file_name(name: &str) -> bool {
    name.len() == 64 && is_lower_hex(name)
}

/// An installation identifier: 1 to 64 of `a-z`, `0-9` and `-`, the
/// tenant routes' segment grammar.
pub(crate) fn valid_installation(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_INSTALLATION_LEN
        && text
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// A canonical origin: `http://` or `https://`, then a lower-case host
/// (letters, digits, `-` and `.`, or a bracketed IPv6 literal of hex digits
/// and `:`), then an optional `:port` of 1 to 5 digits without a leading
/// zero, and nothing else. No user information, path, query, fragment or
/// trailing slash.
pub(crate) fn valid_origin(text: &str) -> bool {
    if text.len() > MAX_ORIGIN_LEN {
        return false;
    }
    let Some(authority) = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
    else {
        return false;
    };
    let (host_ok, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return false;
        };
        let host_ok = !host.is_empty()
            && host
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f' | b':'));
        let port = match after {
            "" => None,
            other => match other.strip_prefix(':') {
                Some(port) => Some(port),
                None => return false,
            },
        };
        (host_ok, port)
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        let host_ok = !host.is_empty()
            && !host.starts_with(['.', '-'])
            && !host.ends_with(['.', '-'])
            && host
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.'));
        (host_ok, port)
    };
    let port_ok = port.is_none_or(|port| {
        !port.is_empty()
            && port.len() <= 5
            && port.bytes().all(|b| b.is_ascii_digit())
            && !port.starts_with('0')
            && port.parse::<u16>().is_ok()
    });
    host_ok && port_ok
}

/// The `keys` directory, opened once and checked like the state directory:
/// a real directory owned by this process's user, with no group or other
/// write permission. Every operation is relative to the open handle.
pub(crate) struct KeysDir {
    dir: StateDir,
}

/// What a scan of the `keys` directory found.
pub(crate) struct Scan {
    /// Whether the version marker exists (its version was checked).
    pub(crate) marker: bool,
    /// Every node-key record, normally one.
    pub(crate) nodes: Vec<KeyMaterial>,
    /// Every application key record.
    pub(crate) apps: Vec<AppRecord>,
    /// Names of entries that are not usable: unparsable, a name that is not
    /// the record's public key, a wrong type, owner or mode, or an unknown
    /// name.
    pub(crate) damaged: Vec<String>,
    /// Whether the recipients file exists.
    pub(crate) recipients: bool,
}

impl Scan {
    /// Whether the directory holds no key, marker or damaged entry (a
    /// recipients file may be present).
    pub(crate) fn is_empty(&self) -> bool {
        !self.marker && self.nodes.is_empty() && self.apps.is_empty() && self.damaged.is_empty()
    }
}

impl KeysDir {
    /// Opens and checks the `keys` directory.
    pub(crate) fn open(path: &Path) -> Result<Self, KeysError> {
        StateDir::open(path)
            .map(|dir| Self { dir })
            .map_err(KeysError::Directory)
    }

    fn io(&self, operation: &'static str, name: &str, err: impl Into<std::io::Error>) -> KeysError {
        KeysError::Io {
            operation,
            path: self.dir.display_path(name),
            source: err.into(),
        }
    }

    /// Syncs the directory's entries.
    pub(crate) fn sync(&self) -> Result<(), KeysError> {
        testpoint::point("keys:sync")
            .map_err(|err| self.io("syncing the keys directory", "", err))?;
        self.dir.sync().map_err(KeysError::Directory)
    }

    /// Lists the entries, `.` and `..` excluded, sorted by name, each with
    /// its raw name (for operations) and a lossy UTF-8 form (for matching
    /// and display). At most [`MAX_DIR_ENTRIES`]: a directory holding more
    /// is refused as soon as the bound is passed.
    pub(crate) fn names(&self) -> Result<Vec<Entry>, KeysError> {
        let fd = rfs::openat(
            self.dir.handle(),
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|err| self.io("listing the keys directory", "", err))?;
        let mut dir = rfs::Dir::read_from(&fd)
            .map_err(|err| self.io("listing the keys directory", "", err))?;
        let mut names = Vec::new();
        while let Some(entry) = dir.read() {
            let entry = entry.map_err(|err| self.io("listing the keys directory", "", err))?;
            let raw = entry.file_name();
            if raw == c"." || raw == c".." {
                continue;
            }
            if names.len() == MAX_DIR_ENTRIES {
                return Err(KeysError::TooManyEntries {
                    max: MAX_DIR_ENTRIES,
                });
            }
            names.push(Entry::new(raw));
        }
        names.sort_by(|a, b| a.raw.cmp(&b.raw));
        Ok(names)
    }

    /// Reads a file of at most `max` bytes, refusing a symlink, a non-regular
    /// file, another owner or a mode wider than `0600`. `None` when absent.
    pub(crate) fn read_file(
        &self,
        name: &str,
        max: usize,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, KeysError> {
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
        let fd = match rfs::openat(self.dir.handle(), name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP) => return Err(KeysError::Directory(KeystoreError::Symlink)),
            Err(Errno::NXIO) => return Err(KeysError::Directory(KeystoreError::NotRegularFile)),
            Err(err) => return Err(self.io("opening a keystore file", name, err)),
        };
        let file = File::from(fd);
        let meta = file
            .metadata()
            .map_err(|err| self.io("inspecting a keystore file", name, err))?;
        keystore::check_key_metadata(&meta, self.dir.euid()).map_err(KeysError::Directory)?;
        let content = keystore::read_limited(&file, max)
            .map_err(|err| self.io("reading a keystore file", name, err))?
            .ok_or(KeysError::Directory(KeystoreError::Format(
                KeystoreFormatError::Malformed,
            )))?;
        Ok(Some(content))
    }

    /// Writes `content` to a new exclusive temporary file with mode `0600`
    /// and syncs it. Returns its name and the open file.
    fn write_temp(&self, content: &[u8]) -> Result<TempName<'_>, KeysError> {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).map_err(|_| KeysError::Randomness)?;
        let name = format!(
            "{TEMP_PREFIX}{}-{}",
            std::process::id(),
            hex::encode(suffix)
        );
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let owner_rw = Mode::RUSR | Mode::WUSR;
        let fd = rfs::openat(self.dir.handle(), name.as_str(), flags, owner_rw)
            .map_err(|err| self.io("creating a temporary keystore file", &name, err))?;
        let temp = TempName {
            dir: self,
            name,
            armed: true,
        };
        rfs::fchmod(&fd, owner_rw)
            .map_err(|err| self.io("setting a temporary file's mode", &temp.name, err))?;
        let mut file = File::from(fd);
        let meta = file
            .metadata()
            .map_err(|err| self.io("inspecting a temporary file", &temp.name, err))?;
        if meta.mode() & 0o7777 != 0o600 {
            return Err(KeysError::Directory(KeystoreError::UnexpectedMode {
                mode: meta.mode() & 0o7777,
            }));
        }
        file.write_all(content)
            .and_then(|()| file.sync_all())
            .and_then(|()| testpoint::point("keys:temp-written"))
            .map_err(|err| self.io("writing a temporary keystore file", &temp.name, err))?;
        Ok(temp)
    }

    /// Replaces `name` with `content` whole: temporary file, sync, rename,
    /// directory sync. Returns only after the directory sync.
    pub(crate) fn replace(&self, name: &str, content: &[u8]) -> Result<(), KeysError> {
        let mut temp = self.write_temp(content)?;
        rfs::renameat(
            self.dir.handle(),
            temp.name.as_str(),
            self.dir.handle(),
            name,
        )
        .map_err(|err| self.io("renaming a keystore file into place", name, err))?;
        temp.armed = false;
        testpoint::point("keys:renamed")
            .map_err(|err| self.io("renaming a keystore file into place", name, err))?;
        self.sync()
    }

    /// Creates `name` with `content` unless it exists: temporary file, sync,
    /// hard link (which fails if the name exists), unlink of the temporary,
    /// directory sync. Returns only after the directory sync.
    pub(crate) fn create_new(&self, name: &str, content: &[u8]) -> Result<Created, KeysError> {
        self.create_linked(name, content)
            .map_err(|failed| failed.error)
    }

    /// As [`create_new`](Self::create_new), saying on failure whether the
    /// file was already linked under `name`. The link is the commit point:
    /// after it the file exists under its name even if removing the
    /// temporary or syncing the directory then fails.
    fn create_linked(&self, name: &str, content: &[u8]) -> Result<Created, CreateFailed> {
        let unlinked = |error| CreateFailed {
            linked: false,
            error,
        };
        let temp = self.write_temp(content).map_err(unlinked)?;
        let outcome = match rfs::linkat(
            self.dir.handle(),
            temp.name.as_str(),
            self.dir.handle(),
            name,
            AtFlags::empty(),
        ) {
            Ok(()) => Created::Written,
            Err(Errno::EXIST) => Created::AlreadyExists,
            Err(err) => return Err(unlinked(self.io("linking a keystore file", name, err))),
        };
        let linked = |error| CreateFailed {
            linked: matches!(outcome, Created::Written),
            error,
        };
        testpoint::point("keys:linked")
            .map_err(|err| linked(self.io("removing a temporary file", &temp.name, err)))?;
        temp.remove().map_err(linked)?;
        self.sync().map_err(linked)?;
        Ok(outcome)
    }

    /// Unlinks `name` and syncs the directory. `false` when it was absent.
    ///
    /// The directory is synced in both cases: an earlier call may have
    /// unlinked the name and then failed its sync, and a retry must not
    /// answer before the unlink is durable.
    pub(crate) fn remove(&self, name: &str) -> Result<bool, KeysError> {
        let removed = match rfs::unlinkat(self.dir.handle(), name, AtFlags::empty()) {
            Ok(()) => true,
            Err(Errno::NOENT) => false,
            Err(err) => return Err(self.io("removing a keystore file", name, err)),
        };
        testpoint::point("keys:unlinked")
            .map_err(|err| self.io("removing a keystore file", name, err))?;
        self.sync()?;
        Ok(removed)
    }

    /// Scans the directory: removes leftover temporary files (and syncs),
    /// checks the marker's version, and reads every key record.
    ///
    /// A key record whose name is not its public key, that does not parse,
    /// or whose type, owner or mode is wrong is listed as damaged and not
    /// returned. So is any unknown name.
    pub(crate) fn scan(&self) -> Result<Scan, KeysError> {
        let mut scan = Scan {
            marker: false,
            nodes: Vec::new(),
            apps: Vec::new(),
            damaged: Vec::new(),
            recipients: false,
        };
        let mut removed = false;
        for entry in self.names()? {
            let Entry { raw, name } = entry;
            let bytes = raw.as_bytes();
            if bytes.starts_with(TEMP_PREFIX.as_bytes())
                || bytes.starts_with(keystore::TEMP_PREFIX.as_bytes())
            {
                // The raw name, never the lossy one: a name that is not
                // UTF-8 must still be the one unlinked.
                match rfs::unlinkat(self.dir.handle(), raw.as_c_str(), AtFlags::empty()) {
                    Ok(()) => removed = true,
                    Err(Errno::NOENT) => {}
                    Err(err) => return Err(self.io("removing a temporary file", &name, err)),
                }
            } else if name == KEYS_MARKER_FILE {
                self.check_marker()?;
                scan.marker = true;
            } else if name == RECIPIENTS_FILE {
                scan.recipients = true;
            } else if is_key_file_name(&name) {
                match self.read_record(&name) {
                    Some(Record::Node(material)) => scan.nodes.push(material),
                    Some(Record::App(record)) => {
                        if scan.apps.len() == MAX_APP_KEYS {
                            return Err(KeysError::TooManyKeys {
                                count: MAX_APP_KEYS + 1,
                            });
                        }
                        scan.apps.push(record);
                    }
                    None => scan.damaged.push(name),
                }
            } else {
                scan.damaged.push(name);
            }
        }
        if removed {
            self.sync()?;
        }
        Ok(scan)
    }

    /// Reads one key record, or `None` when it is unusable for any reason.
    fn read_record(&self, name: &str) -> Option<Record> {
        let content = self.read_file(name, MAX_RECORD_LEN).ok()??;
        let record = Record::decode(&content).ok()?;
        (record.pk().to_hex() == name).then_some(record)
    }

    /// Checks the marker's content and version.
    fn check_marker(&self) -> Result<(), KeysError> {
        let content = self
            .read_file(KEYS_MARKER_FILE, MAX_SMALL_FILE_LEN)?
            .ok_or(KeysError::MarkerMalformed)?;
        let text = std::str::from_utf8(&content).map_err(|_| KeysError::MarkerMalformed)?;
        let version = text
            .strip_prefix(MARKER_PREFIX)
            .and_then(|rest| rest.strip_suffix('\n'))
            .ok_or(KeysError::MarkerMalformed)?;
        let version = parse_decimal(version).map_err(|_| KeysError::MarkerMalformed)?;
        if version == u64::from(KEYS_FORMAT_VERSION) {
            Ok(())
        } else {
            Err(KeysError::UnsupportedVersion { found: version })
        }
    }

    /// Writes the version marker unless it exists.
    pub(crate) fn write_marker(&self) -> Result<(), KeysError> {
        let content = format!("{MARKER_PREFIX}{KEYS_FORMAT_VERSION}\n");
        self.create_new(KEYS_MARKER_FILE, content.as_bytes())
            .map(drop)
    }

    /// Writes a new key record under its public key's name.
    pub(crate) fn create_record(&self, record: &Record) -> Result<Created, KeysError> {
        self.create_new(&record.pk().to_hex(), &record.encode())
    }

    /// As [`create_record`](Self::create_record), saying on failure whether
    /// the record was already linked under its name.
    pub(crate) fn create_record_linked(&self, record: &Record) -> Result<Created, CreateFailed> {
        self.create_linked(&record.pk().to_hex(), &record.encode())
    }

    /// Replaces an application key's record whole.
    pub(crate) fn replace_record(&self, record: &AppRecord) -> Result<(), KeysError> {
        self.replace(&record.material.did().to_hex(), &record.encode())
    }

    /// Opens the keystore for serving.
    ///
    /// - A directory with no key, marker or damaged entry (a recipients
    ///   file may exist) is a first start: a fresh node key is written,
    ///   then the marker.
    /// - A directory with no marker and exactly one node key and nothing
    ///   else is an interrupted first start or `keymove`: the marker is
    ///   written.
    /// - Otherwise the marker must exist with version 2 and there must be
    ///   exactly one node key.
    pub(crate) fn load_for_serving(&self) -> Result<Loaded, KeysError> {
        let mut scan = self.scan()?;
        if scan.is_empty() {
            let material = KeyMaterial::generate().map_err(KeysError::Directory)?;
            self.create_record(&Record::Node(material))?;
            self.write_marker()?;
            scan = self.scan()?;
        } else if !scan.marker {
            if scan.nodes.len() == 1 && scan.apps.is_empty() && scan.damaged.is_empty() {
                self.write_marker()?;
                scan = self.scan()?;
            } else {
                return Err(KeysError::NoMarker);
            }
        }
        let count = scan.nodes.len();
        let node = match count {
            0 => return Err(KeysError::NodeKeyMissing),
            1 => scan.nodes.pop().ok_or(KeysError::NodeKeyMissing)?,
            _ => return Err(KeysError::MultipleNodeKeys { count }),
        };
        if scan.apps.len() > MAX_APP_KEYS {
            return Err(KeysError::TooManyKeys {
                count: scan.apps.len(),
            });
        }
        Ok(Loaded {
            node,
            apps: scan.apps,
            damaged: scan.damaged,
        })
    }

    /// Reads the export recipients afresh. An absent file is an empty list.
    pub(crate) fn read_recipients(&self) -> Result<Vec<PqRecipient>, KeysError> {
        let Some(content) = self.read_file(RECIPIENTS_FILE, MAX_SMALL_FILE_LEN)? else {
            return Ok(Vec::new());
        };
        parse_recipients(&content)
    }

    /// Replaces the export recipients file whole.
    pub(crate) fn write_recipients(&self, recipients: &[PqRecipient]) -> Result<(), KeysError> {
        check_recipient_list(recipients)?;
        let mut text = String::new();
        for recipient in recipients {
            text.push_str(&recipient.to_string());
            text.push('\n');
        }
        self.replace(RECIPIENTS_FILE, text.as_bytes())
    }
}

/// Parses the recipients file: one post-quantum recipient per line, each
/// line ending in `\n`, no blank line, at most [`MAX_BACKUP_RECIPIENTS`],
/// no duplicate.
fn parse_recipients(content: &[u8]) -> Result<Vec<PqRecipient>, KeysError> {
    let text = std::str::from_utf8(content).map_err(|_| KeysError::RecipientsMalformed)?;
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let body = text
        .strip_suffix('\n')
        .ok_or(KeysError::RecipientsMalformed)?;
    let recipients = body
        .split('\n')
        .map(|line| {
            line.parse::<PqRecipient>()
                .map_err(|_| KeysError::RecipientsMalformed)
        })
        .collect::<Result<Vec<_>, _>>()?;
    check_recipient_list(&recipients)?;
    Ok(recipients)
}

fn check_recipient_list(recipients: &[PqRecipient]) -> Result<(), KeysError> {
    if recipients.len() > MAX_BACKUP_RECIPIENTS {
        return Err(KeysError::RecipientsMalformed);
    }
    for (index, recipient) in recipients.iter().enumerate() {
        if recipients[..index].contains(recipient) {
            return Err(KeysError::RecipientsMalformed);
        }
    }
    Ok(())
}

/// The keystore as loaded for serving.
pub(crate) struct Loaded {
    pub(crate) node: KeyMaterial,
    pub(crate) apps: Vec<AppRecord>,
    pub(crate) damaged: Vec<String>,
}

/// A temporary file name, removed when dropped while armed.
/// One entry of the `keys` directory.
pub(crate) struct Entry {
    /// The name as the directory holds it.
    pub(crate) raw: CString,
    /// The name as UTF-8, with any invalid byte replaced.
    pub(crate) name: String,
}

impl Entry {
    fn new(raw: &CStr) -> Self {
        Self {
            raw: raw.to_owned(),
            name: raw.to_string_lossy().into_owned(),
        }
    }
}

/// A failed create: the error, and whether the file was linked under its
/// name before it.
pub(crate) struct CreateFailed {
    /// Whether the new file exists under its final name.
    pub(crate) linked: bool,
    /// What failed.
    pub(crate) error: KeysError,
}

struct TempName<'dir> {
    dir: &'dir KeysDir,
    name: String,
    armed: bool,
}

impl TempName<'_> {
    fn remove(mut self) -> Result<(), KeysError> {
        rfs::unlinkat(self.dir.dir.handle(), self.name.as_str(), AtFlags::empty())
            .map_err(|err| self.dir.io("removing a temporary file", &self.name, err))?;
        self.armed = false;
        Ok(())
    }
}

impl Drop for TempName<'_> {
    fn drop(&mut self) {
        if self.armed {
            // Best effort; a leftover is removed at the next start.
            let _ = rfs::unlinkat(self.dir.dir.handle(), self.name.as_str(), AtFlags::empty());
        }
    }
}

/// Replaces the export recipients in the `keys` directory at `keys_dir`.
///
/// This is what the `signer-recipients` one-off runs. The list must hold 1
/// to [`MAX_BACKUP_RECIPIENTS`] distinct post-quantum recipients. The file is
/// replaced whole and synced; a running signer reads it afresh at its next
/// export, so no restart is needed.
///
/// # Errors
///
/// Returns [`KeysError::Directory`] when the directory fails its checks,
/// [`KeysError::RecipientsMalformed`] for an empty, oversized or duplicated
/// list, and [`KeysError::Io`] when the write fails.
pub fn set_recipients(keys_dir: &Path, recipients: &[PqRecipient]) -> Result<(), KeysError> {
    if recipients.is_empty() {
        return Err(KeysError::RecipientsMalformed);
    }
    KeysDir::open(keys_dir)?.write_recipients(recipients)
}

/// Reads the export recipients configured in the `keys` directory at
/// `keys_dir`; an empty list when none is configured.
///
/// # Errors
///
/// As for [`set_recipients`], and [`KeysError::RecipientsMalformed`] when the
/// file does not parse.
pub fn recipients(keys_dir: &Path) -> Result<Vec<PqRecipient>, KeysError> {
    KeysDir::open(keys_dir)?.read_recipients()
}

/// Why the `keys` directory cannot be used.
///
/// No variant carries key material.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum KeysError {
    /// The directory or a file in it failed a check, or a version 1
    /// operation failed.
    #[error("keystore directory refused")]
    Directory(#[source] KeystoreError),
    /// The marker names a version this crate does not know.
    #[error(
        "keystore directory version {found} is not supported (expected {KEYS_FORMAT_VERSION})"
    )]
    UnsupportedVersion {
        /// The version the marker names.
        found: u64,
    },
    /// The marker's content is not a marker.
    #[error("keystore directory marker is malformed")]
    MarkerMalformed,
    /// The directory holds files but no marker, and is not an interrupted
    /// first start.
    #[error("keystore directory holds files but no version marker")]
    NoMarker,
    /// The directory has a marker but no node key.
    #[error("keystore directory holds no node key")]
    NodeKeyMissing,
    /// The directory holds more than one node key.
    #[error("keystore directory holds {count} node keys; exactly one is allowed")]
    MultipleNodeKeys {
        /// How many node-key records were found.
        count: usize,
    },
    /// The directory holds more entries than a keystore can: more than
    /// [`MAX_APP_KEYS`] and the few other files it may hold. Nothing was
    /// read.
    #[error("keystore directory holds more than {max} entries")]
    TooManyEntries {
        /// The most entries a scan reads.
        max: usize,
    },
    /// The directory holds more application keys than [`MAX_APP_KEYS`].
    #[error("keystore directory holds {count} application keys; at most {MAX_APP_KEYS} allowed")]
    TooManyKeys {
        /// How many were found; a scan stops at the first beyond the bound.
        count: usize,
    },
    /// A restore was asked to install into a `keys` directory that already
    /// holds a key, a marker or another entry; nothing was written.
    #[error("keys directory is not empty; a restore installs only into an empty one")]
    NotEmpty,
    /// The recipients file or list is not 0 to 32 distinct post-quantum
    /// recipients, one per line.
    #[error("export recipients are malformed")]
    RecipientsMalformed,
    /// The operating system's random source failed.
    #[error("the system random source failed")]
    Randomness,
    /// A filesystem operation failed.
    #[error("{operation} at {}", path.display())]
    Io {
        /// What was being done.
        operation: &'static str,
        /// The path involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// S13: a directory with more entries than a keystore can hold is
    /// refused before any record is read, not scanned whole into the
    /// damaged list.
    #[test]
    fn a_scan_is_bounded() {
        let dir = tempfile::tempdir().expect("tempdir");
        let keys = dir.path().join("keys");
        std::fs::create_dir(&keys).expect("keys dir");
        std::fs::set_permissions(&keys, std::fs::Permissions::from_mode(0o700)).expect("mode");
        let opened = KeysDir::open(&keys).expect("open");
        opened.load_for_serving().expect("first start");
        // The node key and the marker are two entries already.
        for at in 0..MAX_DIR_ENTRIES - 2 {
            std::fs::write(keys.join(format!("junk-{at:05}")), b"").expect("plant");
        }
        let at_bound = opened.scan().expect("at the bound");
        assert_eq!(at_bound.damaged.len(), MAX_DIR_ENTRIES - 2, "all listed");
        std::fs::write(keys.join("junk-over"), b"").expect("plant");
        assert!(
            matches!(
                opened.load_for_serving(),
                Err(KeysError::TooManyEntries { max }) if max == MAX_DIR_ENTRIES
            ),
            "refused one past the bound"
        );
    }

    #[test]
    fn origins() {
        for good in [
            "https://node.example",
            "http://127.0.0.1:8443",
            "https://a-b.c:1",
            "http://[::1]:7070",
        ] {
            assert!(valid_origin(good), "accepted: {good}");
        }
        for bad in [
            "",
            "ftp://x",
            "https://",
            "https://x/",
            "https://x/pods",
            "https://X.example",
            "https://u@x",
            "https://x:0",
            "https://x:080",
            "https://x:65536",
            "https://x?q",
            "https://x#f",
            "https://x\nstate enabled",
            "https://x y",
            "https://.x",
        ] {
            assert!(!valid_origin(bad), "refused: {bad:?}");
        }
    }

    #[test]
    fn installations() {
        assert!(valid_installation("report-1"), "segment grammar");
        for bad in ["", "A", "a b", "a\nb", "a/b", &"a".repeat(65)] {
            assert!(!valid_installation(bad), "refused: {bad:?}");
        }
    }

    #[test]
    fn app_record_round_trip_and_injection_is_impossible() {
        let material = KeyMaterial::generate().expect("key");
        let owner = KeyMaterial::generate().expect("key").did();
        let record = AppRecord {
            material,
            meta: AppKeyMeta {
                installation: "inst-1".to_owned(),
                owner,
                generation: 3,
                origin: "https://node.example".to_owned(),
            },
            rev: 7,
            state: KeyState::Disabled,
        };
        let encoded = record.encode();
        let Ok(Record::App(back)) = Record::decode(&encoded) else {
            panic!("decodes as an application record");
        };
        assert_eq!(back.meta, record.meta, "attributes survive");
        assert_eq!(
            (back.rev, back.state),
            (7, KeyState::Disabled),
            "state survives"
        );
        // A ninth line (as an injected newline would make) is malformed.
        let mut longer = encoded.to_vec();
        longer.extend_from_slice(b"state enabled\n");
        assert!(Record::decode(&longer).is_err(), "extra line refused");
    }
}
