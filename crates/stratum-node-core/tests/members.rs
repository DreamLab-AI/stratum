//! Wire shapes of the Step 3a member routes and the new error codes.

use stratum_node_core::{
    ArchiveResponse, DidNostr, Enforcement, ErrorCode, EventId, MemberActionRequest, MemberState,
    MemberView, ParseRemovalArchiveError, RemovalArchive, RemoveRequest, RemoveResponse,
    ResumeResponse, SuspendResponse, UnixTime,
};

const NODE: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";

fn node() -> DidNostr {
    DidNostr::from_hex(NODE).expect("valid key")
}

#[test]
fn error_codes_have_the_contract_statuses() {
    let expected = [
        ("suspended", 403),
        ("archive_required", 409),
        ("pod_data_present", 409),
        ("app_forbidden", 403),
        ("rate_limited", 429),
        ("lease_revoked", 403),
        ("outside_grant", 403),
        ("lease_starting", 503),
        ("lease_expired", 503),
        ("busy", 503),
        ("pod_auth_refused", 503),
        ("key_disabled", 403),
        ("no_window", 403),
        ("outside_pod", 403),
        ("payload_rule", 400),
        ("application_unavailable", 409),
        ("image_has_volumes", 409),
        ("image_absent", 409),
        ("workspace_unavailable", 409),
        ("container_identity_conflict", 409),
        ("create_expired", 409),
        ("runner_unavailable", 503),
        ("signer_unavailable", 503),
        ("workspace_present", 409),
        ("workspace_in_use", 409),
        ("workspace_mismatch", 409),
        ("workspace_wipe_incomplete", 409),
        // Step 4f.
        ("schedule_too_frequent", 409),
        ("schedule_fixed", 409),
        ("member_limit", 409),
        // Step 4f, slice 2.
        ("secret_undeclared", 400),
        ("secret_invalid", 400),
        ("secret_stale", 409),
        // Step 4f, slice 3.
        ("terms_changed", 409),
    ];
    assert_eq!(ErrorCode::ALL.len(), expected.len(), "defined error codes");
    for (code, status) in expected {
        let found = ErrorCode::from_code(code).expect("defined");
        assert_eq!(found.as_str(), code, "code");
        assert_eq!(found.status(), status, "{code} status");
        assert_eq!(found.to_string(), code, "display");
    }
}

#[test]
fn requests_serialise_in_order_and_refuse_unknown_members() {
    let action = MemberActionRequest {
        node: node(),
        operation_id: "s-1".parse().expect("op"),
    };
    assert_eq!(
        serde_json::to_string(&action).expect("serialise"),
        format!(r#"{{"node":"did:nostr:{NODE}","operation_id":"s-1"}}"#),
        "member order"
    );
    let remove = RemoveRequest {
        node: node(),
        operation_id: "r-1".parse().expect("op"),
        require_archive: true,
    };
    assert_eq!(
        serde_json::to_string(&remove).expect("serialise"),
        format!(r#"{{"node":"did:nostr:{NODE}","operation_id":"r-1","require_archive":true}}"#),
        "require_archive is always written"
    );
    for body in [
        format!(r#"{{"node":"did:nostr:{NODE}","operation_id":"r-1","extra":true}}"#),
        format!(r#"{{"node":"did:nostr:{NODE}"}}"#),
        format!(r#"{{"node":"did:nostr:{NODE}","operation_id":"r-1","require_archive":"no"}}"#),
    ] {
        assert!(
            serde_json::from_str::<RemoveRequest>(&body).is_err(),
            "{body}"
        );
    }
    let defaulted: RemoveRequest = serde_json::from_str(&format!(
        r#"{{"node":"did:nostr:{NODE}","operation_id":"r-1"}}"#
    ))
    .expect("defaults");
    assert!(
        defaulted.require_archive,
        "an archive is required by default"
    );
}

#[test]
fn responses_tolerate_members_they_do_not_name() {
    let suspend: SuspendResponse = serde_json::from_str(
        r#"{"state":"suspended","enforcement":"enforced","directory_rev":3,"suspension":2,"new":1}"#,
    )
    .expect("extra member ignored");
    assert_eq!(
        suspend,
        SuspendResponse {
            state: MemberState::Suspended,
            enforcement: Enforcement::Enforced,
            directory_rev: 3,
            suspension: 2,
        },
        "suspend"
    );
    let resume: ResumeResponse =
        serde_json::from_str(r#"{"state":"provisioned","x":[]}"#).expect("resume");
    assert_eq!(resume.state, MemberState::Provisioned, "resume");
    assert!(
        serde_json::from_str::<SuspendResponse>(
            r#"{"state":"suspended","enforcement":"pending","directory_rev":3,"suspension":2}"#
        )
        .is_err(),
        "enforcement is one of two names"
    );
}

#[test]
fn removal_archive_is_a_reference_or_waived() {
    let id = EventId::from_bytes([0x5a; 32]);
    let cases = [
        (RemovalArchive::Waived, "\"waived\"".to_owned()),
        (RemovalArchive::Archive(id), format!("\"{}\"", id.to_hex())),
    ];
    for (value, json) in cases {
        assert_eq!(
            serde_json::to_string(&value).expect("serialise"),
            json,
            "{value}"
        );
        assert_eq!(
            serde_json::from_str::<RemovalArchive>(&json).expect("parse"),
            value,
            "{json}"
        );
    }
    for bad in ["Waived", "", "waived ", &"5A".repeat(32), &"5a".repeat(31)] {
        assert_eq!(
            bad.parse::<RemovalArchive>(),
            Err(ParseRemovalArchiveError),
            "{bad:?}"
        );
    }
    let removed = RemoveResponse {
        state: MemberState::Removed,
        purge_not_before: UnixTime::from_secs(10),
        archive: RemovalArchive::Archive(id),
    };
    let text = serde_json::to_string(&removed).expect("serialise");
    assert_eq!(
        serde_json::from_str::<RemoveResponse>(&text).expect("parse"),
        removed,
        "round trip"
    );
}

#[test]
fn archive_and_member_view_round_trip() {
    let archive = ArchiveResponse {
        directory: "archive-1".to_owned(),
        entries: 7,
        bytes: 1024,
        manifest: EventId::from_bytes([1; 32]),
    };
    let text = serde_json::to_string(&archive).expect("serialise");
    assert_eq!(
        serde_json::from_str::<ArchiveResponse>(&text).expect("parse"),
        archive,
        "archive"
    );

    let view = MemberView {
        did: node(),
        state: MemberState::Removed,
        generation: 2,
        suspension: 0,
        reserved_at: UnixTime::from_secs(1),
        provisioned_at: None,
        activated_at: None,
        suspended_at: None,
        cancelled_at: None,
        removed_at: Some(UnixTime::from_secs(9)),
        enforcement: None,
        over_quota: true,
        pod_bytes: None,
        measured_at: None,
        measurement_ms: None,
        purge_not_before: Some(UnixTime::from_secs(129)),
        archive: None,
        authorisation: None,
        keys: None,
        work: None,
        workspace: None,
    };
    let value = serde_json::to_value(&view).expect("serialise");
    assert_eq!(value["state"], "removed", "state");
    assert_eq!(value["over_quota"], true, "over_quota");
    assert_eq!(
        value["enforcement"],
        serde_json::Value::Null,
        "no enforcement"
    );
    assert_eq!(value["purge_not_before"], 129, "purge time");
    assert_eq!(
        serde_json::from_value::<MemberView>(value).expect("parse"),
        view,
        "view"
    );
}
