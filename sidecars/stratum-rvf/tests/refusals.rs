//! Each refusal of `verify` and `pack`, against a real signed store that the
//! test builds with `rvf-runtime` and then damages. Nothing here mocks the
//! library; the stores are built through the runtime's own API with keys the
//! test chooses, so a refusal is the runtime's, reached through `verify`.
#![allow(
    clippy::unwrap_used,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::allow_attributes,
    reason = "test code over fixed fixtures"
)]

use std::fmt::Write as _;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use rvf_runtime::{CustomSegmentType, RvfOptions, RvfStore};
use rvf_types::ed25519::Ed25519Keypair;
use sha2::{Digest as _, Sha256};
use stratum_rvf::{
    pack, verify, Overwrite, PackError, Pin, VerifyError, KEY_SUITE, MAX_RECORDS, PIN_FORMAT,
    RECORD_SEGMENT_TYPE, RUNTIME,
};

const SECRET: [u8; 32] = [0x11; 32];
const OTHER_SECRET: [u8; 32] = [0x22; 32];

fn public(secret: &[u8; 32]) -> [u8; 32] {
    Ed25519Keypair::from_secret(secret).public_key()
}

/// A signed store written with `secret`: one record for each of `keys`, in
/// order. Returns the path of the finished store and a copy of the file taken
/// after each commit (`snapshots[k]` holds the first `k + 1` records).
fn build(dir: &Path, name: &str, secret: &[u8; 32], keys: &[&str]) -> (PathBuf, Vec<PathBuf>) {
    let path = dir.join(name);
    let options = RvfOptions {
        dimension: 1,
        signing: true,
        ..RvfOptions::default()
    };
    let mut store = RvfStore::create_signed(&path, options, secret).unwrap();
    let ty = CustomSegmentType::new(RECORD_SEGMENT_TYPE).unwrap();
    let mut snapshots = Vec::new();
    for (i, key) in keys.iter().enumerate() {
        let value = format!("\"value-of-{key}-needle\"");
        store
            .append_segment(ty, format!("ns\0{key}").as_bytes(), value.as_bytes())
            .unwrap();
        let copy = dir.join(format!("{name}.snapshot{i}"));
        fs::copy(&path, &copy).unwrap();
        snapshots.push(copy);
    }
    store.close().unwrap();
    (path, snapshots)
}

/// A pin written without `stratum_rvf::describe`, from what the runtime
/// itself reports about the file, so the oracle is independent of the code
/// under test.
fn pin_for(path: &Path, secret: &[u8; 32]) -> Pin {
    let store = RvfStore::open_readonly(path).unwrap();
    let records = store
        .segment_dir()
        .iter()
        .filter(|e| e.3 == RECORD_SEGMENT_TYPE)
        .count();
    let bytes = fs::read(path).unwrap();
    Pin {
        format: PIN_FORMAT.to_owned(),
        file_sha256: hex::encode(Sha256::digest(&bytes)),
        file_size: bytes.len() as u64,
        epoch: store.epoch(),
        witness_head: hex::encode(store.last_witness_hash()),
        record_count: records as u64,
        public_key: hex::encode(public(secret)),
        key_suite: KEY_SUITE.to_owned(),
        runtime: RUNTIME.to_owned(),
    }
}

fn write_pin(dir: &Path, pin: &Pin) -> PathBuf {
    let path = dir.join("pin.json");
    fs::write(&path, pin.to_json()).unwrap();
    path
}

fn keys() -> Vec<&'static str> {
    vec!["a", "b", "c", "d"]
}

fn flip(path: &Path, at: usize) {
    let mut bytes = fs::read(path).unwrap();
    bytes[at] ^= 0x01;
    fs::write(path, bytes).unwrap();
}

fn input(count: usize) -> String {
    (0..count).fold(String::new(), |mut text, i| {
        writeln!(
            text,
            "{{\"namespace\":\"n\",\"key\":\"k{i}\",\"value\":{{\"i\":{i}}}}}"
        )
        .unwrap();
        text
    })
}

// ---- round trip ------------------------------------------------------------

#[test]
fn pack_then_verify_round_trips_and_leaves_exactly_two_files() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("export.rvf");
    let pin = d.path().join("export.rvf.pin");
    let text = concat!(
        "{\"namespace\":\"notes\",\"key\":\"a\",\"value\":{\"text\":\"one\"}}\n",
        "\n",
        "{\"namespace\":\"notes\",\"key\":\"b\",\"value\":\"two\"}\n",
        "{\"namespace\":\"tasks\",\"key\":\"a\",\"value\":[1,2,3]}\n",
    );
    let packed = pack(Cursor::new(text), &store, &pin, Overwrite::Refuse).unwrap();
    assert_eq!(packed.pin.record_count, 3, "blank lines are skipped");
    assert_eq!(packed.pin.key_suite, "ed25519");
    assert_eq!(packed.pin.format, PIN_FORMAT);

    let verified = verify(&store, &pin).unwrap();
    assert_eq!(verified.pin, packed.pin);

    // The records read back from the store as the runtime holds them.
    let signer = hex::decode(&packed.pin.public_key).unwrap();
    let opened = RvfStore::open_with_policy(
        &store,
        RvfOptions {
            trusted_signers: vec![signer.try_into().unwrap()],
            freshness: Some(rvf_runtime::Freshness::MinEpoch(packed.pin.epoch)),
            ..RvfOptions::default()
        },
        rvf_types::security::SecurityPolicy::Strict,
    )
    .unwrap();
    let ty = CustomSegmentType::new(RECORD_SEGMENT_TYPE).unwrap();
    assert_eq!(
        opened.read_segment(ty, b"notes\0a").unwrap().unwrap(),
        br#"{"text":"one"}"#
    );
    assert_eq!(
        opened.read_segment(ty, b"tasks\0a").unwrap().unwrap(),
        b"[1,2,3]"
    );

    let mut names: Vec<_> = fs::read_dir(d.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["export.rvf", "export.rvf.pin"],
        "no partial or lock file is left behind"
    );
}

#[test]
fn an_empty_input_packs_and_verifies() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("e.rvf");
    let pin = d.path().join("e.rvf.pin");
    let packed = pack(Cursor::new(""), &store, &pin, Overwrite::Refuse).unwrap();
    assert_eq!(packed.pin.record_count, 0);
    verify(&store, &pin).unwrap();
}

#[test]
fn two_packs_of_the_same_input_use_different_keys() {
    let d = tempfile::tempdir().unwrap();
    let a = pack(
        Cursor::new(input(2)),
        &d.path().join("a.rvf"),
        &d.path().join("a.pin"),
        Overwrite::Refuse,
    )
    .unwrap();
    let b = pack(
        Cursor::new(input(2)),
        &d.path().join("b.rvf"),
        &d.path().join("b.pin"),
        Overwrite::Refuse,
    )
    .unwrap();
    assert_ne!(a.pin.public_key, b.pin.public_key, "a key for each pack");
    // A store is not accepted under the other pack's pin record.
    let wrong = verify(&d.path().join("a.rvf"), &d.path().join("b.pin")).unwrap_err();
    assert!(matches!(wrong, VerifyError::UnknownSigner), "{wrong:?}");
}

// ---- refusals of verify ----------------------------------------------------

#[test]
fn refuses_a_changed_record() {
    let d = tempfile::tempdir().unwrap();
    let (store, _) = build(d.path(), "s.rvf", &SECRET, &keys());
    let pin = write_pin(d.path(), &pin_for(&store, &SECRET));
    verify(&store, &pin).unwrap();

    let bytes = fs::read(&store).unwrap();
    let at = bytes
        .windows(b"value-of-b-needle".len())
        .position(|w| w == b"value-of-b-needle")
        .unwrap();
    flip(&store, at + 3);
    let error = verify(&store, &pin).unwrap_err();
    assert!(matches!(error, VerifyError::Damaged(_)), "{error:?}");
}

#[test]
fn refuses_a_change_the_signature_does_not_cover_by_digest() {
    let d = tempfile::tempdir().unwrap();
    let (store, _) = build(d.path(), "s.rvf", &SECRET, &keys());
    let pin = write_pin(d.path(), &pin_for(&store, &SECRET));
    // The first byte of the file is outside everything the signed page
    // commits to on open; only the pinned SHA-256 sees it.
    flip(&store, 0);
    let error = verify(&store, &pin).unwrap_err();
    assert!(matches!(error, VerifyError::DigestMismatch), "{error:?}");
}

#[test]
fn refuses_a_damaged_signature() {
    let d = tempfile::tempdir().unwrap();
    let (store, _) = build(d.path(), "s.rvf", &SECRET, &keys());
    let pin = write_pin(d.path(), &pin_for(&store, &SECRET));
    let len = fs::metadata(&store).unwrap().len() as usize;
    flip(&store, len - 5);
    let error = verify(&store, &pin).unwrap_err();
    assert!(matches!(error, VerifyError::BadSignature), "{error:?}");
}

#[test]
fn refuses_a_truncated_tail() {
    let d = tempfile::tempdir().unwrap();
    for cut in [1_u64, 64, 4096, 5000] {
        let (store, _) = build(d.path(), "s.rvf", &SECRET, &keys());
        let pin = write_pin(d.path(), &pin_for(&store, &SECRET));
        let len = fs::metadata(&store).unwrap().len();
        fs::OpenOptions::new()
            .write(true)
            .open(&store)
            .unwrap()
            .set_len(len - cut)
            .unwrap();
        let error = verify(&store, &pin).unwrap_err();
        assert!(
            matches!(error, VerifyError::UnsignedTail),
            "cut {cut}: {error:?}"
        );
        fs::remove_file(&store).unwrap();
    }
}

#[test]
fn refuses_bytes_added_after_the_last_signature() {
    let d = tempfile::tempdir().unwrap();
    let (store, _) = build(d.path(), "s.rvf", &SECRET, &keys());
    let pin = write_pin(d.path(), &pin_for(&store, &SECRET));
    let mut bytes = fs::read(&store).unwrap();
    bytes.extend_from_slice(&[0_u8; 64]);
    fs::write(&store, bytes).unwrap();
    let error = verify(&store, &pin).unwrap_err();
    assert!(matches!(error, VerifyError::UnsignedTail), "{error:?}");
}

#[test]
fn refuses_a_rollback_to_an_older_signed_state() {
    let d = tempfile::tempdir().unwrap();
    let (store, snapshots) = build(d.path(), "s.rvf", &SECRET, &keys());
    let pin = write_pin(d.path(), &pin_for(&store, &SECRET));
    verify(&store, &pin).unwrap();

    // An earlier, validly signed commit of the same store, the signature page
    // and all: authentic, but not the state the pin record names.
    let older = &snapshots[1];
    let own = pin_for(older, &SECRET);
    assert!(own.epoch < pin_for(&store, &SECRET).epoch, "an older epoch");
    let error = verify(older, &pin).unwrap_err();
    match error {
        VerifyError::StaleEpoch { pin_epoch } => {
            assert_eq!(pin_epoch, pin_for(&store, &SECRET).epoch);
        }
        other => panic!("expected StaleEpoch, got {other:?}"),
    }
    // Under its own pin record the older state is itself valid: the signature
    // alone cannot tell it from the newest.
    verify(older, &write_pin(d.path(), &own)).unwrap();
}

/// A newer signed state with an older signed page swapped back over its end:
/// the file ends in an authentic page that does not name the newest manifest.
fn page_swapped_back(newest: &Path, older: &Path, into: &Path) {
    let page = rvf_runtime::root_page::PAGE_SIZE;
    let mut bytes = fs::read(newest).unwrap();
    let old = fs::read(older).unwrap();
    bytes.truncate(bytes.len() - page);
    bytes.extend_from_slice(&old[old.len() - page..]);
    fs::write(into, bytes).unwrap();
}

#[test]
fn refuses_an_older_signed_page_swapped_over_a_newer_manifest() {
    let d = tempfile::tempdir().unwrap();
    let (store, snapshots) = build(d.path(), "s.rvf", &SECRET, &keys());
    let swapped = d.path().join("swapped.rvf");
    page_swapped_back(&store, &snapshots[1], &swapped);

    // Under the pin of the newest state the older epoch is the first thing
    // the runtime refuses (freshness is checked before the tail).
    let newest_pin = write_pin(d.path(), &pin_for(&store, &SECRET));
    let error = verify(&swapped, &newest_pin).unwrap_err();
    assert!(matches!(error, VerifyError::StaleEpoch { .. }), "{error:?}");

    // Under the pin of the older state the epoch is acceptable, and the newer
    // manifest beyond the signed page is what is refused.
    let older_pin = d.path().join("older.json");
    fs::write(&older_pin, pin_for(&snapshots[1], &SECRET).to_json()).unwrap();
    let error = verify(&swapped, &older_pin).unwrap_err();
    assert!(matches!(error, VerifyError::UnsignedTail), "{error:?}");
}

#[test]
fn refuses_a_store_newer_than_the_pin_record() {
    let d = tempfile::tempdir().unwrap();
    let (store, snapshots) = build(d.path(), "s.rvf", &SECRET, &keys());
    let stale_pin = write_pin(d.path(), &pin_for(&snapshots[1], &SECRET));
    let error = verify(&store, &stale_pin).unwrap_err();
    match error {
        VerifyError::PinMismatch { field, .. } => assert_eq!(field, "epoch"),
        other => panic!("expected an epoch mismatch, got {other:?}"),
    }
}

#[test]
fn refuses_duplicate_record_keys() {
    let d = tempfile::tempdir().unwrap();
    // The runtime lets a key be appended twice and then serves only the later
    // value; pack refuses such input, but a store can still be made so.
    let (store, _) = build(d.path(), "dup.rvf", &SECRET, &["a", "b", "a"]);
    let pin = write_pin(d.path(), &pin_for(&store, &SECRET));
    let error = verify(&store, &pin).unwrap_err();
    match error {
        VerifyError::DuplicateKeys { stored, distinct } => {
            assert_eq!((stored, distinct), (3, 2));
        }
        other => panic!("expected DuplicateKeys, got {other:?}"),
    }
}

#[test]
fn refuses_a_store_signed_by_a_different_key() {
    let d = tempfile::tempdir().unwrap();
    let (mine, _) = build(d.path(), "mine.rvf", &SECRET, &keys());
    let pin = write_pin(d.path(), &pin_for(&mine, &SECRET));
    verify(&mine, &pin).unwrap();

    // The same records, validly signed by someone else.
    let (theirs, _) = build(d.path(), "theirs.rvf", &OTHER_SECRET, &keys());
    let error = verify(&theirs, &pin).unwrap_err();
    assert!(matches!(error, VerifyError::UnknownSigner), "{error:?}");
}

#[test]
fn refuses_a_store_that_is_not_the_pinned_one_even_under_the_same_key() {
    let d = tempfile::tempdir().unwrap();
    let (first, _) = build(d.path(), "first.rvf", &SECRET, &keys());
    let pin = write_pin(d.path(), &pin_for(&first, &SECRET));
    let (second, _) = build(d.path(), "second.rvf", &SECRET, &keys());
    let error = verify(&second, &pin).unwrap_err();
    match error {
        VerifyError::PinMismatch { field, .. } => assert_eq!(field, "witness head"),
        other => panic!("expected a witness head mismatch, got {other:?}"),
    }
}

#[test]
fn refuses_a_changed_record_count_in_the_pin_record() {
    let d = tempfile::tempdir().unwrap();
    let (store, _) = build(d.path(), "s.rvf", &SECRET, &keys());
    let mut pin = pin_for(&store, &SECRET);
    pin.record_count += 1;
    let error = verify(&store, &write_pin(d.path(), &pin)).unwrap_err();
    match error {
        VerifyError::PinMismatch { field, .. } => assert_eq!(field, "record count"),
        other => panic!("expected a record count mismatch, got {other:?}"),
    }
}

#[test]
fn refuses_a_missing_or_invalid_pin_record_and_a_missing_store() {
    let d = tempfile::tempdir().unwrap();
    let (store, _) = build(d.path(), "s.rvf", &SECRET, &keys());
    let pin = write_pin(d.path(), &pin_for(&store, &SECRET));

    let missing = verify(&store, &d.path().join("none.json")).unwrap_err();
    assert!(
        matches!(missing, VerifyError::PinUnreadable { .. }),
        "{missing:?}"
    );

    let garbage = d.path().join("garbage.json");
    fs::write(&garbage, "not json").unwrap();
    let invalid = verify(&store, &garbage).unwrap_err();
    assert!(matches!(invalid, VerifyError::PinInvalid(_)), "{invalid:?}");

    let mut changed = pin_for(&store, &SECRET);
    changed.public_key = "zz".to_owned();
    let bad_pin = d.path().join("bad.json");
    fs::write(&bad_pin, changed.to_json()).unwrap();
    let bad_key = verify(&store, &bad_pin).unwrap_err();
    assert!(matches!(bad_key, VerifyError::PinInvalid(_)), "{bad_key:?}");

    let none = verify(&d.path().join("none.rvf"), &pin).unwrap_err();
    assert!(
        matches!(none, VerifyError::StoreUnreadable { .. }),
        "{none:?}"
    );
}

#[test]
fn an_unsigned_store_is_refused_however_it_was_made() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("plain.rvf");
    let mut store = RvfStore::create(
        &path,
        RvfOptions {
            dimension: 1,
            ..RvfOptions::default()
        },
    )
    .unwrap();
    let ty = CustomSegmentType::new(RECORD_SEGMENT_TYPE).unwrap();
    store.append_segment(ty, b"ns\0a", b"1").unwrap();
    store.close().unwrap();
    let pin = write_pin(d.path(), &pin_for(&path, &SECRET));
    let error = verify(&path, &pin).unwrap_err();
    assert!(matches!(error, VerifyError::UnsignedTail), "{error:?}");
}

// ---- refusals of pack ------------------------------------------------------

fn no_files_left(dir: &Path) {
    let leftover: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(leftover.is_empty(), "files left behind: {leftover:?}");
}

#[test]
fn pack_refuses_a_repeated_key_naming_both_lines_and_writes_nothing() {
    let out = tempfile::tempdir().unwrap();
    let text = concat!(
        "{\"namespace\":\"n\",\"key\":\"a\",\"value\":1}\n",
        "{\"namespace\":\"n\",\"key\":\"b\",\"value\":2}\n",
        "{\"namespace\":\"n\",\"key\":\"a\",\"value\":3}\n",
    );
    let error = pack(
        Cursor::new(text),
        &out.path().join("x.rvf"),
        &out.path().join("x.pin"),
        Overwrite::Refuse,
    )
    .unwrap_err();
    match &error {
        PackError::DuplicateKey { first, second } => assert_eq!((*first, *second), (1, 3)),
        other => panic!("expected DuplicateKey, got {other:?}"),
    }
    assert!(error.to_string().contains("line 3") && error.to_string().contains("line 1"));
    no_files_left(out.path());
}

#[test]
fn pack_refuses_input_over_the_cap_before_writing_any_file() {
    let out = tempfile::tempdir().unwrap();
    let error = pack(
        Cursor::new(input(MAX_RECORDS + 1)),
        &out.path().join("x.rvf"),
        &out.path().join("x.pin"),
        Overwrite::Refuse,
    )
    .unwrap_err();
    assert!(
        matches!(error, PackError::TooManyRecords { limit } if limit == MAX_RECORDS),
        "{error:?}"
    );
    no_files_left(out.path());
}

#[test]
fn pack_refuses_an_over_long_key_naming_the_line_and_writes_nothing() {
    let out = tempfile::tempdir().unwrap();
    let long = "k".repeat(255);
    let text = format!(
        "{{\"namespace\":\"n\",\"key\":\"a\",\"value\":1}}\n{{\"namespace\":\"n\",\"key\":\"{long}\",\"value\":1}}\n"
    );
    let error = pack(
        Cursor::new(text),
        &out.path().join("x.rvf"),
        &out.path().join("x.pin"),
        Overwrite::Refuse,
    )
    .unwrap_err();
    match &error {
        PackError::BadRecord { line, .. } => assert_eq!(*line, 2),
        other => panic!("expected BadRecord, got {other:?}"),
    }
    no_files_left(out.path());
}

#[test]
fn pack_accepts_a_key_of_exactly_the_runtime_limit() {
    let out = tempfile::tempdir().unwrap();
    let key = "k".repeat(255 - "n\0".len());
    let text = format!("{{\"namespace\":\"n\",\"key\":\"{key}\",\"value\":1}}\n");
    let packed = pack(
        Cursor::new(text),
        &out.path().join("x.rvf"),
        &out.path().join("x.pin"),
        Overwrite::Refuse,
    )
    .unwrap();
    assert_eq!(packed.pin.record_count, 1);
}

#[test]
fn pack_refuses_malformed_lines() {
    let out = tempfile::tempdir().unwrap();
    for (text, line) in [
        ("not json\n", 1),
        ("{\"namespace\":\"n\",\"key\":\"a\"}\n", 1),
        (
            "{\"namespace\":\"n\",\"key\":\"a\",\"value\":1,\"extra\":2}\n",
            1,
        ),
        ("{\"namespace\":\"\",\"key\":\"a\",\"value\":1}\n", 1),
        (
            "{\"namespace\":\"n\",\"key\":\"a\\u0000b\",\"value\":1}\n",
            1,
        ),
        ("\n{\"namespace\":\"n\",\"key\":\"\",\"value\":1}\n", 2),
    ] {
        let error = pack(
            Cursor::new(text),
            &out.path().join("x.rvf"),
            &out.path().join("x.pin"),
            Overwrite::Refuse,
        )
        .unwrap_err();
        match error {
            PackError::BadRecord { line: got, .. } => assert_eq!(got, line, "{text:?}"),
            other => panic!("{text:?}: expected BadRecord, got {other:?}"),
        }
    }
    no_files_left(out.path());
}

#[test]
fn pack_does_not_replace_existing_files_without_force() {
    let out = tempfile::tempdir().unwrap();
    let store = out.path().join("x.rvf");
    let pin = out.path().join("x.pin");
    pack(Cursor::new(input(1)), &store, &pin, Overwrite::Refuse).unwrap();
    let before = fs::read(&store).unwrap();
    let error = pack(Cursor::new(input(2)), &store, &pin, Overwrite::Refuse).unwrap_err();
    assert!(matches!(error, PackError::Exists(_)), "{error:?}");
    assert_eq!(fs::read(&store).unwrap(), before, "the store is untouched");
    let again = pack(Cursor::new(input(2)), &store, &pin, Overwrite::Replace).unwrap();
    assert_eq!(again.pin.record_count, 2);
    verify(&store, &pin).unwrap();
    let same = pack(Cursor::new(input(1)), &store, &store, Overwrite::Replace).unwrap_err();
    assert!(matches!(same, PackError::SamePath), "{same:?}");
}
