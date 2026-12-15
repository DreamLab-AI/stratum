//! The files the split claim passes between the host and the operator's
//! machine, and the one derivation both halves repeat.
//!
//! A guided deployment claims a node in two halves. The host flow holds the
//! bootstrap token and asks the node for a claim challenge; the operator's
//! machine holds the key and signs. They meet in a directory on the host (the
//! *exchange directory*) that holds four public files:
//!
//! | File | Written by | Type |
//! |---|---|---|
//! | [`CHALLENGE_FILE`] | the host | [`ChallengeFile`] |
//! | [`AUTHORIZATION_FILE`] | the operator's machine | one line, see [`parse_authorization`] |
//! | [`RESULT_FILE`] | the host | [`ResultFile`] |
//! | [`SETTLED_FILE`] | the host | [`SettledFile`] |
//!
//! Nothing here is a new signature, token or envelope format. The claim body
//! is [`stratum_node_core::ClaimBody`], and the authorisation is the NIP-98 `Authorization`
//! header value every signed Stratum request already carries. These types are
//! plain data with a version number, and each is parsed strictly: an unknown
//! member, a wrong version or an over-long file is refused. The module is
//! pure, like the rest of the crate: it reads and writes no file. Whoever
//! reads a file must bound its size first (the `MAX_*_BYTES` constants).
//!
//! # Examples
//!
//! ```
//! use stratum_node_config::exchange::{parse_authorization, AUTHORIZATION_FILE};
//!
//! assert_eq!(AUTHORIZATION_FILE, "authorization");
//! // One line, optionally ended by a single newline.
//! assert_eq!(parse_authorization(b"Nostr abc\n").unwrap(), "Nostr abc");
//! assert!(parse_authorization(b"Nostr abc\r\nsecond").is_err());
//! ```

use serde::{Deserialize, Serialize};
use stratum_node_core::{ChallengeId, DidNostr, Sha256Digest, UnixTime};

use crate::{preview, schema, Change};

/// The version of every exchange file this module writes and reads.
pub const EXCHANGE_VERSION: u32 = 1;
/// The file name of [`ChallengeFile`].
pub const CHALLENGE_FILE: &str = "challenge.json";
/// The file name of the signed request header.
pub const AUTHORIZATION_FILE: &str = "authorization";
/// The file name of [`ResultFile`].
pub const RESULT_FILE: &str = "result.json";
/// How the operator's machine must write [`AUTHORIZATION_FILE`]: to another
/// name in the same directory, then rename it into place. The host removes a
/// value it cannot parse, so a value written in place over `ssh` could be
/// unlinked half written.
pub const AUTHORIZATION_WRITE_RULE: &str =
    "write the authorization to a temporary name in the exchange directory, then rename it to `authorization`";
/// The file name of [`SettledFile`].
pub const SETTLED_FILE: &str = "settled.json";
/// The most bytes of [`CHALLENGE_FILE`] that are read.
pub const MAX_CHALLENGE_BYTES: usize = 64 * 1024;
/// The most bytes of [`AUTHORIZATION_FILE`] that are read: 4 KiB.
pub const MAX_AUTHORIZATION_BYTES: usize = 4096;
/// The most bytes of [`RESULT_FILE`] that are read.
pub const MAX_RESULT_BYTES: usize = 4096;
/// The most bytes of [`SETTLED_FILE`] that are read.
pub const MAX_SETTLED_BYTES: usize = 4096;
/// The name of the host command the operator's machine runs over `ssh` before
/// it signs anything: `stratum-deploy check-node --admin-port <port> --account
/// <name> --expect-node <DID>`.
///
/// It runs as the operator's own login, needs no root, and checks now, on the
/// host, that every socket that could answer `127.0.0.1:<port>` belongs to the
/// named node daemon account and that the node there reports the DID given. On
/// success it prints one line, [`node_check_reply`], and exits 0.
pub const NODE_CHECK_COMMAND: &str = "check-node";
/// The most bytes of the check's reply that are read.
pub const MAX_NODE_CHECK_BYTES: usize = 512;

/// The one line [`NODE_CHECK_COMMAND`] prints when its checks pass:
/// `stratum-check-node 1 <node DID> <user ID of the node account>`.
///
/// ```
/// use stratum_node_config::exchange::{node_check_reply, parse_node_check_reply};
/// # let did = stratum_node_core::NostrSecretKey::from_hex(&"02".repeat(32)).unwrap().public();
/// let line = node_check_reply(did, 991);
/// assert_eq!(parse_node_check_reply(line.as_bytes()), Some((did, 991)));
/// assert_eq!(parse_node_check_reply(b"ok"), None);
/// ```
#[must_use]
pub fn node_check_reply(node: DidNostr, uid: u32) -> String {
    format!("stratum-check-node {EXCHANGE_VERSION} {node} {uid}\n")
}

/// Whether `name` is a plain account name, `^[a-z_][a-z0-9_-]{0,31}$`: the one
/// alphabet the host flow records in [`SettledFile`] and the operator's machine
/// accepts, so that a name one side writes is never refused by the other.
#[must_use]
pub fn is_plain_account_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Parses [`node_check_reply`] strictly: exactly that line, of this version,
/// with nothing before or after it. `None` for anything else.
#[must_use]
pub fn parse_node_check_reply(bytes: &[u8]) -> Option<(DidNostr, u32)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let line = text.strip_suffix('\n')?;
    let mut words = line.split(' ');
    let (tag, version, did, uid) = (words.next()?, words.next()?, words.next()?, words.next()?);
    if words.next().is_some()
        || tag != "stratum-check-node"
        || version != EXCHANGE_VERSION.to_string()
        || uid.is_empty()
        || !uid.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((did.parse().ok()?, uid.parse().ok()?))
}

/// `challenge.json`: the node's challenge, the change list it was issued
/// for, and the host's clock reading.
///
/// The operator's machine re-derives the initial configuration from
/// [`changes`](Self::changes) with its own seed, so it can show what it is
/// asked to sign and refuse a claim whose hash it cannot reproduce. Nothing
/// in it is secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChallengeFile {
    /// [`EXCHANGE_VERSION`].
    pub version: u32,
    /// The instance name the host flow is deploying.
    pub instance: String,
    /// The node's DID, as `/readyz` reported it.
    pub node: DidNostr,
    /// The operator's DID the challenge was requested for.
    pub claimant: DidNostr,
    /// The node's challenge ID.
    pub challenge_id: ChallengeId,
    /// The claim body exactly as the node issued it. These are the bytes that
    /// are signed, so they are kept as text and never re-encoded.
    pub claim_body: String,
    /// The URL to sign: the host's own loopback admin URL for the claim route.
    pub url: String,
    /// The method to sign, `POST`.
    pub method: String,
    /// When the challenge expires.
    pub expires_at: UnixTime,
    /// The host's clock when the file was written, in seconds, so the
    /// operator's machine can refuse to sign across a skewed clock.
    pub host_time: UnixTime,
    /// The loopback admin port of the node.
    pub admin_port: u16,
    /// The base revision the changes apply to (the seed revision, 0).
    pub base_revision: u64,
    /// The change list the host sent with the challenge request.
    pub changes: Vec<Change>,
}

/// `result.json`: the node's answer to the claim, written by the host after a
/// successful claim.
///
/// It is output only. The directory is writable by the operator's own login,
/// so the host never reads it back as a fact: it keeps its own record in its
/// root-only state file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultFile {
    /// [`EXCHANGE_VERSION`].
    pub version: u32,
    /// The DID the node bound as administrator.
    pub administrator: DidNostr,
    /// The node's DID.
    pub node_did: DidNostr,
    /// The revision the claim committed.
    pub revision: u64,
    /// The public configuration hash the node reported.
    pub public_config_hash: Sha256Digest,
}

/// `settled.json`: the host's statement that the claim and the node's restart
/// for the canonical origin are over.
///
/// The host removes any earlier copy when a run starts and writes this one
/// only after it has checked that the node's port is answered by the node
/// daemon account alone and that the node's `/readyz` names the DID the host
/// pinned. The operator's machine uses it as the signal that the host has
/// finished, and for nothing else: it is a statement made at one moment, in a
/// directory the operator's login can write, so a copy left from an earlier
/// run says nothing about who answers the port now. Every run of
/// `stratum connect` therefore also asks the host to check the port again
/// (see [`NODE_CHECK_COMMAND`]) and reads the answer from that command's own
/// output, before it sends a signed request.
///
/// # Compatibility
///
/// [`node_account`](Self::node_account) and [`written_at`](Self::written_at)
/// are optional and are left out of the encoding when they are `None`, so a
/// file written without them still parses. The type has public fields and is
/// not `#[non_exhaustive]`, so code that builds it with a struct literal must
/// name the two new members (`..Default::default()` is not available because
/// the node DID has no default). An older reader refuses a file that carries
/// them, because unknown members are refused: that fails closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettledFile {
    /// [`EXCHANGE_VERSION`].
    pub version: u32,
    /// The node's DID, as the host checked it.
    pub node_did: DidNostr,
    /// The node daemon account whose socket must own the loopback admin port,
    /// by name. The host's own check looks the account up on the host each time
    /// it runs. `None` in a file written by a host that predates the check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_account: Option<String>,
    /// The host's clock, in Unix seconds, when the file was written. For the
    /// operator's information; never evidence on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_at: Option<UnixTime>,
}

impl SettledFile {
    /// Encodes the file as pretty JSON ending in a newline.
    ///
    /// # Panics
    /// Never: every member encodes.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(self).expect("a settled file encodes");
        bytes.push(b'\n');
        bytes
    }

    /// Parses `bytes` strictly.
    ///
    /// # Errors
    /// [`ExchangeError`] for an over-long file, an unknown or missing member,
    /// or another version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ExchangeError> {
        let file: Self = parse(bytes, SETTLED_FILE, MAX_SETTLED_BYTES)?;
        if file.version != EXCHANGE_VERSION {
            return Err(ExchangeError::Version {
                file: SETTLED_FILE,
                found: file.version,
            });
        }
        Ok(file)
    }
}

/// Why an exchange file was refused. The text names the check, never the
/// file's contents.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ExchangeError {
    /// The file is longer than the limit for its kind.
    #[error("the {file} file is larger than {limit} bytes")]
    TooLarge {
        /// The file's name.
        file: &'static str,
        /// The limit.
        limit: usize,
    },
    /// The file is not the JSON this version defines (a missing or unknown
    /// member, a wrong type, or not UTF-8).
    #[error("the {file} file is not a version {EXCHANGE_VERSION} {file} document")]
    Malformed {
        /// The file's name.
        file: &'static str,
    },
    /// The file names another version than [`EXCHANGE_VERSION`].
    #[error("the {file} file is version {found}, not {EXCHANGE_VERSION}")]
    Version {
        /// The file's name.
        file: &'static str,
        /// The version found.
        found: u32,
    },
    /// The authorisation is empty, has a line break inside it, is not ASCII,
    /// or does not start with `Nostr `.
    #[error("the authorization file is not one line starting with \"Nostr \"")]
    Authorization,
}

impl ChallengeFile {
    /// Encodes the file as pretty JSON ending in a newline.
    ///
    /// # Panics
    /// Never: every member encodes.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(self).expect("a challenge file encodes");
        bytes.push(b'\n');
        bytes
    }

    /// Parses `bytes` strictly.
    ///
    /// # Errors
    /// [`ExchangeError`] for an over-long file, an unknown or missing member,
    /// or another version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ExchangeError> {
        let file: Self = parse(bytes, CHALLENGE_FILE, MAX_CHALLENGE_BYTES)?;
        if file.version != EXCHANGE_VERSION {
            return Err(ExchangeError::Version {
                file: CHALLENGE_FILE,
                found: file.version,
            });
        }
        Ok(file)
    }
}

impl ResultFile {
    /// Encodes the file as pretty JSON ending in a newline.
    ///
    /// # Panics
    /// Never: every member encodes.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = serde_json::to_vec_pretty(self).expect("a result file encodes");
        bytes.push(b'\n');
        bytes
    }

    /// Parses `bytes` strictly.
    ///
    /// # Errors
    /// [`ExchangeError`] for an over-long file, an unknown or missing member,
    /// or another version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ExchangeError> {
        let file: Self = parse(bytes, RESULT_FILE, MAX_RESULT_BYTES)?;
        if file.version != EXCHANGE_VERSION {
            return Err(ExchangeError::Version {
                file: RESULT_FILE,
                found: file.version,
            });
        }
        Ok(file)
    }
}

fn parse<T: for<'de> Deserialize<'de>>(
    bytes: &[u8],
    file: &'static str,
    limit: usize,
) -> Result<T, ExchangeError> {
    if bytes.len() > limit {
        return Err(ExchangeError::TooLarge { file, limit });
    }
    serde_json::from_slice(bytes).map_err(|_| ExchangeError::Malformed { file })
}

/// Reads the content of the authorisation file: the `Authorization` header
/// value, on one line, ended by at most one newline.
///
/// The value is only shaped here. Whether it is a valid signature for the
/// request is the verifier's question (`stratum_node_core::verify_request`).
///
/// # Errors
/// [`ExchangeError::TooLarge`] over [`MAX_AUTHORIZATION_BYTES`], and
/// [`ExchangeError::Authorization`] for an empty value, a second line, a
/// byte outside printable ASCII, or a value not starting with `Nostr `.
pub fn parse_authorization(bytes: &[u8]) -> Result<&str, ExchangeError> {
    if bytes.len() > MAX_AUTHORIZATION_BYTES {
        return Err(ExchangeError::TooLarge {
            file: AUTHORIZATION_FILE,
            limit: MAX_AUTHORIZATION_BYTES,
        });
    }
    let line = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let text = std::str::from_utf8(line).map_err(|_| ExchangeError::Authorization)?;
    if !text.starts_with("Nostr ") || !text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return Err(ExchangeError::Authorization);
    }
    Ok(text)
}

/// Why [`initial_config_sha256`] could not derive a configuration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InitialConfigError {
    /// The changes do not give a valid initial configuration; one entry per
    /// problem, in the crate's own words.
    #[error("the change list does not give a valid initial configuration: {0}")]
    Invalid(String),
}

/// The SHA-256 of the initial configuration the claim binds: this crate's seed
/// text with `changes` applied, which is what `stratum setup` derives and
/// what the node hashes into the claim body.
///
/// Both halves of the split claim call this, so the host and the operator's
/// machine compare against the same derivation. A host built from another
/// seed, or a change list that does not match the claim body, gives another
/// hash.
///
/// # Errors
/// [`InitialConfigError::Invalid`] when the result is not a valid
/// configuration.
pub fn initial_config_sha256(changes: &[Change]) -> Result<Sha256Digest, InitialConfigError> {
    let result = preview(&schema().seed_text(), changes)
        .map_err(|err| InitialConfigError::Invalid(err.to_string()))?;
    if !result.is_valid() {
        let details: Vec<String> = result.errors().iter().map(ToString::to_string).collect();
        return Err(InitialConfigError::Invalid(details.join("; ")));
    }
    Ok(Sha256Digest::of(result.text().as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn did(n: u8) -> DidNostr {
        stratum_node_core::NostrSecretKey::from_hex(&format!("{n:02x}").repeat(32))
            .unwrap()
            .public()
    }

    fn challenge() -> ChallengeFile {
        ChallengeFile {
            version: EXCHANGE_VERSION,
            instance: "forum".into(),
            node: did(6),
            claimant: did(7),
            challenge_id: ChallengeId::from_bytes([9; 16]),
            claim_body: "{}".into(),
            url: "http://127.0.0.1:7460/api/v1/bootstrap/claim".into(),
            method: "POST".into(),
            expires_at: UnixTime::from_secs(1_700_000_300),
            host_time: UnixTime::from_secs(1_700_000_000),
            admin_port: 7460,
            base_revision: 0,
            changes: vec![Change::new("node.name", "alpha")],
        }
    }

    #[test]
    fn a_challenge_file_round_trips() {
        let file = challenge();
        assert_eq!(ChallengeFile::from_bytes(&file.to_bytes()).unwrap(), file);
    }

    #[test]
    fn an_unknown_member_a_wrong_version_and_an_oversize_file_are_refused() {
        let mut value: serde_json::Value = serde_json::from_slice(&challenge().to_bytes()).unwrap();
        value["extra"] = true.into();
        let err = ChallengeFile::from_bytes(&serde_json::to_vec(&value).unwrap()).unwrap_err();
        assert!(matches!(err, ExchangeError::Malformed { .. }), "{err}");
        let mut other = challenge();
        other.version = 2;
        assert!(matches!(
            ChallengeFile::from_bytes(&other.to_bytes()),
            Err(ExchangeError::Version { found: 2, .. })
        ));
        assert!(matches!(
            ChallengeFile::from_bytes(&vec![b' '; MAX_CHALLENGE_BYTES + 1]),
            Err(ExchangeError::TooLarge { .. })
        ));
    }

    #[test]
    fn a_result_file_round_trips_and_is_strict() {
        let file = ResultFile {
            version: EXCHANGE_VERSION,
            administrator: did(7),
            node_did: did(6),
            revision: 1,
            public_config_hash: Sha256Digest::of(b"x"),
        };
        assert_eq!(ResultFile::from_bytes(&file.to_bytes()).unwrap(), file);
        assert!(ResultFile::from_bytes(b"{\"version\":1}").is_err());
    }

    #[test]
    fn the_check_reply_is_one_strict_line() {
        let line = node_check_reply(did(6), 991);
        assert_eq!(parse_node_check_reply(line.as_bytes()), Some((did(6), 991)));
        let good = line.trim_end().to_owned();
        for bad in [
            good.clone(),
            format!("{good}\nmore\n"),
            format!("x{line}"),
            line.replace(" 1 ", " 2 "),
            line.replace(" 991", " -1"),
            line.replace(" 991", " 99999999999"),
            format!("{good} \n"),
            String::new(),
        ] {
            assert_eq!(parse_node_check_reply(bad.as_bytes()), None, "{bad:?}");
        }
    }

    #[test]
    fn a_settled_file_round_trips_and_is_strict() {
        let file = SettledFile {
            version: EXCHANGE_VERSION,
            node_did: did(6),
            node_account: None,
            written_at: None,
        };
        assert_eq!(SettledFile::from_bytes(&file.to_bytes()).unwrap(), file);
        // The two optional members are left out when absent, so the old
        // encoding is the new one, and an old file still parses.
        let old = format!("{{\"version\":1,\"node_did\":\"{}\"}}", did(6));
        assert_eq!(SettledFile::from_bytes(old.as_bytes()).unwrap(), file);
        let full = SettledFile {
            node_account: Some("stratum-node".to_owned()),
            written_at: Some(UnixTime::from_secs(1_800_000_000)),
            ..file
        };
        assert_eq!(SettledFile::from_bytes(&full.to_bytes()).unwrap(), full);
        let mut other = file;
        other.version = 2;
        assert!(matches!(
            SettledFile::from_bytes(&other.to_bytes()),
            Err(ExchangeError::Version { found: 2, .. })
        ));
        assert!(SettledFile::from_bytes(b"{\"version\":1}").is_err());
        let with_extra = format!(
            "{{\"version\":1,\"node_did\":\"{}\",\"extra\":true}}",
            did(6)
        );
        assert!(SettledFile::from_bytes(with_extra.as_bytes()).is_err());
        assert!(matches!(
            SettledFile::from_bytes(&vec![b' '; MAX_SETTLED_BYTES + 1]),
            Err(ExchangeError::TooLarge { .. })
        ));
    }

    #[test]
    fn the_authorization_is_one_printable_line() {
        assert_eq!(parse_authorization(b"Nostr abc").unwrap(), "Nostr abc");
        assert_eq!(parse_authorization(b"Nostr abc\r\n").unwrap(), "Nostr abc");
        for bad in [
            &b""[..],
            b"abc",
            b"Nostr a\nNostr b",
            b"Nostr \x1b[0m",
            b"Nostr \xff",
            b"\n",
        ] {
            assert!(parse_authorization(bad).is_err(), "{bad:?}");
        }
        let long = format!("Nostr {}", "a".repeat(MAX_AUTHORIZATION_BYTES));
        assert!(matches!(
            parse_authorization(long.as_bytes()),
            Err(ExchangeError::TooLarge { .. })
        ));
    }

    #[test]
    fn the_same_changes_give_the_same_hash_and_other_changes_do_not() {
        let a = initial_config_sha256(&[Change::new("node.name", "alpha")]).unwrap();
        assert_eq!(
            a,
            initial_config_sha256(&[Change::new("node.name", "alpha")]).unwrap()
        );
        assert_ne!(
            a,
            initial_config_sha256(&[Change::new("node.name", "beta")]).unwrap()
        );
        assert_eq!(
            initial_config_sha256(&[]).unwrap(),
            Sha256Digest::of(schema().seed_text().as_bytes())
        );
    }

    #[test]
    fn an_invalid_change_list_is_an_error_not_a_hash() {
        assert!(initial_config_sha256(&[Change::new("no.such.path", 1)]).is_err());
    }
}
