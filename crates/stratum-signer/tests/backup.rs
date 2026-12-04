//! Post-quantum `age` export and import of the keystore (E1.15, E1.16).
//!
//! The round trip uses freshly generated `age::pq` identities and runs
//! unconditionally: it is the evidence that `age` 0.13's post-quantum
//! recipients work in this build.

use std::fs;
use std::path::Path;

use age::secrecy::ExposeSecret as _;
use base64::Engine as _;
use stratum_signer::{
    import_encrypted, ExportError, ImportError, KeystoreError, NodeSigner, ParseIdentityError,
    ParseRecipientError, PqIdentity, PqRecipient, KEYSTORE_FILE_NAME, MAX_BACKUP_CIPHERTEXT_LEN,
    MAX_BACKUP_RECIPIENTS,
};

/// The X25519 recipient from the `age` crate's own tests: a valid classical
/// recipient this crate must refuse.
const X25519_RECIPIENT: &str = "age1t7rxyev2z3rw82stdlrrepyc39nvn86l5078zqkf5uasdy86jp6svpy7pa";

/// A syntactically valid classical identity, which must be refused.
const X25519_IDENTITY: &str =
    "AGE-SECRET-KEY-1GQ9778VQXMMJVE8SK7J6VT8UJ4HDQAJUVSFCWCM02D8GEWQ72PVQ2Y5J33";

fn fresh_identity() -> PqIdentity {
    let identity = age::pq::Identity::generate();
    identity
        .to_string()
        .expose_secret()
        .parse()
        .expect("a generated pq identity parses")
}

fn key_bytes(dir: &Path) -> [u8; 32] {
    let content = fs::read_to_string(dir.join(KEYSTORE_FILE_NAME)).expect("read keystore");
    let hex_line = content.lines().nth(1).expect("hex line");
    hex::decode(hex_line)
        .expect("hex")
        .try_into()
        .expect("32 bytes")
}

/// Every encoding of the key the ciphertext must not contain.
fn encodings(bytes: &[u8; 32]) -> Vec<Vec<u8>> {
    let hex_lower = hex::encode(bytes);
    let nsec = bech32::encode::<bech32::Bech32>(bech32::Hrp::parse("nsec").expect("hrp"), bytes)
        .expect("nsec");
    let mut out = vec![
        bytes.to_vec(),
        hex_lower.clone().into_bytes(),
        hex_lower.to_uppercase().into_bytes(),
        nsec.clone().into_bytes(),
        nsec.as_bytes()[5..nsec.len() - 6].to_vec(),
        base64::engine::general_purpose::STANDARD
            .encode(bytes)
            .into_bytes(),
        base64::engine::general_purpose::STANDARD_NO_PAD
            .encode(bytes)
            .into_bytes(),
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(bytes)
            .into_bytes(),
    ];
    // Any 8-byte window of the raw key, and any 16-digit window of its hex.
    out.extend(bytes.windows(8).map(<[u8]>::to_vec));
    out.extend(hex_lower.as_bytes().windows(16).map(<[u8]>::to_vec));
    out
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// The tags of the key-carrying recipient stanzas in an `age` v1 binary
/// header.
///
/// `age` adds one "grease" stanza of random bytes with a `<random>-grease`
/// tag to every file so that parsers keep tolerating unknown stanza types; it
/// wraps no file key. This helper checks there is at most one and leaves it
/// out, so the result lists exactly the stanzas that can decrypt the file.
fn stanza_tags(ciphertext: &[u8]) -> Vec<String> {
    let header_end = ciphertext
        .windows(4)
        .position(|w| w == b"\n---")
        .expect("header terminator");
    let header = std::str::from_utf8(&ciphertext[..header_end]).expect("ascii header");
    let mut lines = header.lines();
    assert_eq!(lines.next(), Some("age-encryption.org/v1"), "age v1 header");
    let tags: Vec<String> = lines
        .filter_map(|line| line.strip_prefix("-> "))
        .map(|stanza| stanza.split(' ').next().expect("tag").to_owned())
        .collect();
    let (grease, keyed): (Vec<String>, Vec<String>) =
        tags.into_iter().partition(|tag| tag.ends_with("-grease"));
    assert!(grease.len() <= 1, "at most one grease stanza: {grease:?}");
    keyed
}

#[test]
fn round_trip_with_fresh_pq_identity() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let identity = fresh_identity();
    let recipient = identity.recipient();
    assert!(
        recipient.to_string().starts_with("age1pq1"),
        "pq recipient string"
    );

    let ciphertext = signer
        .export_encrypted(std::slice::from_ref(&recipient))
        .expect("export");
    assert_eq!(
        stanza_tags(&ciphertext),
        vec!["mlkem768x25519".to_owned()],
        "only a post-quantum stanza"
    );

    let staged = import_encrypted(&ciphertext, &identity).expect("import");
    assert_eq!(
        staged.node_did(),
        signer.node_did(),
        "same DID after decrypt"
    );

    let restore = tempfile::tempdir().expect("tempdir");
    let installed = staged.install_into(restore.path()).expect("install");
    assert_eq!(installed.node_did(), signer.node_did(), "installed DID");
    assert_eq!(
        fs::read(restore.path().join(KEYSTORE_FILE_NAME)).expect("restored"),
        fs::read(dir.path().join(KEYSTORE_FILE_NAME)).expect("original"),
        "restored keystore is byte-identical"
    );
    let reloaded =
        NodeSigner::load_expecting(restore.path(), &signer.node_did()).expect("reload restored");
    assert_eq!(
        reloaded.node_did(),
        signer.node_did(),
        "restored key reloads"
    );
}

#[test]
fn multiple_recipients_each_decrypt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let identities = [fresh_identity(), fresh_identity(), fresh_identity()];
    let recipients: Vec<PqRecipient> = identities.iter().map(PqIdentity::recipient).collect();
    let ciphertext = signer.export_encrypted(&recipients).expect("export");
    assert_eq!(
        stanza_tags(&ciphertext),
        vec!["mlkem768x25519".to_owned(); 3],
        "one post-quantum stanza per recipient"
    );
    for identity in &identities {
        let staged = import_encrypted(&ciphertext, identity).expect("each identity decrypts");
        assert_eq!(staged.node_did(), signer.node_did(), "same DID");
    }
}

#[test]
fn ciphertext_contains_no_key_encoding() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let bytes = key_bytes(dir.path());
    let ciphertext = signer
        .export_encrypted(&[fresh_identity().recipient()])
        .expect("export");
    for needle in encodings(&bytes) {
        assert!(
            !contains(&ciphertext, &needle),
            "ciphertext contains a key encoding of {} bytes",
            needle.len()
        );
    }
}

#[test]
fn empty_recipient_list_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    assert_eq!(
        signer.export_encrypted(&[]),
        Err(ExportError::NoRecipients),
        "empty list"
    );
}

#[test]
fn non_pq_recipients_are_refused() {
    assert_eq!(
        X25519_RECIPIENT.parse::<PqRecipient>(),
        Err(ParseRecipientError::NotPostQuantum),
        "x25519 recipient"
    );
    for other in [
        "age1tag1qqqqqqqq",
        "age1tagpq1qqqqqqqq",
        "age1yubikey1qqqqqqqq",
        "AGE1T7RXYEV2Z3RW82STDLRREPYC39NVN86L5078ZQKF5UASDY86JP6SVPY7PA",
    ] {
        assert_eq!(
            other.parse::<PqRecipient>(),
            Err(ParseRecipientError::NotPostQuantum),
            "recipient {other}"
        );
    }
    for junk in [
        "",
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHsKLqeplhpW+uObz5dvMgjz1OxfM/XXUB+VHtZ6isGN",
        "age1pq1notbech32",
        "AGE1PQ1NOTBECH32",
        "npub1qqqqqqqq",
    ] {
        assert_eq!(
            junk.parse::<PqRecipient>(),
            Err(ParseRecipientError::Invalid),
            "string {junk:?}"
        );
    }
}

#[test]
fn recipient_string_round_trips() {
    let recipient = fresh_identity().recipient();
    let text = recipient.to_string();
    let parsed: PqRecipient = text.parse().expect("parses");
    assert_eq!(parsed, recipient, "display and parse agree");
}

#[test]
fn non_pq_identities_are_refused() {
    assert_eq!(
        X25519_IDENTITY.parse::<PqIdentity>().err(),
        Some(ParseIdentityError::NotPostQuantum),
        "classical identity"
    );
    assert_eq!(
        "age-secret-key-pq-1notvalid".parse::<PqIdentity>().err(),
        Some(ParseIdentityError::Invalid),
        "lowercase pq identity is classed as pq"
    );
    assert_eq!(
        "AGE-SECRET-KEY-PQ-1NOTVALID".parse::<PqIdentity>().err(),
        Some(ParseIdentityError::Invalid),
        "malformed pq identity"
    );
}

#[test]
fn wrong_identity_fails_to_decrypt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let ciphertext = signer
        .export_encrypted(&[fresh_identity().recipient()])
        .expect("export");
    let err = import_encrypted(&ciphertext, &fresh_identity()).expect_err("wrong identity");
    assert_eq!(err, ImportError::WrongIdentity, "wrong identity");
}

#[test]
fn tampered_or_garbage_ciphertext_is_corrupt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let identity = fresh_identity();
    let mut ciphertext = signer
        .export_encrypted(&[identity.recipient()])
        .expect("export");
    let last = ciphertext.len() - 1;
    ciphertext[last] ^= 0x01;
    assert_eq!(
        import_encrypted(&ciphertext, &identity).err(),
        Some(ImportError::Corrupt),
        "flipped payload bit"
    );
    assert_eq!(
        import_encrypted(b"not an age file", &identity).err(),
        Some(ImportError::Corrupt),
        "garbage"
    );
}

#[test]
fn install_over_existing_keystore_is_refused() {
    let source = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(source.path()).expect("create");
    let identity = fresh_identity();
    let ciphertext = signer
        .export_encrypted(&[identity.recipient()])
        .expect("export");

    let target = tempfile::tempdir().expect("tempdir");
    let existing = NodeSigner::create_or_load(target.path())
        .expect("existing")
        .node_did();
    let before = fs::read(target.path().join(KEYSTORE_FILE_NAME)).expect("read");

    let staged = import_encrypted(&ciphertext, &identity).expect("import");
    let err = staged.install_into(target.path()).expect_err("refused");
    assert!(matches!(err, KeystoreError::AlreadyExists), "got {err:?}");
    assert_eq!(
        fs::read(target.path().join(KEYSTORE_FILE_NAME)).expect("reread"),
        before,
        "existing keystore untouched"
    );
    let entries = fs::read_dir(target.path()).expect("list").count();
    assert_eq!(entries, 1, "no temporary left behind");
    let still = NodeSigner::load_expecting(target.path(), &existing).expect("reload");
    assert_eq!(still.node_did(), existing, "existing key still loads");
}

#[test]
fn backup_of_a_non_keystore_is_a_format_error() {
    let identity = fresh_identity();
    let ciphertext =
        age::encrypt(&identity.recipient_for_tests(), b"hello").expect("encrypt arbitrary data");
    assert!(
        matches!(
            import_encrypted(&ciphertext, &identity),
            Err(ImportError::Format(_))
        ),
        "plaintext that is not a keystore"
    );
}

/// Test-only access to the underlying `age` recipient through its string
/// form, so arbitrary plaintext can be encrypted to a `PqIdentity`.
trait RecipientForTests {
    fn recipient_for_tests(&self) -> age::pq::Recipient;
}

impl RecipientForTests for PqIdentity {
    fn recipient_for_tests(&self) -> age::pq::Recipient {
        self.recipient()
            .to_string()
            .parse()
            .expect("pq recipient round-trips through age")
    }
}

// Review round 2, finding B6: the archive size and its recipient count are
// bounded before `age` parses anything.

#[test]
fn oversized_archive_is_refused_before_parsing() {
    let identity = fresh_identity();
    let mut archive = b"age-encryption.org/v1\n".to_vec();
    archive.resize(MAX_BACKUP_CIPHERTEXT_LEN + 1, b'A');
    assert_eq!(
        import_encrypted(&archive, &identity).err(),
        Some(ImportError::TooLarge {
            len: MAX_BACKUP_CIPHERTEXT_LEN + 1,
            max: MAX_BACKUP_CIPHERTEXT_LEN,
        }),
        "one byte over the limit"
    );
}

/// Copies the first recipient stanza of `archive` `extra` more times into
/// its header. The MAC no longer matches, which only matters if `age` ever
/// sees the result.
fn with_repeated_stanza(archive: &[u8], extra: usize) -> Vec<u8> {
    let find = |needle: &[u8], from: usize| {
        archive[from..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|at| at + from)
    };
    let start = find(b"\n-> ", 0).expect("a stanza");
    let end = find(b"\n-> ", start + 1)
        .into_iter()
        .chain(find(b"\n--- ", start + 1))
        .min()
        .expect("stanza end");
    let stanza = &archive[start..end];
    let mut out = archive[..end].to_vec();
    for _ in 0..extra {
        out.extend_from_slice(stanza);
    }
    out.extend_from_slice(&archive[end..]);
    out
}

#[test]
fn too_many_recipient_stanzas_are_refused_before_parsing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let identity = fresh_identity();
    let archive = signer
        .export_encrypted(&[identity.recipient()])
        .expect("export");
    // One recipient plus up to one grease stanza; add enough copies to pass
    // the limit whether or not `age` added grease.
    let inflated = with_repeated_stanza(&archive, MAX_BACKUP_RECIPIENTS + 1);
    assert!(
        inflated.len() <= MAX_BACKUP_CIPHERTEXT_LEN,
        "the size limit is not what refuses it: {} bytes",
        inflated.len()
    );
    let err = import_encrypted(&inflated, &identity).expect_err("too many stanzas");
    assert!(
        matches!(
            err,
            ImportError::TooManyRecipients { count, max }
                if count > max && max == MAX_BACKUP_RECIPIENTS + 1
        ),
        "got {err:?}"
    );
}

#[test]
fn export_refuses_more_than_the_recipient_limit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let recipient = fresh_identity().recipient();
    let recipients = vec![recipient; MAX_BACKUP_RECIPIENTS + 1];
    assert_eq!(
        signer.export_encrypted(&recipients),
        Err(ExportError::TooManyRecipients {
            count: MAX_BACKUP_RECIPIENTS + 1,
            max: MAX_BACKUP_RECIPIENTS,
        }),
        "one over the limit"
    );
}

#[test]
fn archive_at_the_recipient_limit_fits_and_imports() {
    let dir = tempfile::tempdir().expect("tempdir");
    let signer = NodeSigner::create_or_load(dir.path()).expect("create");
    let identities: Vec<PqIdentity> = (0..MAX_BACKUP_RECIPIENTS)
        .map(|_| fresh_identity())
        .collect();
    let recipients: Vec<PqRecipient> = identities.iter().map(PqIdentity::recipient).collect();
    let one = signer
        .export_encrypted(&recipients[..1])
        .expect("export to one");
    let full = signer
        .export_encrypted(&recipients)
        .expect("export to the limit");
    assert!(
        full.len() <= MAX_BACKUP_CIPHERTEXT_LEN,
        "{} recipients make {} bytes, over the limit {MAX_BACKUP_CIPHERTEXT_LEN}",
        MAX_BACKUP_RECIPIENTS,
        full.len()
    );
    // Grease stanzas are at most a few hundred bytes, so this bounds the
    // size of one post-quantum stanza against the 2 KiB allowance.
    let per_stanza = (full.len().saturating_sub(one.len())) / (MAX_BACKUP_RECIPIENTS - 1);
    assert!(per_stanza < 2048, "one stanza is about {per_stanza} bytes");
    let last = identities.last().expect("identities");
    let staged = import_encrypted(&full, last).expect("the last recipient decrypts");
    assert_eq!(staged.node_did(), signer.node_did(), "same key");
}

/// Step 2: the streaming archive round-trips large data to every recipient,
/// refuses a stranger, and detects a flipped ciphertext byte.
#[test]
fn archive_streams_round_trip_and_detect_damage() {
    use std::io::{Read as _, Write as _};
    use stratum_signer::{ArchiveReader, ArchiveWriter, ImportError};

    let (first, second) = (fresh_identity(), fresh_identity());
    let recipients = [first.recipient(), second.recipient()];
    let plaintext: Vec<u8> = (0..300_000u32).flat_map(u32::to_le_bytes).collect();
    let mut writer = ArchiveWriter::new(Vec::new(), &recipients).expect("writer");
    writer.write_all(&plaintext).expect("write");
    let ciphertext = writer.finish().expect("finish");
    for identity in [&first, &second] {
        let mut out = Vec::new();
        ArchiveReader::new(ciphertext.as_slice(), identity)
            .expect("reader")
            .read_to_end(&mut out)
            .expect("read");
        assert_eq!(out, plaintext, "round trip");
    }
    assert_eq!(
        ArchiveReader::new(ciphertext.as_slice(), &fresh_identity()).map(|_| ()),
        Err(ImportError::WrongIdentity),
        "a stranger cannot decrypt"
    );
    let mut damaged = ciphertext;
    let middle = damaged.len() / 2;
    damaged[middle] ^= 1;
    let mut out = Vec::new();
    let result = ArchiveReader::new(damaged.as_slice(), &first)
        .expect("header intact")
        .read_to_end(&mut out);
    assert!(result.is_err(), "damage is detected");
    assert!(
        ArchiveWriter::new(Vec::new(), &[]).is_err(),
        "no recipient, no archive"
    );
}
