//! Step 3a member states: the three predicates over every state (D37), and
//! the gate's tolerant directory reading (E3a.24, D05).

use stratum_node_core::{DirectoryMemberState, MemberState};

/// The contract's table, written out by hand so a change to any predicate
/// must change this test too: (state, holds a slot, may provision, listed).
const TABLE: [(MemberState, bool, bool, bool); 6] = [
    (MemberState::Reserved, true, true, false),
    (MemberState::Provisioned, true, true, true),
    (MemberState::Active, true, true, true),
    (MemberState::Cancelled, false, false, false),
    (MemberState::Suspended, true, false, true),
    (MemberState::Removed, false, false, false),
];

#[test]
fn predicates_match_the_contract_for_every_state() {
    assert_eq!(
        TABLE.len(),
        MemberState::ALL.len(),
        "every state is in the table"
    );
    for (state, slot, provision, listed) in TABLE {
        assert!(MemberState::ALL.contains(&state), "{state} is in ALL");
        assert_eq!(state.holds_slot(), slot, "{state}: holds a slot");
        assert_eq!(state.may_provision(), provision, "{state}: may provision");
        assert_eq!(
            state.is_listed(),
            listed,
            "{state}: listed in the directory"
        );
    }
}

#[test]
fn provisioning_never_acts_on_a_suspended_or_removed_member() {
    for state in MemberState::ALL {
        if matches!(state, MemberState::Suspended | MemberState::Removed) {
            assert!(!state.may_provision(), "{state}");
        }
        if state.may_provision() {
            assert!(state.holds_slot(), "{state}: provisioning implies a slot");
        }
    }
}

#[test]
fn directory_state_keeps_unknown_names_as_unknown() {
    for state in MemberState::ALL {
        let json = format!("\"{state}\"");
        let read: DirectoryMemberState = serde_json::from_str(&json).expect("known state");
        assert_eq!(read, DirectoryMemberState::Known(state), "{state}");
        assert_eq!(
            serde_json::to_string(&read).expect("serialise"),
            json,
            "{state} round trip"
        );
    }
    for unknown in ["frozen", "Active", "SUSPENDED", "", "unknown", "removed "] {
        let read: DirectoryMemberState =
            serde_json::from_str(&serde_json::to_string(unknown).expect("string"))
                .expect("an unknown name is not an error");
        assert_eq!(read, DirectoryMemberState::Unknown, "{unknown:?}");
        assert_eq!(read.admits(), None, "{unknown:?} is refused");
        assert_eq!(read.known(), None, "{unknown:?}");
    }
    for not_a_string in ["1", "null", "true", "{}", "[\"active\"]"] {
        assert!(
            serde_json::from_str::<DirectoryMemberState>(not_a_string).is_err(),
            "{not_a_string} is not a state name"
        );
    }
}

#[test]
fn directory_state_admits_only_provisioned_and_active() {
    for state in MemberState::ALL {
        let expected = matches!(state, MemberState::Provisioned | MemberState::Active);
        assert_eq!(
            DirectoryMemberState::from(state).admits(),
            expected.then_some(state),
            "{state}"
        );
    }
}

/// E3a.24's shape at the type level: a document listing an invented state
/// beside a valid member parses, and keeps both entries.
#[test]
fn one_unknown_member_does_not_fail_the_document() {
    #[derive(serde::Deserialize)]
    struct Entry {
        pk: String,
        state: DirectoryMemberState,
    }
    let doc = r#"[{"pk":"a","state":"active"},{"pk":"b","state":"hibernating"}]"#;
    let entries: Vec<Entry> = serde_json::from_str(doc).expect("document parses");
    assert_eq!(entries.len(), 2, "both kept");
    assert_eq!(entries[0].pk, "a", "first key");
    assert_eq!(
        entries[0].state.admits(),
        Some(MemberState::Active),
        "valid member admitted"
    );
    assert_eq!(entries[1].pk, "b", "second key");
    assert_eq!(
        entries[1].state,
        DirectoryMemberState::Unknown,
        "unknown member refused"
    );
    assert!(
        serde_json::from_str::<Vec<(String, MemberState)>>(r#"[["b","hibernating"]]"#).is_err(),
        "strict parsing still fails on the same name"
    );
}
