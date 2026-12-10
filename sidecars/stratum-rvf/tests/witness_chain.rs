//! Regression for upstream issue 1275: the runtime must write witness
//! segments that `rvf_crypto::verify_witness_chain` accepts, as one chain that
//! continues across close and reopen, and that fails verification when
//! altered.
//!
//! The first two tests are adapted from `tests/witness_chain_1275.rs` in the
//! published `rvf-runtime` 0.5.6 (licence: MIT OR Apache-2.0; repository
//! <https://github.com/ruvnet/ruvector>), so that a version bump of the runtime
//! cannot reintroduce a writer its own verifier rejects without this
//! workspace's CI noticing. The third applies the same check to a store
//! written by `stratum_rvf::pack`, and ties the pin record's witness head to
//! the chain in the file.
#![allow(
    clippy::unwrap_used,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::allow_attributes,
    reason = "test code over fixed fixtures"
)]

use std::fmt::Write as _;
use std::io::Cursor;

use rvf_runtime::{RvfOptions, RvfStore};

/// The payload of every witness segment, in file order. The segment header is
/// 64 bytes, the payload length is at 0x10 and the type byte at 5.
fn witness_payloads(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 64 <= bytes.len() && bytes[pos..pos + 4] == 0x5256_4653u32.to_le_bytes() {
        let plen = u64::from_le_bytes(bytes[pos + 0x10..pos + 0x18].try_into().unwrap()) as usize;
        if bytes[pos + 5] == 0x0A {
            out.push(bytes[pos + 64..pos + 64 + plen].to_vec());
        }
        pos = (pos + 64 + plen + 63) & !63;
    }
    out
}

#[test]
fn runtime_witness_is_a_verifiable_chain_across_reopen() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("w.rvf");
    let o = RvfOptions {
        dimension: 4,
        ..Default::default()
    };
    let mut s = RvfStore::create(&path, o).unwrap();
    s.ingest_batch(&[&[1.0f32, 0.0, 0.0, 0.0][..]], &[1], None)
        .unwrap();
    s.close().unwrap();
    for id in 2..=3u64 {
        let mut s = RvfStore::open(&path).unwrap();
        s.ingest_batch(&[&[id as f32, 0.0, 0.0, 0.0][..]], &[id], None)
            .unwrap();
        s.close().unwrap();
    }
    let payloads = witness_payloads(&std::fs::read(&path).unwrap());
    assert_eq!(payloads.len(), 3, "one witness segment per session");
    assert!(
        payloads.iter().all(|p| p.len() == 73),
        "one 73-byte entry each"
    );
    let chain: Vec<u8> = payloads.concat();
    let entries = rvf_crypto::verify_witness_chain(&chain).expect("chain verifies");
    assert_eq!(entries.len(), 3, "three entries");

    for at in [40usize, 73 + 40] {
        let mut bad = chain.clone();
        bad[at] ^= 1;
        assert!(
            rvf_crypto::verify_witness_chain(&bad).is_err(),
            "a changed byte {at} is detected"
        );
    }
    let mut dropped = payloads[0].clone();
    dropped.extend_from_slice(&payloads[2]);
    assert!(
        rvf_crypto::verify_witness_chain(&dropped).is_err(),
        "a dropped middle entry is detected"
    );
}

#[test]
fn unlisted_audit_witness_does_not_break_the_chain_after_reopen() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("a.rvf");
    let mut o = RvfOptions {
        dimension: 4,
        ..Default::default()
    };
    o.witness.audit_queries = true;
    let mut s = RvfStore::create(&path, o).unwrap();
    s.ingest_batch(&[&[1.0f32, 0.0, 0.0, 0.0][..]], &[1], None)
        .unwrap();
    s.query_audited(
        &[1.0, 0.0, 0.0, 0.0],
        1,
        &rvf_runtime::QueryOptions::default(),
    )
    .unwrap();
    s.close().unwrap();
    let mut s = RvfStore::open(&path).unwrap();
    s.ingest_batch(&[&[2.0f32, 0.0, 0.0, 0.0][..]], &[2], None)
        .unwrap();
    s.close().unwrap();
    let payloads = witness_payloads(&std::fs::read(&path).unwrap());
    assert_eq!(payloads.len(), 3, "ingest, audited query, ingest");
    rvf_crypto::verify_witness_chain(&payloads.concat())
        .expect("file-order chain must verify after reopen");
}

#[test]
fn a_packed_store_carries_one_verifiable_chain_ending_at_the_pinned_head() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("p.rvf");
    let pin = d.path().join("p.rvf.pin");
    let input = (0..5).fold(String::new(), |mut text, i| {
        writeln!(
            text,
            "{{\"namespace\":\"n\",\"key\":\"k{i}\",\"value\":{i}}}"
        )
        .unwrap();
        text
    });
    let packed = stratum_rvf::pack(
        Cursor::new(input),
        &store,
        &pin,
        stratum_rvf::Overwrite::Refuse,
    )
    .unwrap();

    let payloads = witness_payloads(&std::fs::read(&store).unwrap());
    let chain: Vec<u8> = payloads.concat();
    let entries = rvf_crypto::verify_witness_chain(&chain).expect("the packed chain verifies");
    assert!(
        entries.len() >= 5,
        "at least one witness entry for each of the five records, got {}",
        entries.len()
    );
    let last = &chain[chain.len() - rvf_crypto::WITNESS_ENTRY_SIZE..];
    assert_eq!(
        hex::encode(rvf_crypto::chain_entry_hash(last)),
        packed.pin.witness_head,
        "the pin record's witness head is the hash of the file's newest entry"
    );
}
