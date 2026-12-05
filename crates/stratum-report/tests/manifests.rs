//! The report's and the probe's manifests validate with node-core's
//! manifest validator and grant exactly what the contract (report) and plan
//! Q23 (probe) say.

use stratum_node_sdk::stratum_node_core::{
    AclMode, ImageId, JobCeilings, PodMethod, ValidManifest, WorkspaceMode,
};

fn manifest(name: &str) -> String {
    let path = format!("{}/manifests/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path}: {err}"))
}

fn grants(valid: &ValidManifest) -> Vec<(String, Vec<AclMode>, Vec<PodMethod>)> {
    valid
        .manifest()
        .containers
        .iter()
        .map(|c| {
            (
                c.path.as_str().to_owned(),
                c.modes.clone(),
                c.operations.clone(),
            )
        })
        .collect()
}

#[test]
fn e3b_5_the_report_manifest_validates_and_grants_the_contract_containers() {
    let valid = ValidManifest::parse(manifest("report.json").as_bytes(), &JobCeilings::DEFAULT)
        .expect("report manifest validates");
    assert_eq!(valid.manifest().workspace, WorkspaceMode::None);
    assert_eq!(
        grants(&valid),
        vec![
            (
                "reports-input/".to_owned(),
                vec![AclMode::Read],
                vec![PodMethod::Get, PodMethod::Head]
            ),
            (
                "reports/".to_owned(),
                vec![AclMode::Read, AclMode::Write],
                vec![PodMethod::Get, PodMethod::Head, PodMethod::Put]
            ),
        ]
    );
}

#[test]
fn e3b_5_the_probe_manifest_validates_and_has_a_target_for_each_refusal() {
    let valid = ValidManifest::parse(manifest("probe.json").as_bytes(), &JobCeilings::DEFAULT)
        .expect("probe manifest validates");
    assert_eq!(valid.manifest().workspace, WorkspaceMode::None);
    let grants = grants(&valid);
    // Read-only container (a PUT there is 405) and a write container
    // without DELETE (a DELETE there is 405).
    assert_eq!(
        grants[0],
        (
            "reports-input/".to_owned(),
            vec![AclMode::Read],
            vec![PodMethod::Get, PodMethod::Head]
        )
    );
    assert_eq!(grants[1].0, "probe/");
    assert!(grants[1].1.contains(&AclMode::Write));
    assert!(!grants[1].2.contains(&PodMethod::Delete));
    assert_eq!(grants.len(), 2, "anything else is outside the grant");
    assert_eq!(
        valid.manifest().max_body_bytes,
        65_536,
        "the oversize case sends 65537"
    );
}

#[test]
fn e3b_5_each_manifest_still_validates_with_the_built_image_id() {
    let built = ImageId::from_digest([0x4f; 32]);
    for name in ["report.json", "probe.json"] {
        let mut value: serde_json::Value = serde_json::from_str(&manifest(name)).expect("json");
        value["image_id"] = serde_json::json!(built.as_str());
        let valid = ValidManifest::from_value(&value, &JobCeilings::DEFAULT).expect(name);
        assert_eq!(valid.manifest().image_id, built);
    }
}
