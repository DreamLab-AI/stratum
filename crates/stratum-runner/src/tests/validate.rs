//! E3b.14: request refusals that need no daemon.

use serde_json::json;
use stratum_work_wire::runner::WorkspaceMount;

use super::{did, lease, request, request_json, CANARY};
use crate::refusal::Refusal;
use crate::slots::SlotsConfig;
use crate::validate::{parse_create, validate, Ceilings};

fn parse(value: &serde_json::Value) -> Result<(), Refusal> {
    let request = parse_create(&serde_json::to_vec(value).expect("serialises"))?;
    validate(&request, &Ceilings::DEFAULT, &SlotsConfig::none())
}

fn field_of(value: &serde_json::Value) -> Option<&'static str> {
    let refusal = parse(value).expect_err("refused");
    assert_eq!(refusal.status, 400, "{refusal:?}");
    assert_eq!(refusal.code, "bad_request", "{refusal:?}");
    refusal.field
}

#[test]
fn e3b_14_a_valid_request_passes() {
    assert_eq!(
        parse(&request_json(did(2), lease(1))),
        Ok(()),
        "the base request is valid"
    );
}

#[test]
fn e3b_14_an_extra_environment_name_is_refused() {
    let mut body = request_json(did(2), lease(1));
    body["env"]["LD_PRELOAD"] = json!("/tmp/x.so");
    assert_eq!(
        field_of(&body),
        Some("env"),
        "a name outside the fixed list"
    );
}

#[test]
fn e3b_14_a_repeated_environment_name_is_refused() {
    let body = serde_json::to_string(&request_json(did(2), lease(1))).expect("serialises");
    let repeated = body.replacen(
        "\"STRATUM_PERIOD\":3",
        "\"STRATUM_PERIOD\":3,\"STRATUM_PERIOD\":4",
        1,
    );
    assert_ne!(body, repeated, "the name was repeated");
    let refusal = parse_create(repeated.as_bytes()).expect_err("refused");
    assert_eq!(refusal.status, 400, "{refusal:?}");
}

#[test]
fn e3b_14_zero_negative_and_over_ceiling_limits_are_refused() {
    for (member, value) in [
        ("cpus_milli", json!(0)),
        ("memory_bytes", json!(0)),
        ("pids", json!(0)),
        ("tmp_bytes", json!(0)),
        ("cpus_milli", json!(4001)),
        ("memory_bytes", json!(4_294_967_297_u64)),
        ("pids", json!(513)),
        ("tmp_bytes", json!(1_073_741_825_u64)),
        ("cpus_milli", json!(-1)),
        ("memory_bytes", json!(-512)),
        ("pids", json!(1.5)),
        ("tmp_bytes", json!("64")),
    ] {
        let mut body = request_json(did(2), lease(1));
        body["limits"][member] = value.clone();
        if member == "tmp_bytes" && value == json!(1_073_741_825_u64) {
            body["limits"]["memory_bytes"] = json!(2_147_483_648_u64);
        }
        let field = field_of(&body).expect("a field is named");
        assert_eq!(field, format!("limits.{member}"), "{member} = {value}");
    }
}

#[test]
fn e3b_14_tmp_at_or_above_memory_is_refused() {
    let mut body = request_json(did(2), lease(1));
    body["limits"]["memory_bytes"] = json!(64 * 1024 * 1024);
    body["limits"]["tmp_bytes"] = json!(64 * 1024 * 1024);
    assert_eq!(
        field_of(&body),
        Some("limits.tmp_bytes"),
        "equal is refused"
    );
    body["limits"]["tmp_bytes"] = json!(64 * 1024 * 1024 - 1);
    assert_eq!(parse(&body), Ok(()), "just below passes");
}

#[test]
fn e3b_14_a_malformed_lease_id_is_refused() {
    for bad in [
        json!("AB".repeat(16)),
        json!("ab".repeat(15)),
        json!("zz".repeat(16)),
        json!(7),
    ] {
        let mut body = request_json(did(2), lease(1));
        body["lease"] = bad.clone();
        assert_eq!(field_of(&body), Some("lease"), "lease {bad}");
    }
}

#[test]
fn e3b_14_a_slot_not_in_the_list_is_refused() {
    let workspace = |slot: &str, mode| {
        let mut request = request(did(2), lease(1));
        request.workspace = Some(WorkspaceMount {
            slot: slot.to_owned(),
            mode,
        });
        request
    };
    let write = stratum_node_core::WorkspaceMode::Write;
    let refused = |request, slots: &SlotsConfig| {
        let refusal = validate(&request, &Ceilings::DEFAULT, slots).expect_err("refused");
        assert_eq!(refusal.status, 400, "{refusal:?}");
        assert_eq!(refusal.code, "bad_request", "{refusal:?}");
        refusal.field
    };

    // A runner without slots refuses every workspace, as in Step 3b-2.
    for slot in ["slot0", "slot-1", "markers", ""] {
        assert_eq!(
            refused(workspace(slot, write), &SlotsConfig::none()),
            Some("workspace"),
            "{slot:?} on a runner without slots"
        );
    }

    let slots = SlotsConfig::from_flags(
        "slot0,slot2",
        std::path::Path::new("/run/workspaces"),
        Some("/srv/stratum/workspaces"),
        None,
    )
    .expect("valid flags");
    for slot in [
        "slot1", "slot00", "markers", "reports", "../slot0", "slot0/", "",
    ] {
        assert_eq!(
            refused(workspace(slot, write), &slots),
            Some("workspace"),
            "{slot:?} is not one of the runner's slots"
        );
    }
    assert_eq!(
        refused(
            workspace("slot0", stratum_node_core::WorkspaceMode::None),
            &slots
        ),
        Some("workspace"),
        "a workspace with no mode mounts nothing"
    );
    for mode in [stratum_node_core::WorkspaceMode::Read, write] {
        assert_eq!(
            validate(&workspace("slot2", mode), &Ceilings::DEFAULT, &slots),
            Ok(()),
            "a configured slot, {mode:?}: well-formed (the marker is checked at the create)"
        );
    }
}

#[test]
fn e3b_14_an_environment_disagreeing_with_the_request_is_refused() {
    let mut body = request_json(did(2), lease(1));
    body["env"]["STRATUM_INSTALLATION"] = json!("08".repeat(16));
    assert_eq!(
        field_of(&body),
        Some("env.STRATUM_INSTALLATION"),
        "another installation"
    );
    let mut body = request_json(did(2), lease(1));
    body["env"]["STRATUM_POD"] = json!(format!("/pods/{}/", did(3).to_hex()));
    assert_eq!(field_of(&body), Some("env.STRATUM_POD"), "another pod");
}

#[test]
fn e3b_14_each_malformed_member_is_named() {
    let cases: [(&str, serde_json::Value, &str); 9] = [
        ("/owner", json!("did:nostr:00"), "owner"),
        ("/generation", json!(-1), "generation"),
        ("/installation", json!("x"), "installation"),
        ("/image_id", json!("sha256:XYZ"), "image_id"),
        ("/not_after", json!("soon"), "not_after"),
        (
            "/env/STRATUM_LEASE_SECRET",
            json!(CANARY.to_uppercase()),
            "env.STRATUM_LEASE_SECRET",
        ),
        (
            "/env/STRATUM_LEASE_DEADLINE",
            json!(-5),
            "env.STRATUM_LEASE_DEADLINE",
        ),
        ("/env/STRATUM_POD", json!("/etc/"), "env.STRATUM_POD"),
        ("/env/STRATUM_PERIOD", json!("3"), "env.STRATUM_PERIOD"),
    ];
    for (pointer, value, field) in cases {
        let mut body = request_json(did(2), lease(1));
        *body.pointer_mut(pointer).expect("the member exists") = value;
        assert_eq!(field_of(&body), Some(field), "{pointer}");
    }
    let mut body = request_json(did(2), lease(1));
    body.as_object_mut().expect("an object").remove("not_after");
    assert_eq!(field_of(&body), Some("not_after"), "a missing member");
    let mut body = request_json(did(2), lease(1));
    body["extra"] = json!(1);
    assert_eq!(field_of(&body), Some("body"), "an unknown member");
    assert_eq!(
        parse_create(b"not json")
            .map(|_| ())
            .expect_err("refused")
            .field,
        Some("body"),
        "not JSON"
    );
}
