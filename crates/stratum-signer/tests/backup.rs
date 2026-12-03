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
    ParseRecipientError, PqIdentity, PqRecipient, KEYSTORE_FILE_NAME,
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
