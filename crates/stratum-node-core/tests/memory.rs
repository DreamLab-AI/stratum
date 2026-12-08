//! Wire shapes and validation rules of the Step 4e memory grant, federated
//! request and answer types (MG4, MG20).

use std::time::Duration;

use stratum_node_core::{
    federation_content_encoded_len, fit_memory_answer, is_memory_kind, is_valid_memory_namespace,
    DidNostr, MemoryAccess, MemoryAnswer, MemoryAnswerStatus, MemoryGrantError, MemoryGrantList,
    MemoryGrantRequest, MemoryGrantRevocation, MemoryGrantRevokeRequest, MemoryGrantState,
    MemoryGrantView, MemoryOp, MemoryOperation, MemoryRequestBody, MemoryRequestEnvelope,
    MemoryRequestError, MemoryResult, RemoteMemoryQueued, RemoteMemoryRequest, RemoteMemoryState,
    RemoteMemoryView, UnixTime, DEFAULT_FEDERATION_KIND, DEFAULT_MEMORY_SEARCH_LIMIT,
    HTTP_AUTH_KIND, MAX_FEDERATION_CONTENT_BYTES, MAX_MEMORY_AUTHORIZATION_BYTES,
    MAX_MEMORY_GRANT_LIST, MAX_MEMORY_GRANT_NAMESPACES, MAX_MEMORY_GRANT_SECS,
    MAX_MEMORY_KEY_BYTES, MAX_MEMORY_NAMESPACE_BYTES, MAX_MEMORY_QUERY_BYTES,
    MAX_MEMORY_REQUEST_BODY_BYTES, MAX_MEMORY_SEARCH_LIMIT, MEMORY_ANSWER_KIND,
    MEMORY_REMOTE_ANSWERED_SECS, MEMORY_REMOTE_PENDING_SECS, MEMORY_REQUEST_KIND,
    NIP59_GIFT_WRAP_KIND, NIP59_SEAL_KIND,
};

const NODE: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const PEER: &str = "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
const GRANTOR: &str = "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9";
const GRANTEE: &str = "e493dbf1c10d80f3581e4904930b1404cc6c13900ee0758474fa94abe8c4cd13";

const NOW: UnixTime = UnixTime::from_secs(1_800_000_000);

fn did(hex: &str) -> DidNostr {
    DidNostr::from_hex(hex).expect("valid key")
}

fn grant(namespaces: &[&str]) -> MemoryGrantRequest {
    MemoryGrantRequest {
        node: did(NODE),
        peer: did(PEER),
        grantee: did(GRANTEE),
        namespaces: namespaces.iter().map(|&name| name.to_owned()).collect(),
        access: MemoryAccess::Read,
        expires_at: NOW
            .checked_add(Duration::from_secs(3600))
            .expect("no overflow"),
        operation_id: "grant-1".parse().expect("valid operation id"),
    }
}

fn search_body() -> MemoryRequestBody {
    MemoryRequestBody {
        node: did(NODE),
        peer: did(PEER),
        grantor: did(GRANTOR),
        op: MemoryOp::Search,
        namespace: "project-notes".to_owned(),
        query: Some("release plan".to_owned()),
        limit: Some(5),
        key: None,
    }
}

fn snippet_row(index: usize, snippet_bytes: usize) -> MemoryResult {
    MemoryResult {
        namespace: "project-notes".to_owned(),
        key: format!("key-{index}"),
        score: Some(0.5),
        snippet: Some("s".repeat(snippet_bytes)),
        value: None,
        value_bytes: None,
    }
}

#[test]
fn kinds_are_ephemeral_adjacent_and_distinct_from_kinds_in_use() {
    assert_eq!(
        MEMORY_ANSWER_KIND,
        MEMORY_REQUEST_KIND + 1,
        "the answer kind follows the request kind"
    );
    for kind in [MEMORY_REQUEST_KIND, MEMORY_ANSWER_KIND] {
        assert!(
            (20_000..30_000).contains(&kind),
            "{kind} is in the ephemeral range"
        );
        assert!(is_memory_kind(kind), "{kind} is a memory kind");
        for used in [
            DEFAULT_FEDERATION_KIND,
            NIP59_SEAL_KIND,
            NIP59_GIFT_WRAP_KIND,
            HTTP_AUTH_KIND,
        ] {
            assert_ne!(kind, used, "{kind} collides with a kind already in use");
        }
    }
    assert!(
        !is_memory_kind(DEFAULT_FEDERATION_KIND),
        "kind 14 is not a memory kind"
    );
}

#[test]
fn grant_request_round_trips_in_declaration_order_and_refuses_unknown_members() {
    let body = grant(&["project-notes"]);
    let text = serde_json::to_string(&body).expect("serialise");
    assert_eq!(
        text,
        format!(
            r#"{{"node":"did:nostr:{NODE}","peer":"did:nostr:{PEER}","grantee":"did:nostr:{GRANTEE}","namespaces":["project-notes"],"access":"read","expires_at":1800003600,"operation_id":"grant-1"}}"#
        ),
        "declaration order, so a client signs the bytes it sends"
    );
    assert_eq!(
        serde_json::from_str::<MemoryGrantRequest>(&text).expect("parse"),
        body,
        "round trip"
    );

    let extra = text.replacen('{', r#"{"grantor":"did:nostr:x","#, 1);
    assert!(
        serde_json::from_str::<MemoryGrantRequest>(&extra).is_err(),
        "a body cannot name a grantor (MG2)"
    );
    let write = text.replace(r#""access":"read""#, r#""access":"write""#);
    assert!(
        serde_json::from_str::<MemoryGrantRequest>(&write).is_err(),
        "access other than read is refused (MG4)"
    );
    let missing = text.replace(r#""expires_at":1800003600,"#, "");
    assert!(
        serde_json::from_str::<MemoryGrantRequest>(&missing).is_err(),
        "expires_at is required (MG4)"
    );
}

#[test]
fn grant_validation_returns_sorted_distinct_namespaces() {
    let body = grant(&["zeta", "alpha", "zeta", "Mid"]);
    let stored = body.validate(did(GRANTOR), NOW).expect("valid grant");
    assert_eq!(
        stored,
        ["Mid", "alpha", "zeta"],
        "sorted bytewise, distinct"
    );
}

#[test]
fn grant_validation_refuses_bad_namespace_lists() {
    let grantor = did(GRANTOR);
    assert_eq!(
        grant(&[]).validate(grantor, NOW),
        Err(MemoryGrantError::NamespaceCount),
        "no namespace"
    );

    let names: Vec<String> = (0..=MAX_MEMORY_GRANT_NAMESPACES)
        .map(|index| format!("ns-{index}"))
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(
        grant(&refs).validate(grantor, NOW),
        Err(MemoryGrantError::NamespaceCount),
        "17 namespaces"
    );
    assert!(
        grant(&refs[..MAX_MEMORY_GRANT_NAMESPACES])
            .validate(grantor, NOW)
            .is_ok(),
        "16 namespaces"
    );

    let longest = "n".repeat(MAX_MEMORY_NAMESPACE_BYTES);
    assert!(
        grant(&[&longest]).validate(grantor, NOW).is_ok(),
        "128 bytes"
    );
    let too_long = "n".repeat(MAX_MEMORY_NAMESPACE_BYTES + 1);
    for bad in [
        "",
        "*",
        "tab\there",
        "nul\0",
        "del\u{7f}",
        "c1\u{85}",
        &too_long,
    ] {
        assert_eq!(
            grant(&["fine", bad]).validate(grantor, NOW),
            Err(MemoryGrantError::Namespace),
            "namespace {bad:?}"
        );
        assert!(!is_valid_memory_namespace(bad), "namespace {bad:?}");
    }
    assert!(
        is_valid_memory_namespace("a*b"),
        "only the bare wildcard is refused"
    );
    // 43 three-byte characters are 129 bytes: the bound is bytes, not characters.
    assert!(
        !is_valid_memory_namespace(&"\u{20ac}".repeat(43)),
        "129 bytes in 43 characters"
    );
}

#[test]
fn grant_validation_bounds_expiry() {
    let grantor = did(GRANTOR);
    let mut body = grant(&["notes"]);

    body.expires_at = NOW;
    assert_eq!(
        body.validate(grantor, NOW),
        Err(MemoryGrantError::Expired),
        "expiry at the current second is not in the future"
    );
    body.expires_at = UnixTime::from_secs(NOW.as_secs() - 1);
    assert_eq!(
        body.validate(grantor, NOW),
        Err(MemoryGrantError::Expired),
        "past expiry"
    );
    body.expires_at = UnixTime::from_secs(NOW.as_secs() + MAX_MEMORY_GRANT_SECS);
    assert!(body.validate(grantor, NOW).is_ok(), "exactly 90 days");
    body.expires_at = UnixTime::from_secs(NOW.as_secs() + MAX_MEMORY_GRANT_SECS + 1);
    assert_eq!(
        body.validate(grantor, NOW),
        Err(MemoryGrantError::ExpiresTooLate),
        "one second past 90 days"
    );
    assert_eq!(MAX_MEMORY_GRANT_SECS, 90 * 24 * 60 * 60, "90 days");
}

#[test]
fn grant_validation_refuses_a_grantee_who_is_the_grantor_or_the_peer() {
    let mut body = grant(&["notes"]);
    body.grantee = did(GRANTOR);
    assert_eq!(
        body.validate(did(GRANTOR), NOW),
        Err(MemoryGrantError::GranteeIsGrantor),
        "grantee is the signer"
    );
    body.grantee = did(PEER);
    assert_eq!(
        body.validate(did(GRANTOR), NOW),
        Err(MemoryGrantError::GranteeIsPeer),
        "grantee is the peer node"
    );
}

#[test]
fn grant_view_omits_an_absent_revocation() {
    let view = MemoryGrantView {
        grant_id: "ab".repeat(32).parse().expect("event id"),
        grantor: did(GRANTOR),
        peer: did(PEER),
        grantee: did(GRANTEE),
        namespaces: vec!["notes".to_owned()],
        access: MemoryAccess::Read,
        expires_at: NOW,
        state: MemoryGrantState::Active,
        revoked_reason: None,
        created_at: NOW,
        updated_at: NOW,
    };
    let text = serde_json::to_string(&view).expect("serialise");
    assert!(!text.contains("revoked_reason"), "absent when live: {text}");
    assert!(
        text.contains(r#""state":"active""#),
        "state spelling: {text}"
    );

    let revoked = MemoryGrantView {
        state: MemoryGrantState::Revoked,
        revoked_reason: Some(MemoryGrantRevocation::PeerWithdrawn),
        ..view
    };
    let text = serde_json::to_string(&revoked).expect("serialise");
    assert!(
        text.contains(r#""state":"revoked","revoked_reason":"peer_withdrawn""#),
        "revocation spelling: {text}"
    );
    assert_eq!(
        serde_json::from_str::<MemoryGrantView>(&text).expect("parse"),
        revoked,
        "round trip"
    );
}

#[test]
fn revocation_reasons_have_one_spelling_each() {
    for (reason, text) in [
        (MemoryGrantRevocation::Member, "member"),
        (MemoryGrantRevocation::PeerWithdrawn, "peer_withdrawn"),
        (MemoryGrantRevocation::MemberRemoved, "member_removed"),
        (MemoryGrantRevocation::Replaced, "replaced"),
    ] {
        assert_eq!(reason.as_str(), text, "storage spelling");
        assert_eq!(
            serde_json::to_string(&reason).expect("serialise"),
            format!("\"{text}\""),
            "wire spelling"
        );
    }
    assert!(
        serde_json::from_str::<MemoryGrantRevocation>("\"Member\"").is_err(),
        "case-sensitive"
    );
    assert_eq!(MemoryAccess::Read.as_str(), "read", "access spelling");
    assert_eq!(
        MemoryGrantState::Revoked.as_str(),
        "revoked",
        "state spelling"
    );
}

#[test]
fn request_body_serialises_as_the_design_writes_it() {
    let text = serde_json::to_string(&search_body()).expect("serialise");
    assert_eq!(
        text,
        format!(
            r#"{{"node":"did:nostr:{NODE}","peer":"did:nostr:{PEER}","grantor":"did:nostr:{GRANTOR}","op":"search","namespace":"project-notes","query":"release plan","limit":5}}"#
        ),
        "search body"
    );
    let retrieve = MemoryRequestBody {
        op: MemoryOp::Retrieve,
        query: None,
        limit: None,
        key: Some("plan".to_owned()),
        ..search_body()
    };
    let text = serde_json::to_string(&retrieve).expect("serialise");
    assert!(
        text.ends_with(r#""op":"retrieve","namespace":"project-notes","key":"plan"}"#),
        "retrieve body: {text}"
    );
    assert!(
        serde_json::from_str::<MemoryRequestBody>(&text.replacen('{', r#"{"extra":1,"#, 1))
            .is_err(),
        "unknown member refused"
    );
    assert!(
        serde_json::from_str::<MemoryRequestBody>(
            &text.replace(r#""namespace":"project-notes","#, "")
        )
        .is_err(),
        "namespace is required"
    );
    assert!(
        serde_json::from_str::<MemoryRequestBody>(&text.replace("retrieve", "store")).is_err(),
        "no write operation exists"
    );
}

#[test]
fn request_body_operation_applies_defaults_and_bounds() {
    assert_eq!(
        search_body().operation(),
        Ok(MemoryOperation::Search {
            query: "release plan",
            limit: 5
        }),
        "search"
    );
    let defaulted = MemoryRequestBody {
        limit: None,
        ..search_body()
    };
    assert_eq!(
        defaulted.operation(),
        Ok(MemoryOperation::Search {
            query: "release plan",
            limit: DEFAULT_MEMORY_SEARCH_LIMIT
        }),
        "limit defaults to 5"
    );

    for limit in [0, MAX_MEMORY_SEARCH_LIMIT + 1] {
        let body = MemoryRequestBody {
            limit: Some(limit),
            ..search_body()
        };
        assert_eq!(
            body.operation(),
            Err(MemoryRequestError::Limit),
            "limit {limit}"
        );
    }
    for query in [
        None,
        Some(String::new()),
        Some("q".repeat(MAX_MEMORY_QUERY_BYTES + 1)),
    ] {
        let body = MemoryRequestBody {
            query: query.clone(),
            ..search_body()
        };
        assert_eq!(
            body.operation(),
            Err(MemoryRequestError::Query),
            "query {:?} bytes",
            query.map(|text| text.len())
        );
    }
    let with_key = MemoryRequestBody {
        key: Some("plan".to_owned()),
        ..search_body()
    };
    assert_eq!(
        with_key.operation(),
        Err(MemoryRequestError::UnexpectedField),
        "a search carries no key"
    );
    for namespace in ["", "*", "line\nbreak"] {
        let body = MemoryRequestBody {
            namespace: namespace.to_owned(),
            ..search_body()
        };
        assert_eq!(
            body.operation(),
            Err(MemoryRequestError::Namespace),
            "namespace {namespace:?}"
        );
    }
}

#[test]
fn retrieve_operation_requires_a_bounded_key_and_nothing_else() {
    let retrieve = MemoryRequestBody {
        op: MemoryOp::Retrieve,
        query: None,
        limit: None,
        key: Some("k".repeat(MAX_MEMORY_KEY_BYTES)),
        ..search_body()
    };
    assert!(
        matches!(retrieve.operation(), Ok(MemoryOperation::Retrieve { key }) if key.len() == 256),
        "256-byte key"
    );
    for key in [
        None,
        Some(String::new()),
        Some("k".repeat(MAX_MEMORY_KEY_BYTES + 1)),
    ] {
        let body = MemoryRequestBody {
            key,
            ..retrieve.clone()
        };
        assert_eq!(body.operation(), Err(MemoryRequestError::Key), "bad key");
    }
    let with_limit = MemoryRequestBody {
        limit: Some(1),
        ..retrieve.clone()
    };
    assert_eq!(
        with_limit.operation(),
        Err(MemoryRequestError::UnexpectedField),
        "a retrieve carries no limit"
    );
    let with_query = MemoryRequestBody {
        query: Some("q".to_owned()),
        ..retrieve
    };
    assert_eq!(
        with_query.operation(),
        Err(MemoryRequestError::UnexpectedField),
        "a retrieve carries no query"
    );
}

#[test]
fn envelope_parses_within_its_caps_only() {
    let envelope = MemoryRequestEnvelope::new("Nostr abc".to_owned(), r#"{"a":1}"#.to_owned());
    let content = envelope.to_content();
    assert_eq!(
        content, r#"{"v":1,"authorization":"Nostr abc","body":"{\"a\":1}"}"#,
        "envelope text"
    );
    assert_eq!(
        MemoryRequestEnvelope::parse(&content),
        Ok(envelope),
        "round trip"
    );

    assert_eq!(
        MemoryRequestEnvelope::parse(&content.replace(r#""v":1"#, r#""v":2"#)),
        Err(MemoryRequestError::Version),
        "unknown version"
    );
    assert_eq!(
        MemoryRequestEnvelope::parse("not json"),
        Err(MemoryRequestError::Malformed),
        "not JSON"
    );
    assert_eq!(
        MemoryRequestEnvelope::parse(&content.replacen('{', r#"{"x":1,"#, 1)),
        Err(MemoryRequestError::Malformed),
        "unknown member"
    );

    let fits = MemoryRequestEnvelope::new(
        "a".repeat(MAX_MEMORY_AUTHORIZATION_BYTES),
        "b".repeat(MAX_MEMORY_REQUEST_BODY_BYTES),
    );
    assert_eq!(fits.check(), Ok(()), "both at their caps");
    assert!(
        fits.to_content().len() <= MAX_FEDERATION_CONTENT_BYTES,
        "an envelope at both caps fits one rumor"
    );
    let long_header = MemoryRequestEnvelope::new(
        "a".repeat(MAX_MEMORY_AUTHORIZATION_BYTES + 1),
        String::new(),
    );
    assert_eq!(
        long_header.check(),
        Err(MemoryRequestError::AuthorizationTooLong),
        "2,049-byte header"
    );
    let long_body =
        MemoryRequestEnvelope::new(String::new(), "b".repeat(MAX_MEMORY_REQUEST_BODY_BYTES + 1));
    assert_eq!(
        long_body.check(),
        Err(MemoryRequestError::BodyTooLong),
        "1,025-byte body"
    );
    // Each quote in the body is two bytes once written as a JSON string,
    // so members inside their caps can still encode past one rumor.
    let escaped = MemoryRequestEnvelope::new(
        "a".repeat(MAX_MEMORY_AUTHORIZATION_BYTES),
        "\"".repeat(MAX_MEMORY_REQUEST_BODY_BYTES),
    );
    assert_eq!(
        escaped.check(),
        Err(MemoryRequestError::ContentTooLong),
        "an envelope that encodes over the rumor cap"
    );
    let oversized = format!(
        r#"{{"v":1,"authorization":"a","body":"b"}}{}"#,
        " ".repeat(MAX_FEDERATION_CONTENT_BYTES)
    );
    assert_eq!(
        MemoryRequestEnvelope::parse(&oversized),
        Err(MemoryRequestError::ContentTooLong),
        "content over the rumor cap is refused before it is parsed"
    );
}

#[test]
fn every_status_but_ok_serialises_to_the_same_shape() {
    assert_eq!(
        MemoryAnswer::status(MemoryAnswerStatus::Refused).to_content(),
        r#"{"v":1,"status":"refused"}"#,
        "the one refusal (MG16)"
    );
    for (status, text) in [
        (MemoryAnswerStatus::Stale, "stale"),
        (MemoryAnswerStatus::Busy, "busy"),
        (MemoryAnswerStatus::Unavailable, "unavailable"),
    ] {
        assert_eq!(
            MemoryAnswer::status(status).to_content(),
            format!(r#"{{"v":1,"status":"{text}"}}"#),
            "status {text}"
        );
    }

    // Even an answer built by hand with results cannot leak them when refused.
    let leaky = MemoryAnswer {
        status: MemoryAnswerStatus::Refused,
        ..MemoryAnswer::ok(vec![snippet_row(0, 10)])
    };
    assert_eq!(
        leaky.to_content(),
        r#"{"v":1,"status":"refused"}"#,
        "results are never written beside a refusal"
    );
}

#[test]
fn ok_answer_always_writes_truncated_and_results() {
    let empty = MemoryAnswer::ok(Vec::new());
    assert_eq!(
        empty.to_content(),
        r#"{"v":1,"status":"ok","truncated":false,"results":[]}"#,
        "an empty ok"
    );
    let answer = MemoryAnswer::ok(vec![MemoryResult {
        namespace: "project-notes".to_owned(),
        key: "plan".to_owned(),
        score: Some(0.71),
        snippet: Some("...".to_owned()),
        value: None,
        value_bytes: None,
    }]);
    let content = answer.to_content();
    assert_eq!(
        content,
        r#"{"v":1,"status":"ok","truncated":false,"results":[{"namespace":"project-notes","key":"plan","score":0.71,"snippet":"..."}]}"#,
        "the design's example"
    );
    assert_eq!(
        serde_json::from_str::<MemoryAnswer>(&content).expect("parse"),
        answer,
        "round trip"
    );
    let refused: MemoryAnswer =
        serde_json::from_str(r#"{"v":1,"status":"refused"}"#).expect("parse");
    assert_eq!(
        refused,
        MemoryAnswer::status(MemoryAnswerStatus::Refused),
        "absent members default"
    );
}

#[test]
fn fitting_leaves_an_answer_that_fits_untouched() {
    let answer = MemoryAnswer::ok((0..5).map(|index| snippet_row(index, 300)).collect());
    assert!(
        answer.to_content().len() <= MAX_FEDERATION_CONTENT_BYTES,
        "five snippets fit"
    );
    assert_eq!(fit_memory_answer(answer.clone()), answer, "unchanged");
}

#[test]
fn fitting_drops_results_from_the_end_and_sets_truncated() {
    let rows: Vec<MemoryResult> = (0..10).map(|index| snippet_row(index, 900)).collect();
    let answer = MemoryAnswer::ok(rows.clone());
    assert!(
        answer.to_content().len() > MAX_FEDERATION_CONTENT_BYTES,
        "ten 900-byte snippets do not fit"
    );
    let fitted = fit_memory_answer(answer);
    assert!(fitted.truncated, "truncated is set");
    assert!(
        fitted.to_content().len() <= MAX_FEDERATION_CONTENT_BYTES,
        "fits: {} bytes",
        fitted.to_content().len()
    );
    assert!(!fitted.results.is_empty(), "some results are kept");
    assert_eq!(
        fitted.results,
        rows[..fitted.results.len()],
        "the kept results are the first ones, in order"
    );

    // One more result would not have fitted: the fit is the largest prefix.
    let mut one_more = fitted.clone();
    one_more.results.push(rows[fitted.results.len()].clone());
    assert!(
        one_more.to_content().len() > MAX_FEDERATION_CONTENT_BYTES,
        "the fit keeps as many results as the cap allows"
    );
}

#[test]
fn fitting_holds_at_every_size_around_the_cap() {
    // Sweep the last row's size across the boundary: the result is always
    // inside the cap, measured as the content sits in the rumor, and is
    // cut exactly when the input was over it.
    let (mut seen_over, mut seen_under) = (false, false);
    for last in 0..400 {
        let mut rows: Vec<MemoryResult> = (0..4).map(|index| snippet_row(index, 850)).collect();
        rows.push(snippet_row(4, last));
        let answer = MemoryAnswer::ok(rows);
        let over =
            federation_content_encoded_len(&answer.to_content()) > MAX_FEDERATION_CONTENT_BYTES;
        seen_over |= over;
        seen_under |= !over;
        let fitted = fit_memory_answer(answer);
        let size = federation_content_encoded_len(&fitted.to_content());
        assert!(
            size <= MAX_FEDERATION_CONTENT_BYTES,
            "last row {last}: {size} bytes"
        );
        assert_eq!(fitted.truncated, over, "last row {last}: truncated");
        assert_eq!(
            fitted.results.len(),
            if over { 4 } else { 5 },
            "last row {last}: kept"
        );
    }
    assert!(seen_over && seen_under, "the sweep crosses the boundary");
}

#[test]
fn fitting_a_single_oversized_value_cuts_it() {
    // Escaping can grow a value past the cap: every control byte is six
    // bytes of JSON, and twelve once the content is a string in the rumor.
    let answer = MemoryAnswer::ok(vec![MemoryResult {
        namespace: "notes".to_owned(),
        key: "binaryish".to_owned(),
        score: None,
        snippet: None,
        value: Some("\u{1}".repeat(3000)),
        value_bytes: None,
    }]);
    let fitted = fit_memory_answer(answer);
    assert!(fitted.truncated, "the answer says so");
    assert_eq!(fitted.results.len(), 1, "the one result is kept");
    let kept = fitted.results[0].value.as_deref().expect("value");
    assert!(
        !kept.is_empty() && kept.len() < 3000,
        "cut: {} bytes",
        kept.len()
    );
    assert!(
        kept.chars().all(|c| c == '\u{1}'),
        "on a character boundary"
    );
    assert_eq!(
        fitted.results[0].value_bytes,
        Some(3000),
        "the stored length"
    );
    assert!(federation_content_encoded_len(&fitted.to_content()) <= MAX_FEDERATION_CONTENT_BYTES);
}

#[test]
fn fitting_drops_a_lone_result_that_cannot_fit_at_all() {
    let answer = MemoryAnswer::ok(vec![snippet_row(0, 5000)]);
    let fitted = fit_memory_answer(answer);
    assert!(fitted.truncated);
    assert_eq!(fitted.results.len(), 0, "a snippet is never cut");
    assert_eq!(
        fitted.to_content(),
        r#"{"v":1,"status":"ok","truncated":true,"results":[]}"#
    );
}

#[test]
fn fitting_keeps_an_already_truncated_flag() {
    let mut answer = MemoryAnswer::ok(vec![snippet_row(0, 10)]);
    answer.truncated = true;
    assert!(
        fit_memory_answer(answer).truncated,
        "the sidecar's truncation survives"
    );
}

#[test]
fn route_bodies_refuse_unknown_members_and_round_trip() {
    let revoke = format!(r#"{{"node":"did:nostr:{NODE}","operation_id":"revoke-1"}}"#);
    let parsed: MemoryGrantRevokeRequest = serde_json::from_str(&revoke).expect("parses");
    assert_eq!(serde_json::to_string(&parsed).expect("json"), revoke);
    let extra = format!(r#"{{"node":"did:nostr:{NODE}","operation_id":"r","x":1}}"#);
    assert!(serde_json::from_str::<MemoryGrantRevokeRequest>(&extra).is_err());

    let remote = format!(
        r#"{{"node":"did:nostr:{NODE}","peer":"did:nostr:{PEER}","authorization":"Nostr e30=","body":"{{}}","operation_id":"ask-1"}}"#
    );
    let parsed: RemoteMemoryRequest = serde_json::from_str(&remote).expect("parses");
    assert_eq!(serde_json::to_string(&parsed).expect("json"), remote);
    assert_eq!(parsed.envelope().authorization(), "Nostr e30=");
    assert_eq!(parsed.envelope().body(), "{}");
    let extra = remote.replacen('{', r#"{"grantor":"x","#, 1);
    assert!(serde_json::from_str::<RemoteMemoryRequest>(&extra).is_err());
}

#[test]
fn a_remote_view_carries_an_answer_only_when_there_is_one() {
    let pending = RemoteMemoryView {
        rumor_id: "ab".repeat(32),
        peer: did(PEER),
        state: RemoteMemoryState::Pending,
        answer: None,
    };
    let text = serde_json::to_string(&pending).expect("json");
    assert!(!text.contains("answer"), "{text}");
    assert!(text.contains(r#""state":"pending""#), "{text}");

    let answered = RemoteMemoryView {
        state: RemoteMemoryState::Answered,
        answer: Some(MemoryAnswer::status(MemoryAnswerStatus::Refused)),
        ..pending
    };
    let text = serde_json::to_string(&answered).expect("json");
    assert!(
        text.ends_with(r#""answer":{"v":1,"status":"refused"}}"#),
        "{text}"
    );
    let back: RemoteMemoryView = serde_json::from_str(&text).expect("parses");
    assert_eq!(back, answered);
    for state in [
        RemoteMemoryState::Pending,
        RemoteMemoryState::Answered,
        RemoteMemoryState::Expired,
    ] {
        assert_eq!(
            serde_json::to_string(&state).expect("json"),
            format!("\"{state}\"")
        );
    }
    let list = MemoryGrantList { grants: Vec::new() };
    assert_eq!(
        serde_json::to_string(&list).expect("json"),
        r#"{"grants":[]}"#
    );
    let queued = RemoteMemoryQueued {
        rumor_id: "cd".repeat(32),
        peer: did(PEER),
    };
    let back: RemoteMemoryQueued =
        serde_json::from_str(&serde_json::to_string(&queued).expect("json")).expect("parses");
    assert_eq!(back, queued);
}

#[test]
fn the_asking_windows_are_two_minutes_and_ten() {
    assert_eq!(MEMORY_REMOTE_PENDING_SECS, 120);
    assert_eq!(MEMORY_REMOTE_ANSWERED_SECS, 600);
    assert_eq!(MAX_MEMORY_GRANT_LIST, 64);
}

/// L1: a retrieve value at the sidecar's 3,000-byte bound made of
/// newlines is over the limit once escaped. It comes back cut, on a
/// character boundary, marked truncated with its stored length, not
/// dropped.
#[test]
fn a_value_of_newlines_at_the_bound_is_cut_not_dropped() {
    let value = "\n".repeat(3000);
    let answer = MemoryAnswer::ok(vec![MemoryResult {
        namespace: "notes".to_owned(),
        key: "plan".to_owned(),
        score: None,
        snippet: None,
        value: Some(value),
        value_bytes: None,
    }]);
    assert!(federation_content_encoded_len(&answer.to_content()) > MAX_FEDERATION_CONTENT_BYTES);
    let fitted = fit_memory_answer(answer);
    assert!(fitted.truncated);
    assert_eq!(fitted.results.len(), 1, "kept");
    let kept = fitted.results[0].value.as_deref().expect("value");
    assert!(!kept.is_empty() && kept.len() < 3000);
    assert_eq!(fitted.results[0].value_bytes, Some(3000));
    assert!(federation_content_encoded_len(&fitted.to_content()) <= MAX_FEDERATION_CONTENT_BYTES);

    // A multi-byte value is cut between characters.
    let wide = MemoryAnswer::ok(vec![MemoryResult {
        value: Some("é\n".repeat(1000)),
        value_bytes: Some(9000),
        ..fitted.results[0].clone()
    }]);
    let fitted = fit_memory_answer(wide);
    let kept = fitted.results[0].value.as_deref().expect("value");
    assert!(kept.starts_with('é'));
    assert_eq!(
        fitted.results[0].value_bytes,
        Some(9000),
        "the sidecar's length"
    );
}

#[test]
fn an_envelope_is_measured_as_it_sits_in_the_rumor() {
    let backslashes = MemoryRequestEnvelope::new("Nostr e30=".to_owned(), "\\".repeat(1024));
    assert!(
        backslashes.to_content().len() <= MAX_FEDERATION_CONTENT_BYTES,
        "raw fits"
    );
    assert_eq!(backslashes.check(), Err(MemoryRequestError::ContentTooLong));
    let plain = MemoryRequestEnvelope::new("Nostr e30=".to_owned(), "x".repeat(1024));
    assert_eq!(plain.check(), Ok(()), "positive control");
}

/// L6: an answer and a result with a member the wire does not define are
/// refused, as the request types are.
#[test]
fn an_answer_or_result_with_an_unknown_member_is_refused() {
    let ok = r#"{"v":1,"status":"ok","truncated":false,"results":[{"namespace":"notes","key":"plan","snippet":"s"}]}"#;
    assert!(
        serde_json::from_str::<MemoryAnswer>(ok).is_ok(),
        "positive control"
    );
    let refused = r#"{"v":1,"status":"refused"}"#;
    assert!(
        serde_json::from_str::<MemoryAnswer>(refused).is_ok(),
        "positive control"
    );
    for bad in [
        r#"{"v":1,"status":"ok","truncated":false,"results":[],"extra":1}"#,
        r#"{"v":1,"status":"refused","namespace":"private"}"#,
        r#"{"v":1,"status":"ok","truncated":false,"results":[{"namespace":"notes","key":"plan","tags":["x"]}]}"#,
    ] {
        assert!(serde_json::from_str::<MemoryAnswer>(bad).is_err(), "{bad}");
    }
    assert!(
        serde_json::from_str::<MemoryResult>(r#"{"namespace":"n","key":"k","metadata":{}}"#)
            .is_err()
    );
}
