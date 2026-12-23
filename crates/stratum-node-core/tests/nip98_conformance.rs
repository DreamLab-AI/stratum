//! The estate's NIP-98 conformance corpus, run through this crate's verifier.
//!
//! `tests/vectors/nip98/` is a verbatim copy of the forum's
//! `contracts/nip98/v1/` corpus; `tests/vectors/README.md` records the commit
//! it came from. The copy is never edited: [`vendored_files_match_the_manifest`]
//! fails if it drifts from the source's `MANIFEST.sha256`.
//!
//! [`every_vector_gives_the_expected_outcome`] presents each vector's header
//! once per expected outcome, with the clock and age limit the vector names,
//! and maps [`VerifyRequestError`] onto the corpus's outcome codes.
//! [`verify_request`] deliberately does not provide single use: durable
//! replay protection belongs to the caller, keyed by
//! [`VerifiedRequest::event_id`](stratum_node_core::VerifiedRequest::event_id).
//! The test therefore keeps the caller's replay record the way the Stratum
//! gate does (`stratum-gate/src/replay.rs`): an event ID is recorded only
//! after every other check has passed, so a refused presentation records
//! nothing.

use std::collections::HashSet;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use stratum_node_core::{
    verify_request, EventId, ExpectedRequest, ParseEventError, RequestPolicy, UnixTime,
    VerifyRequestError,
};

const VECTORS: &[u8] = include_bytes!("vectors/nip98/vectors.json");
const README: &[u8] = include_bytes!("vectors/nip98/README.md");
const MANIFEST: &str = include_str!("vectors/nip98/MANIFEST.sha256");

/// The number of vectors in version 1 of the corpus. A re-vendored corpus
/// with more or fewer vectors must be read before this number is changed.
const VECTOR_COUNT: usize = 17;

/// Vectors on which Stratum knowingly differs from the corpus, with the
/// reason. Empty: Stratum gives every expected outcome.
const KNOWN_DIFFERENCES: &[(&str, &str)] = &[];

#[derive(Deserialize)]
struct Corpus {
    contract: String,
    version: u32,
    outcomes: Vec<String>,
    vectors: Vec<Vector>,
}

#[derive(Deserialize)]
struct Vector {
    case: String,
    authorization_header: String,
    request: Request,
    now: u64,
    max_age_secs: u64,
    expect: Vec<String>,
}

#[derive(Deserialize)]
struct Request {
    method: String,
    url: String,
    body_utf8: Option<String>,
}

fn corpus() -> Corpus {
    serde_json::from_slice(VECTORS).expect("vendored vectors.json parses")
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The corpus's outcome code for a verifier result. The corpus fixes which
/// requests are accepted and which are refused, not the wording of an error,
/// so several of Stratum's errors share a code. An error with no counterpart
/// in the corpus is returned as its own name, which matches no expectation.
fn outcome(result: &Result<EventId, VerifyRequestError>) -> String {
    let code = match result {
        Ok(_) => "ok",
        Err(VerifyRequestError::UrlMismatch) => "url_mismatch",
        Err(VerifyRequestError::MethodMismatch) => "method_mismatch",
        Err(VerifyRequestError::PayloadMismatch) => "payload_mismatch",
        Err(VerifyRequestError::MissingPayloadTag) => "missing_payload_tag",
        Err(
            VerifyRequestError::CreatedTooLongAgo { .. }
            | VerifyRequestError::CreatedTooFarInFuture { .. },
        ) => "timestamp_expired",
        Err(VerifyRequestError::Event(
            ParseEventError::IdMismatch | ParseEventError::BadSignature,
        )) => "invalid_signature",
        Err(VerifyRequestError::WrongKind { .. }) => "wrong_kind",
        Err(other) => return format!("unmapped: {other:?}"),
    };
    code.to_owned()
}

/// Presents one vector's header once per expected outcome against a fresh
/// replay record, returning the outcome codes in order.
fn run(vector: &Vector) -> Vec<String> {
    let policy = RequestPolicy::new()
        .with_max_clock_skew(Duration::from_secs(vector.max_age_secs))
        .expect("the vector's age limit is within the profile's 60 seconds");
    let body = vector.request.body_utf8.as_deref().map(str::as_bytes);
    let expected = ExpectedRequest::new(&vector.request.method, &vector.request.url, body);
    let now = UnixTime::from_secs(vector.now);
    let mut seen: HashSet<EventId> = HashSet::new();
    vector
        .expect
        .iter()
        .map(|_| {
            let result = verify_request(&vector.authorization_header, &expected, now, &policy)
                .map(|verified| verified.event_id());
            if let Ok(id) = result {
                if !seen.insert(id) {
                    return "replayed".to_owned();
                }
            }
            outcome(&result)
        })
        .collect()
}

#[test]
fn vendored_files_match_the_manifest() {
    let mut checked = Vec::new();
    for line in MANIFEST.lines().filter(|line| !line.trim().is_empty()) {
        let (digest, name) = line
            .split_once("  ")
            .expect("manifest lines are `<sha256>  <file>`");
        let bytes = match name {
            "vectors.json" => VECTORS,
            "README.md" => README,
            other => panic!("the manifest names {other}, which is not vendored"),
        };
        assert_eq!(
            sha256_hex(bytes),
            digest,
            "{name} differs from the manifest: re-vendor it, do not edit it"
        );
        checked.push(name);
    }
    checked.sort_unstable();
    assert_eq!(checked, ["README.md", "vectors.json"], "manifest coverage");
}

#[test]
fn every_vector_gives_the_expected_outcome() {
    let corpus = corpus();
    assert_eq!(corpus.contract, "nip98-conformance");
    assert_eq!(corpus.version, 1);
    assert_eq!(corpus.vectors.len(), VECTOR_COUNT, "vector count");

    let mut failures = Vec::new();
    for vector in &corpus.vectors {
        for code in &vector.expect {
            assert!(
                corpus.outcomes.contains(code),
                "{}: {code} is not a corpus outcome",
                vector.case
            );
        }
        let got = run(vector);
        let known = KNOWN_DIFFERENCES
            .iter()
            .find(|(case, _)| *case == vector.case);
        match (got == vector.expect, known) {
            (true, None) | (false, Some(_)) => {}
            (true, Some((case, _))) => failures.push(format!(
                "{case}: listed as a known difference but now conforms; remove it"
            )),
            (false, None) => failures.push(format!(
                "{}: expected {:?}, got {got:?}",
                vector.case, vector.expect
            )),
        }
    }
    for (case, _) in KNOWN_DIFFERENCES {
        assert!(
            corpus.vectors.iter().any(|vector| vector.case == *case),
            "known difference {case} names no vector"
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
