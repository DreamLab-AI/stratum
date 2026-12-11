//! E3b.7, E3b.24 and the Step 3b-2 commands for the client: `stratum app`
//! against a stand-in gate whose stub pod stores ACLs and whose scripted
//! controller serves the tenant routes, and `stratum application` and
//! `stratum installations` against the fake loopback node.

mod gate_support;
mod support;

use std::collections::{BTreeMap, BTreeSet};

use gate_support::{GateRequest, StandInGate, ORIGIN};
use oxttl::TurtleParser;
use serde_json::{json, Value as Json};
use stratum_node_cli::{exit, OPERATOR_STATEMENT};
use stratum_node_core::{DidNostr, MemberState};
use support::{key, FakeNode, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX};

const ACL: &str = "http://www.w3.org/ns/auth/acl#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
/// The application the tests approve.
const APP_ID: &str = "0123456789abcdef0123456789abcdef";
/// A second member whose grants must survive.
const FRIEND_HEX: &str = "f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9";

/// The tenant: the fixture's key.
fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

fn pk() -> String {
    tenant().to_hex()
}

/// The report application's manifest, with `containers` as given.
fn manifest(containers: &Json) -> Json {
    json!({
        "name": "report",
        "version": "1.2.3",
        "image_id": format!("sha256:{}", "ab".repeat(32)),
        "profile": "job",
        "containers": containers,
        "workspace": "read",
        "max_body_bytes": 1_048_576,
    })
}

/// `reports-input/` read-only and `reports/` read-write.
fn report_manifest() -> Json {
    manifest(&json!([
        {"path": "reports-input/", "modes": ["Read"], "operations": ["GET", "HEAD"]},
        {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]},
    ]))
}

/// The root ACL: the owner, plus `extra` statements.
fn root_acl(extra: &str) -> String {
    let pk = pk();
    format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n@prefix foaf: <http://xmlns.com/foaf/0.1/>.\n\
         <#owner> a acl:Authorization; acl:agent <did:nostr:{pk}>; acl:accessTo </pods/{pk}/>; \
         acl:default </pods/{pk}/>; acl:mode acl:Read, acl:Write, acl:Control.\n{extra}"
    )
}

/// A friend's `acl:default` grant on the pod root: read on everything.
fn friend_default() -> String {
    format!(
        "<#friend> a acl:Authorization; acl:agent <did:nostr:{FRIEND_HEX}>; acl:default </pods/{}/>; acl:mode acl:Read.\n",
        pk()
    )
}

/// A gate with the tenant active, the given root ACL and the application
/// approved.
fn setup(root: &str, manifest: &Json) -> StandInGate {
    let gate = StandInGate::start(key(NODE_SECRET_HEX).public());
    gate.add_member(tenant(), MemberState::Active);
    gate.put(
        &format!("/pods/{}.acl", pk()),
        "text/turtle",
        root.as_bytes(),
    );
    gate.approve(APP_ID, manifest);
    gate
}

/// Runs a tenant command against `gate`.
fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

/// Installs the application with `--yes` and returns the installation ID.
fn install(fx: &Fixture, gate: &StandInGate) -> String {
    let out = run(fx, gate, &["--json", "app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    out.json()["installation"]
        .as_str()
        .expect("installation")
        .to_owned()
}

/// The ACL path of a container in the tenant's pod.
fn acl_path(container: &str) -> String {
    format!("/pods/{}/{}.acl", pk(), container.trim_end_matches('/'))
}

/// One authorisation as stored, reduced to what WAC evaluates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Grant {
    agents: BTreeSet<String>,
    classes: BTreeSet<String>,
    access_to: BTreeSet<String>,
    default: BTreeSet<String>,
    modes: BTreeSet<String>,
}

/// Parses an ACL stored at `path` into its authorisations, by subject.
fn grants(path: &str, bytes: &[u8]) -> BTreeMap<String, Grant> {
    let mut found: BTreeMap<String, Grant> = BTreeMap::new();
    for triple in TurtleParser::new()
        .with_base_iri(format!("{ORIGIN}{path}"))
        .expect("base")
        .for_slice(bytes)
    {
        let triple = triple.expect("stored ACL is Turtle");
        let entry = found.entry(triple.subject.to_string()).or_default();
        let object = triple.object.to_string();
        let object = object.trim_start_matches('<').trim_end_matches('>');
        let object = object.strip_prefix(ORIGIN).unwrap_or(object).to_owned();
        match triple.predicate.as_str() {
            p if p == format!("{ACL}agent") => entry.agents.insert(object),
            p if p == format!("{ACL}agentClass") => entry.classes.insert(object),
            p if p == format!("{ACL}accessTo") => entry.access_to.insert(object),
            p if p == format!("{ACL}default") => entry.default.insert(object),
            p if p == format!("{ACL}mode") => entry
                .modes
                .insert(object.trim_start_matches(ACL).to_owned()),
            RDF_TYPE => true,
            other => panic!("unexpected predicate {other}"),
        };
    }
    found
}

/// The stored ACL of `container`, parsed.
fn stored_grants(gate: &StandInGate, container: &str) -> BTreeMap<String, Grant> {
    let path = acl_path(container);
    let bytes = gate
        .stored(&path)
        .unwrap_or_else(|| panic!("{path} is stored"));
    grants(&path, &bytes)
}

/// Asserts that no stored authorisation gives `app` Control, directly or as
/// `foaf:Agent`.
fn assert_no_app_control(grants: &BTreeMap<String, Grant>, app: &DidNostr) {
    let app = app.to_string();
    for (subject, grant) in grants {
        let reaches = grant.agents.contains(&app)
            || grant.classes.contains("http://xmlns.com/foaf/0.1/Agent");
        assert!(
            !(reaches && grant.modes.contains("Control")),
            "{subject} gives the application Control: {grant:?}"
        );
    }
}

/// The requests that wrote to the pod (`PUT` or `DELETE` under `/pods/`).
fn pod_writes(requests: &[GateRequest]) -> Vec<String> {
    requests
        .iter()
        .filter(|r| matches!(r.method.as_str(), "PUT" | "DELETE") && r.path().starts_with("/pods/"))
        .map(|r| format!("{} {}", r.method, r.path()))
        .collect()
}

/// The consent requests sent.
fn consents(requests: &[GateRequest]) -> usize {
    requests
        .iter()
        .filter(|r| r.method == "POST" && r.path().ends_with("/consent"))
        .count()
}

#[test]
fn e3b_7_install_previews_writes_reads_back_and_consents() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(&friend_default()), &report_manifest());
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(gate.violations().is_empty(), "{:?}", gate.violations());

    // The preview: owner, application, version, image, statement and diff.
    for needle in [
        format!("owner: {}", tenant()),
        format!("application: {APP_ID} report (version 1.2.3)"),
        format!("image: sha256:{}", "ab".repeat(32)),
        OPERATOR_STATEMENT.to_owned(),
        format!("container /pods/{}/reports/", pk()),
        format!("governed now by /pods/{}.acl", pk()),
        "+ @prefix acl:".to_owned(),
    ] {
        assert!(out.stdout.contains(&needle), "{needle:?} in {}", out.stdout);
    }

    let requests = gate.take();
    let installation = gate
        .with(|st| st.apps.installations.keys().next().cloned())
        .expect("one");
    let app = gate.app_key(&installation);
    // Each container: installation checked, governing ACL reread, written
    // only if absent, read back; then one consent with the offered hash.
    let lines: Vec<String> = requests
        .iter()
        .map(|r| format!("{} {}", r.method, r.path()))
        .collect();
    let inst_path = format!("/api/v1/installations/{installation}");
    for container in ["reports-input/", "reports/"] {
        let acl = acl_path(container);
        let put = lines
            .iter()
            .position(|l| *l == format!("PUT {acl}"))
            .expect("written");
        let before = &lines[..put];
        let check = before
            .iter()
            .rposition(|l| *l == format!("GET {inst_path}"))
            .expect("state checked");
        let reread = before
            .iter()
            .rposition(|l| *l == format!("GET /pods/{}.acl", pk()))
            .expect("governing reread");
        assert!(
            check < reread,
            "the reread is the last read before the write: {lines:#?}"
        );
        assert_eq!(
            requests[put].header("if-none-match"),
            Some("*"),
            "an inherited container is created only if absent"
        );
        assert_eq!(lines[put + 1], format!("GET {acl}"), "read back at once");
    }
    let consent = requests
        .iter()
        .rposition(|r| r.path().ends_with("/consent"))
        .expect("consent sent");
    assert_eq!(
        consent,
        lines
            .iter()
            .rposition(|l| l.starts_with("POST"))
            .expect("posts")
    );
    let consent_body: Json = serde_json::from_slice(&requests[consent].body).expect("json");
    let offered = gate.with(|st| st.apps.installations[&installation].grant.sha256);
    assert_eq!(consent_body["grant_sha256"], json!(offered));
    assert_eq!(consent_body["read_back"], json!(true));
    assert_eq!(gate.installation(&installation)["state"], "active");

    // The written ACLs: owner control, the friend's inherited read
    // materialised, the offered rule, and no Control for the application.
    for (container, modes) in [
        ("reports-input/", BTreeSet::from(["Read".to_owned()])),
        (
            "reports/",
            BTreeSet::from(["Read".to_owned(), "Write".to_owned()]),
        ),
    ] {
        let path = format!("/pods/{}/{container}", pk());
        let grants = stored_grants(&gate, container);
        assert_no_app_control(&grants, &app);
        let owner = grants
            .values()
            .find(|g| g.agents.contains(&tenant().to_string()))
            .expect("owner rule");
        assert_eq!(owner.access_to, BTreeSet::from([path.clone()]));
        assert_eq!(owner.default, BTreeSet::from([path.clone()]));
        assert!(owner.modes.contains("Control"));
        let friend = grants
            .values()
            .find(|g| g.agents.contains(&format!("did:nostr:{FRIEND_HEX}")))
            .expect("friend kept");
        assert_eq!(friend.modes, BTreeSet::from(["Read".to_owned()]));
        assert_eq!(friend.default, BTreeSet::from([path.clone()]));
        let app_rule = &grants[&format!("<{ORIGIN}{}#app-{}>", acl_path(container), app.to_hex())];
        assert_eq!(app_rule.modes, modes);
        assert_eq!(app_rule.default, BTreeSet::from([path]));
        assert!(app_rule.access_to.is_empty());
        assert_eq!(grants.len(), 3, "{grants:#?}");
    }
}

#[test]
fn e3b_7_install_json_reports_the_preview_and_the_result() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    let out = run(&fx, &gate, &["--json", "app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let value = out.json();
    assert_eq!(value["consented"], true);
    assert_eq!(value["state"], "active");
    assert_eq!(value["version"], "1.2.3");
    assert_eq!(value["statement"], OPERATOR_STATEMENT);
    assert_eq!(value["owner"], json!(tenant()));
    assert_eq!(value["containers"].as_array().map(Vec::len), Some(2));
    let diff = value["containers"][1]["diff"].as_array().expect("diff");
    assert!(
        diff.iter().any(|l| l
            .as_str()
            .is_some_and(|l| l.starts_with("+ ") && l.contains("#app-"))),
        "{diff:?}"
    );
}

#[test]
fn e3b_7_an_access_to_only_ancestor_rule_is_not_copied() {
    let fx = Fixture::new();
    let friend_access_to = format!(
        "<#top> a acl:Authorization; acl:agent <did:nostr:{FRIEND_HEX}>; acl:accessTo </pods/{}/>; acl:mode acl:Read, acl:Write.\n",
        pk()
    );
    let gate = setup(&root_acl(&friend_access_to), &report_manifest());
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    for container in ["reports-input/", "reports/"] {
        let grants = stored_grants(&gate, container);
        assert!(
            !grants
                .values()
                .any(|g| g.agents.contains(&format!("did:nostr:{FRIEND_HEX}"))),
            "{container}: an accessTo-only rule never reached it: {grants:#?}"
        );
    }
}

#[test]
fn e3b_7_an_agent_group_in_the_governing_acl_is_refused_and_nothing_is_written() {
    let fx = Fixture::new();
    let group = format!(
        "<#team> a acl:Authorization; acl:agentGroup </pods/{}/groups#team>; acl:default </pods/{}/>; acl:mode acl:Read.\n",
        pk(),
        pk()
    );
    let gate = setup(&root_acl(&group), &report_manifest());
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::ACL_NOT_EVALUATED),
        "stderr: {}",
        out.stderr
    );
    assert!(out.stderr.contains("agentGroup"), "{}", out.stderr);
    assert!(
        out.stderr.contains(&format!("/pods/{}.acl", pk())),
        "names the ACL: {}",
        out.stderr
    );
    let requests = gate.take();
    assert!(
        pod_writes(&requests).is_empty(),
        "{:?}",
        pod_writes(&requests)
    );
    assert_eq!(consents(&requests), 0);
}

#[test]
fn e3b_7_an_etag_change_between_the_reread_and_the_write_starts_again() {
    let fx = Fixture::new();
    let gate = setup(
        &root_acl(""),
        &manifest(&json!([
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "PUT"]},
        ])),
    );
    let own = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n<#me> a acl:Authorization; acl:agent <did:nostr:{}>; acl:accessTo </pods/{}/reports/>; acl:default </pods/{}/reports/>; acl:mode acl:Read, acl:Write, acl:Control.\n",
        pk(), pk(), pk()
    );
    let path = acl_path("reports/");
    gate.put(&path, "text/turtle", own.as_bytes());
    // Read at the preview (1), at the write's first read (2) and by the
    // reread (3); another writer changes it after the third, so the
    // conditional write must lose and the client start again.
    let changed = format!(
        "{own}<#late> a acl:Authorization; acl:agent <did:nostr:{FRIEND_HEX}>; acl:accessTo </pods/{}/reports/>; acl:mode acl:Read.\n",
        pk()
    );
    gate.swap_after_gets(&path, 3, Some(changed.as_bytes()));
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let requests = gate.take();
    let puts: Vec<&GateRequest> = requests
        .iter()
        .filter(|r| r.method == "PUT" && r.path() == path)
        .collect();
    assert_eq!(puts.len(), 2, "lost once, then written");
    assert!(
        puts.iter().all(|r| r.header("if-match").is_some()),
        "own ACL written with If-Match"
    );
    assert!(
        out.stderr.contains("changed before the write landed"),
        "{}",
        out.stderr
    );
    // The late writer's rule is kept, and so is the grant.
    let grants = stored_grants(&gate, "reports/");
    assert!(
        grants.contains_key(&format!("<{ORIGIN}{path}#late>")),
        "{grants:#?}"
    );
    assert!(grants.contains_key(&format!("<{ORIGIN}{path}#me>")));
    assert_eq!(consents(&requests), 1);
}

#[test]
fn e3b_7_an_inherited_acl_changed_before_the_reread_starts_again() {
    let fx = Fixture::new();
    let gate = setup(
        &root_acl(""),
        &manifest(&json!([
            {"path": "reports/", "modes": ["Read"], "operations": ["GET"]},
        ])),
    );
    let root = format!("/pods/{}.acl", pk());
    // Read at the preview (1) and at the write's first read (2); changed
    // before the reread, which must notice and start again.
    gate.swap_after_gets(&root, 2, Some(root_acl(&friend_default()).as_bytes()));
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("changed while it was being written"),
        "{}",
        out.stderr
    );
    // The new inherited rule was materialised from the changed ACL.
    let grants = stored_grants(&gate, "reports/");
    assert!(
        grants
            .values()
            .any(|g| g.agents.contains(&format!("did:nostr:{FRIEND_HEX}"))),
        "{grants:#?}"
    );
    let requests = gate.take();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.method == "PUT" && r.path().starts_with("/pods/"))
            .count(),
        1
    );
}

#[test]
fn e3b_7_a_read_back_mismatch_sends_no_consent_and_says_which_container() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    let second = acl_path("reports/");
    let other = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n<#x> a acl:Authorization; acl:agent <did:nostr:{FRIEND_HEX}>; acl:accessTo </pods/{}/reports/>; acl:mode acl:Read, acl:Write, acl:Control.\n",
        pk()
    );
    let other_bytes = other.into_bytes();
    gate.with(|st| {
        st.tamper_next_put
            .insert(second.clone(), other_bytes.clone())
    });
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::GRANT_NOT_CONFIRMED),
        "stderr: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains(&format!("/pods/{}/reports/", pk())),
        "{}",
        out.stderr
    );
    assert!(
        out.stderr.contains("read_back_mismatch") || out.stderr.contains("did not read back"),
        "{}",
        out.stderr
    );
    let requests = gate.take();
    assert_eq!(consents(&requests), 0, "no consent after a mismatch");
    // The confirmed earlier ACL is removed, while the mismatched ACL is left
    // in place so rollback can never delete or overwrite a concurrent editor's
    // ACL.
    assert_eq!(gate.stored(&acl_path("reports-input/")), None);
    assert_eq!(gate.stored(&second), Some(other_bytes));
}

#[test]
fn e3b_7_an_installation_no_longer_pending_stops_the_writes() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    // The first check before a write passes; before the second container
    // the installation has been withdrawn by the member's other device.
    gate.with(|st| st.apps.withdraw_after_reads = Some(1));
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::GRANT_NOT_CONFIRMED),
        "stderr: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains("no longer pending_consent"),
        "{}",
        out.stderr
    );
    let requests = gate.take();
    assert_eq!(consents(&requests), 0);
    let writes = pod_writes(&requests);
    assert_eq!(
        writes,
        [
            format!("PUT {}", acl_path("reports-input/")),
            format!("DELETE {}", acl_path("reports-input/")),
        ],
        "the second container is never written, the first is removed"
    );
    assert_eq!(gate.stored(&acl_path("reports-input/")), None);
}

#[test]
fn e3b_7_a_refused_consent_restores_what_was_there() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    let own = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n# kept byte for byte\n<#me> a acl:Authorization; acl:agent <did:nostr:{}>; acl:accessTo </pods/{}/reports/>; acl:default </pods/{}/reports/>; acl:mode acl:Read, acl:Write, acl:Control.\n",
        pk(), pk(), pk()
    );
    gate.put(&acl_path("reports/"), "text/turtle", own.as_bytes());
    gate.with(|st| st.apps.refuse_consent = Some((409, "conflict".to_owned())));
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::GRANT_NOT_CONFIRMED),
        "stderr: {}",
        out.stderr
    );
    assert!(out.stderr.contains("refused consent"), "{}", out.stderr);
    assert_eq!(
        gate.stored(&acl_path("reports-input/")),
        None,
        "created, then deleted"
    );
    assert_eq!(
        gate.stored(&acl_path("reports/")),
        Some(own.into_bytes()),
        "replaced, then restored byte for byte"
    );
}

#[test]
fn e3b_7_an_offer_the_manifest_does_not_render_is_refused() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    gate.with(|st| st.apps.tamper_grant = true);
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, i32::from(exit::REFUSED), "stderr: {}", out.stderr);
    assert!(
        out.stderr.contains("not the one the manifest renders"),
        "{}",
        out.stderr
    );
    assert_eq!(pod_writes(&gate.take()), Vec::<String>::new());
}

#[test]
fn e3b_7_the_application_is_never_given_control() {
    let fx = Fixture::new();
    // Public Control inherited from the pod root would reach the key.
    let public = format!(
        "<#pub> a acl:Authorization; acl:agentClass foaf:Agent; acl:default </pods/{}/>; acl:mode acl:Read, acl:Control.\n",
        pk()
    );
    let gate = setup(&root_acl(&public), &report_manifest());
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, i32::from(exit::REFUSED), "stderr: {}", out.stderr);
    assert!(out.stderr.contains("acl:Control"), "{}", out.stderr);
    assert_eq!(pod_writes(&gate.take()), Vec::<String>::new());

    // The owner's own key offered as the application key.
    let gate = setup(&root_acl(""), &report_manifest());
    gate.with(|st| st.apps.offer_owner_key = true);
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, i32::from(exit::REFUSED), "stderr: {}", out.stderr);
    assert_eq!(pod_writes(&gate.take()), Vec::<String>::new());
}

#[test]
fn e3b_7_declining_writes_nothing_and_the_operation_id_continues_it() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    // Standard input is not a terminal and --yes is absent: not confirmed.
    let declined = run(&fx, &gate, &["app", "install", APP_ID]);
    assert_eq!(
        declined.code,
        i32::from(exit::NOT_CONFIRMED),
        "stderr: {}",
        declined.stderr
    );
    assert!(
        declined.stderr.contains("stays pending_consent"),
        "{}",
        declined.stderr
    );
    assert_eq!(pod_writes(&gate.take()), Vec::<String>::new());
    let operation = declined
        .stderr
        .split("--operation-id ")
        .nth(1)
        .and_then(|rest| rest.split([' ', ':', '\n']).next())
        .expect("operation id printed")
        .to_owned();
    let again = run(
        &fx,
        &gate,
        &[
            "--json",
            "app",
            "install",
            APP_ID,
            "--operation-id",
            &operation,
            "--yes",
        ],
    );
    assert_eq!(again.code, 0, "stderr: {}", again.stderr);
    assert_eq!(
        gate.with(|st| st.apps.installations.len()),
        1,
        "the same installation"
    );
    let id = again.json()["installation"]
        .as_str()
        .expect("id")
        .to_owned();
    assert_eq!(gate.installation(&id)["state"], "active");
}

#[test]
fn e3b_7_nested_granted_containers_take_only_their_own_offer() {
    let fx = Fixture::new();
    let gate = setup(
        &root_acl(""),
        &manifest(&json!([
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "PUT"]},
            {"path": "reports/2026/", "modes": ["Read"], "operations": ["GET"]},
        ])),
    );
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(
        !out.stderr.contains("changed since the preview"),
        "{}",
        out.stderr
    );
    let installation = gate
        .with(|st| st.apps.installations.keys().next().cloned())
        .expect("one");
    let app = gate.app_key(&installation).to_string();
    let inner = stored_grants(&gate, "reports/2026/");
    let app_rules: Vec<&Grant> = inner.values().filter(|g| g.agents.contains(&app)).collect();
    assert_eq!(app_rules.len(), 1, "{inner:#?}");
    assert_eq!(app_rules[0].modes, BTreeSet::from(["Read".to_owned()]));
}

#[test]
fn e3b_7_workspace_and_unavailable_applications_have_their_exit_codes() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    let out = run(
        &fx,
        &gate,
        &["app", "install", APP_ID, "--workspace", "read", "--yes"],
    );
    assert_eq!(
        out.code,
        i32::from(exit::WORKSPACE_UNAVAILABLE),
        "stderr: {}",
        out.stderr
    );
    assert!(out.stderr.contains("hint: "), "{}", out.stderr);
    let run_more = run(
        &fx,
        &gate,
        &["app", "install", APP_ID, "--workspace", "write", "--yes"],
    );
    assert_eq!(
        run_more.code,
        i32::from(exit::USAGE),
        "more than the manifest allows"
    );
    gate.force(
        "POST",
        "/api/v1/installations",
        409,
        r#"{"error":{"code":"application_unavailable","message":"withdrawn"}}"#,
    );
    let refused = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(
        refused.code,
        i32::from(exit::APPLICATION_UNAVAILABLE),
        "stderr: {}",
        refused.stderr
    );
    let bad = run(
        &fx,
        &gate,
        &["app", "install", APP_ID, "--schedule", "60", "--yes"],
    );
    assert_eq!(bad.code, i32::from(exit::USAGE));
}

#[test]
fn e3b_24_withdraw_cleans_every_container_and_keeps_other_rules() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(&friend_default()), &report_manifest());
    let id = install(&fx, &gate);
    let app = gate.app_key(&id);
    let before: BTreeMap<&str, BTreeMap<String, Grant>> = ["reports-input/", "reports/"]
        .into_iter()
        .map(|c| (c, stored_grants(&gate, c)))
        .collect();
    gate.take();
    let out = run(&fx, &gate, &["--json", "app", "withdraw", &id, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let value = out.json();
    assert_eq!(value["withdraw"]["authorisation"], "enforcing");
    assert_eq!(value["cleanup"]["grant"], "cleanup_reported");
    for (container, earlier) in before {
        let after = stored_grants(&gate, container);
        assert!(
            !after.values().any(|g| g.agents.contains(&app.to_string())),
            "{container}: {after:#?}"
        );
        let mut expected = earlier.clone();
        expected.retain(|subject, _| !subject.contains("#app-"));
        assert_eq!(
            after, expected,
            "{container}: every other authorisation kept"
        );
    }
    // One cleanup report per container, each with read_back.
    let cleanups = gate.with(|st| st.apps.cleanups.clone());
    assert_eq!(cleanups.len(), 2);
    assert!(cleanups
        .iter()
        .all(|c| c["read_back"] == true && c["containers"].as_array().map(Vec::len) == Some(1)));
    let edits: Vec<GateRequest> = gate
        .take()
        .into_iter()
        .filter(|r| r.method == "PUT" && r.path().starts_with("/pods/"))
        .collect();
    assert_eq!(edits.len(), 2);
    assert!(
        edits.iter().all(|r| r.header("if-match").is_some()),
        "edits use If-Match"
    );
    assert_eq!(gate.installation(&id)["grant"], "cleanup_reported");
}

#[test]
fn e3b_24_an_interrupted_cleanup_stays_pending_until_cleanup_finishes_it() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(&friend_default()), &report_manifest());
    let id = install(&fx, &gate);
    // The second container's edit commits but its answer is lost: the
    // client stops short of reporting it.
    gate.drop_once("PUT", &acl_path("reports/"));
    let out = run(&fx, &gate, &["app", "withdraw", &id, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::CLEANUP_PENDING),
        "stderr: {}",
        out.stderr
    );
    assert!(
        out.stderr.contains("reports-input/: cleaned"),
        "{}",
        out.stderr
    );
    let pending = gate.installation(&id)["cleanup_pending"].clone();
    assert_eq!(
        pending,
        json!(["reports/"]),
        "the node keeps the pending list"
    );

    // A later command, from a fresh client process, shows it pending.
    let listed = run(&fx, &gate, &["app", "list"]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    assert!(
        listed.stdout.contains("ACL cleanup pending: reports/"),
        "{}",
        listed.stdout
    );
    assert!(
        listed
            .stderr
            .contains(&format!("run `stratum app cleanup {id}`")),
        "{}",
        listed.stderr
    );

    let cleaned = run(&fx, &gate, &["app", "cleanup", &id, "--yes"]);
    assert_eq!(cleaned.code, 0, "stderr: {}", cleaned.stderr);
    assert_eq!(gate.installation(&id)["grant"], "cleanup_reported");
    assert!(
        !cleaned.stderr.contains("cleanup is pending"),
        "{}",
        cleaned.stderr
    );
    let after = stored_grants(&gate, "reports/");
    assert!(after
        .values()
        .any(|g| g.agents.contains(&format!("did:nostr:{FRIEND_HEX}"))));
    assert!(!after.keys().any(|s| s.contains("#app-")));
}

#[test]
fn e3b_24_cleanup_is_refused_while_suspended_and_resumes_after() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    let id = install(&fx, &gate);
    gate.drop_once("PUT", &acl_path("reports-input/"));
    gate.drop_once("PUT", &acl_path("reports/"));
    let withdrawn = run(&fx, &gate, &["app", "withdraw", &id, "--yes"]);
    assert_eq!(
        withdrawn.code,
        i32::from(exit::CLEANUP_PENDING),
        "{}",
        withdrawn.stderr
    );

    gate.add_member(tenant(), MemberState::Suspended);
    let refused = run(&fx, &gate, &["app", "cleanup", &id, "--yes"]);
    assert_eq!(
        refused.code,
        i32::from(exit::SUSPENDED),
        "stderr: {}",
        refused.stderr
    );
    assert!(
        !refused.stderr.contains("cleanup is pending"),
        "not shown while suspended: {}",
        refused.stderr
    );

    gate.add_member(tenant(), MemberState::Active);
    let resumed = run(&fx, &gate, &["app", "cleanup", &id, "--yes"]);
    assert_eq!(resumed.code, 0, "stderr: {}", resumed.stderr);
    assert_eq!(gate.installation(&id)["grant"], "cleanup_reported");
}

#[test]
fn e3b_24_every_app_command_shows_a_pending_cleanup() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    let id = install(&fx, &gate);
    let other = install(&fx, &gate);
    gate.drop_once("PUT", &acl_path("reports/"));
    let withdrawn = run(&fx, &gate, &["app", "withdraw", &id, "--yes"]);
    assert_eq!(
        withdrawn.code,
        i32::from(exit::CLEANUP_PENDING),
        "{}",
        withdrawn.stderr
    );
    let notice =
        format!("installation {id} was withdrawn and its ACL cleanup is pending for reports/");
    let commands: Vec<Vec<&str>> = vec![
        vec!["app", "catalogue"],
        vec!["app", "install", APP_ID],
        vec!["app", "list"],
        vec!["app", "show", &other],
        vec!["app", "jobs", &other],
        vec!["app", "run", &other, "--period", "3", "--yes"],
        vec!["app", "resume", &other, "--yes"],
        vec!["app", "withdraw", &other],
        vec!["app", "cleanup", &other],
    ];
    for args in commands {
        let shown = run(&fx, &gate, &args);
        assert!(shown.stderr.contains(&notice), "{args:?}: {}", shown.stderr);
    }
}

#[test]
fn e3b_24_an_acl_the_client_cannot_evaluate_is_not_cleaned() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    let id = install(&fx, &gate);
    let path = acl_path("reports/");
    let mut bytes = gate.stored(&path).expect("written");
    bytes.extend_from_slice(
        format!(
            "<#g> a acl:Authorization; acl:agentGroup </pods/{}/g#x>; acl:mode acl:Read.\n",
            pk()
        )
        .as_bytes(),
    );
    gate.put(&path, "text/turtle", &bytes);
    let out = run(&fx, &gate, &["app", "withdraw", &id, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::ACL_NOT_EVALUATED),
        "stderr: {}",
        out.stderr
    );
    assert_eq!(gate.stored(&path), Some(bytes), "left as it was");
    assert_eq!(
        gate.installation(&id)["cleanup_pending"],
        json!(["reports/"])
    );
}

#[test]
fn app_reads_runs_and_resume() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    let id = install(&fx, &gate);
    let catalogue = run(&fx, &gate, &["app", "catalogue"]);
    assert_eq!(catalogue.code, 0, "{}", catalogue.stderr);
    assert!(
        catalogue
            .stdout
            .contains(&format!("{APP_ID}  report 1.2.3")),
        "{}",
        catalogue.stdout
    );
    assert!(
        catalogue
            .stdout
            .contains("reports/  Read, Write  (GET, HEAD, PUT)"),
        "{}",
        catalogue.stdout
    );
    let ran = run(
        &fx,
        &gate,
        &["--json", "app", "run", &id, "--period", "7", "--yes"],
    );
    assert_eq!(ran.code, 0, "{}", ran.stderr);
    assert_eq!(ran.json()["state"], "pending");
    let jobs = run(&fx, &gate, &["app", "jobs", &id]);
    assert!(jobs.stdout.contains("period 7  pending"), "{}", jobs.stdout);
    let shown = run(&fx, &gate, &["app", "show", &id]);
    assert!(shown.stdout.contains("state: active"), "{}", shown.stdout);
    assert!(
        shown.stdout.contains("grant: consented"),
        "{}",
        shown.stdout
    );
    let resumed = run(&fx, &gate, &["--json", "app", "resume", &id, "--yes"]);
    assert_eq!(resumed.code, 0, "{}", resumed.stderr);
    assert_eq!(resumed.json()["keys"], "enabled");
    // Every POST body is node-core's shape: an operation ID, no `node`.
    for request in gate.take().iter().filter(|r| r.method == "POST") {
        let body: Json = serde_json::from_slice(&request.body).expect("json");
        assert!(body["operation_id"].is_string(), "{body}");
        assert!(body.get("node").is_none(), "{body}");
    }
    let unasked = run(&fx, &gate, &["app", "run", &id, "--period", "8"]);
    assert_eq!(unasked.code, i32::from(exit::NOT_CONFIRMED));
}

/// The `POST` requests among `requests`, as (path, body text).
fn posted(requests: &[support::Recorded]) -> Vec<(String, String)> {
    requests
        .iter()
        .filter(|r| r.method == "POST")
        .map(|r| {
            (
                r.path.clone(),
                String::from_utf8(r.body.clone()).expect("utf8"),
            )
        })
        .collect()
}

/// The application commands against the fake node, whose answers the test
/// forces route by route: what matters here is what the client signs and
/// sends, and how it reads each answer. Every body is addressed to the
/// node `/readyz` names, as `member suspend` and the other administrator
/// commands are, so a captured request is of no use against another node
/// with the same administrator.
#[test]
fn application_add_and_list_address_the_node_and_send_the_manifest_as_given() {
    const APPLICATIONS: &str = "/api/v1/applications";
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let node_did = node.did();
    let image = report_manifest()["image_id"].clone();
    let file = fx.path("manifest.json");
    std::fs::write(&file, report_manifest().to_string()).expect("write manifest");
    let file = file.to_str().expect("utf8");
    node.force(
        APPLICATIONS,
        200,
        &json!({"application": APP_ID, "state": "approved", "image_id": image}).to_string(),
    );
    let added = fx.run(
        &node.url(),
        &[
            "--json",
            "application",
            "add",
            file,
            "--yes",
            "--operation-id",
            "add-1",
        ],
    );
    assert_eq!(added.code, 0, "stderr: {}", added.stderr);
    assert_eq!(added.json()["result"]["application"], APP_ID);
    let requests = node.take();
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("GET", "/readyz"),
        "the node is read first, to address the body to it"
    );
    let sent = posted(&requests);
    assert_eq!(sent.len(), 1, "one request");
    assert_eq!(sent[0].0, APPLICATIONS);
    assert_eq!(
        serde_json::from_str::<Json>(&sent[0].1).expect("a JSON body"),
        json!({"node": node_did, "operation_id": "add-1", "manifest": report_manifest()}),
        "exactly core's ApproveApplicationRequest, the manifest sent as given"
    );
    assert!(
        sent[0]
            .1
            .starts_with(&format!(r#"{{"node":"{node_did}","operation_id":"add-1","#)),
        "node, then the operation: {}",
        sent[0].1
    );

    // The list is the node's own route again.
    node.with(|st| {
        st.overrides.remove(APPLICATIONS);
        st.applications.push(json!({
            "application": APP_ID,
            "state": "approved",
            "manifest": report_manifest(),
            "image_id": image,
            "approved_at": 1,
            "installations": 0,
        }));
    });
    let listed = fx.run(&node.url(), &["application", "list"]);
    assert!(
        listed
            .stdout
            .contains(&format!("{APP_ID}  approved  report 1.2.3")),
        "{}",
        listed.stdout
    );
}

/// The three transitions: each body is core's `ApplicationActionRequest`,
/// addressed to the node; an answer in another state is refused; nothing
/// is sent without confirmation.
#[test]
fn application_commands_move_an_application_between_states() {
    const APPLICATIONS: &str = "/api/v1/applications";
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let node_did = node.did();
    for (action, state) in [
        ("withdraw", "withdrawn"),
        ("approve", "approved"),
        ("disable", "disabled"),
    ] {
        let path = format!("{APPLICATIONS}/{APP_ID}/{action}");
        node.force(&path, 200, &json!({"state": state}).to_string());
        let operation = format!("{action}-1");
        let moved = fx.run(
            &node.url(),
            &[
                "--json",
                "application",
                action,
                APP_ID,
                "--yes",
                "--operation-id",
                &operation,
            ],
        );
        assert_eq!(moved.code, 0, "{action}: {}", moved.stderr);
        assert_eq!(moved.json()["state"], state);
        let sent = posted(&node.take());
        assert_eq!(sent.len(), 1, "{action}: one request");
        assert_eq!(sent[0].0, path);
        assert_eq!(
            sent[0].1,
            format!(r#"{{"node":"{node_did}","operation_id":"{operation}"}}"#),
            "{action}: exactly core's ApplicationActionRequest"
        );
    }
    // An answer that is not the state asked for is refused.
    let approve = format!("{APPLICATIONS}/{APP_ID}/approve");
    node.force(&approve, 200, r#"{"state":"disabled"}"#);
    let lied = fx.run(&node.url(), &["application", "approve", APP_ID, "--yes"]);
    assert_ne!(lied.code, 0, "another state than the one asked for");
    node.force(
        &approve,
        409,
        r#"{"error":{"code":"conflict","message":"application is disabled"}}"#,
    );
    let again = fx.run(&node.url(), &["application", "approve", APP_ID, "--yes"]);
    assert_eq!(
        again.code,
        i32::from(exit::CONFLICT),
        "disabled is terminal"
    );
    node.take();
    let unasked = fx.run(&node.url(), &["application", "disable", APP_ID]);
    assert_eq!(unasked.code, i32::from(exit::NOT_CONFIRMED));
    assert!(
        posted(&node.take()).is_empty(),
        "nothing is sent without confirmation"
    );
}

/// What the node refuses an approval for, and what the client refuses to
/// send.
#[test]
fn application_add_maps_each_refusal_to_its_exit_code() {
    const APPLICATIONS: &str = "/api/v1/applications";
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let file = fx.path("manifest.json");
    std::fs::write(&file, report_manifest().to_string()).expect("write manifest");
    let file = file.to_str().expect("utf8");
    for code in ["image_absent", "image_has_volumes"] {
        node.force(
            APPLICATIONS,
            409,
            &json!({"error": {"code": code, "message": "refused by the runner check"}}).to_string(),
        );
        let refused = fx.run(
            &node.url(),
            &["--json", "application", "add", file, "--yes"],
        );
        assert_eq!(
            refused.code,
            i32::from(exit::IMAGE_REFUSED),
            "{code}: {}",
            refused.stderr
        );
        let value: Json =
            serde_json::from_str(refused.stderr.trim().lines().last().unwrap_or("")).expect("json");
        assert!(value["error"]["hint"].is_string(), "{code} has a hint");
    }
    node.force(
        APPLICATIONS,
        400,
        r#"{"error":{"code":"invalid","message":"the manifest breaks a rule","field":"containers[0].modes"}}"#,
    );
    let invalid = fx.run(&node.url(), &["application", "add", file, "--yes"]);
    assert_eq!(invalid.code, i32::from(exit::INVALID), "{}", invalid.stderr);
    assert!(
        invalid.stderr.contains("field: containers[0].modes"),
        "{}",
        invalid.stderr
    );
    std::fs::write(fx.path("bad.json"), r#"{"name":"x"}"#).expect("write");
    let bad = fx.run(
        &node.url(),
        &[
            "application",
            "add",
            fx.path("bad.json").to_str().expect("utf8"),
            "--yes",
        ],
    );
    assert_eq!(bad.code, i32::from(exit::FAILURE), "{}", bad.stderr);
}

#[test]
fn installations_lists_every_installation_for_the_administrator() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    node.with(|st| {
        st.installations.push(json!({
            "installation": "00000000000000000000000000000001",
            "application": APP_ID,
            "owner": tenant(),
            "state": "withdrawn",
            "generation": 1,
            "schedule_secs": 0,
            "workspace": "none",
            "app_did": null,
            "created_at": 1,
            "activated_at": null,
            "withdrawn_at": 2,
            "key_reasons": ["withdrawal"],
            "grant": "withdrawn",
            "cleanup_pending": ["reports/"],
            "enforcement": null,
            "jobs": {"pending": 0, "running": 0, "succeeded": 2, "failed": 0, "cancelled": 1, "conflict": 0, "skipped": 0},
        }));
    });
    let listed = fx.run(&node.url(), &["installations"]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    assert!(
        listed.stdout.contains("withdrawn  application"),
        "{}",
        listed.stdout
    );
    assert!(
        listed.stdout.contains("key disabled: withdrawal"),
        "{}",
        listed.stdout
    );
    assert!(
        listed.stdout.contains(&format!("owner {}", tenant())),
        "{}",
        listed.stdout
    );
}

#[test]
fn the_help_lists_the_new_exit_codes() {
    let fx = Fixture::new();
    let help = fx.run("http://127.0.0.1:9", &["--help"]);
    for code in [
        "39  workspace_unavailable",
        "40  application_unavailable",
        "41  image_absent",
        "42  app install",
        "43  app withdraw",
        "44  an ACL",
        "45  runner_unavailable",
        "46  signer_unavailable",
    ] {
        assert!(help.stdout.contains(code), "{code}: {}", help.stdout);
    }
}

#[test]
fn e3b_7_only_an_absent_acl_moves_the_walk_up_a_level() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(&friend_default()), &report_manifest());
    // The container's own ACL cannot be read: that is an unknown, never a
    // miss, so the root ACL must not be taken as governing it.
    gate.force(
        "GET",
        &acl_path("reports/"),
        403,
        r#"{"error":{"code":"forbidden","message":"refused"}}"#,
    );
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::FORBIDDEN),
        "stderr: {}",
        out.stderr
    );
    let requests = gate.take();
    assert_eq!(pod_writes(&requests), Vec::<String>::new());
    assert_eq!(consents(&requests), 0);
}

#[test]
fn e3b_7_a_consent_with_an_unknown_outcome_leaves_the_acls() {
    let fx = Fixture::new();
    let gate = setup(&root_acl(""), &report_manifest());
    // The node may have committed the consent before the gate gave up
    // waiting: that is not a refusal, and the grant must stay.
    gate.force(
        "POST",
        &format!("/api/v1/installations/{:032x}/consent", 1),
        504,
        r#"{"error":{"code":"gateway_timeout","message":"the controller did not answer in time"}}"#,
    );
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(
        out.code,
        i32::from(exit::GATEWAY_TIMEOUT),
        "stderr: {}",
        out.stderr
    );
    assert!(out.stderr.contains("outcome is unknown"), "{}", out.stderr);
    assert!(gate.stored(&acl_path("reports-input/")).is_some());
    assert!(gate.stored(&acl_path("reports/")).is_some());
    let requests = gate.take();
    assert!(
        !requests.iter().any(|r| r.method == "DELETE"),
        "nothing removed"
    );
}

/// A manifest that declares one external destination.
fn egress_manifest() -> Json {
    let mut manifest = report_manifest();
    manifest["egress"] = json!({"external": [{"host": "api.example.org", "port": 443}]});
    manifest
}

/// SJ84, SJ110: `application add --approve-egress external` sends the
/// approval in the signed body and says what it approves; without the
/// flag the body is the one it always was.
#[test]
fn sj110_application_add_sends_the_egress_approval_only_when_asked() {
    const APPLICATIONS: &str = "/api/v1/applications";
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let image = report_manifest()["image_id"].clone();
    let file = fx.path("manifest.json");
    std::fs::write(&file, egress_manifest().to_string()).expect("write manifest");
    let file = file.to_str().expect("utf8");
    node.force(
        APPLICATIONS,
        200,
        &json!({"application": APP_ID, "state": "approved", "image_id": image}).to_string(),
    );
    let plain = fx.run(
        &node.url(),
        &[
            "application",
            "add",
            file,
            "--yes",
            "--operation-id",
            "add-1",
        ],
    );
    assert_eq!(plain.code, 0, "stderr: {}", plain.stderr);
    assert!(
        plain.stdout.contains("api.example.org:443") && plain.stdout.contains("not approved"),
        "{}",
        plain.stdout
    );
    let sent = posted(&node.take());
    let body: Json = serde_json::from_str(&sent[0].1).expect("JSON");
    assert!(body.get("egress_approval").is_none(), "{body}");

    let approved = fx.run(
        &node.url(),
        &[
            "application",
            "add",
            file,
            "--approve-egress",
            "external",
            "--yes",
            "--operation-id",
            "add-2",
        ],
    );
    assert_eq!(approved.code, 0, "stderr: {}", approved.stderr);
    assert!(
        approved
            .stdout
            .contains("you are approving what is marked above"),
        "{}",
        approved.stdout
    );
    let sent = posted(&node.take());
    let body: Json = serde_json::from_str(&sent[0].1).expect("JSON");
    assert_eq!(body["egress_approval"], json!({"external": true}));

    // A manifest that declares no list cannot be approved for one.
    let bare = fx.path("bare.json");
    std::fs::write(&bare, report_manifest().to_string()).expect("write manifest");
    let refused = fx.run(
        &node.url(),
        &[
            "application",
            "add",
            bare.to_str().expect("utf8"),
            "--approve-egress",
            "external",
            "--yes",
        ],
    );
    assert_eq!(refused.code, 64, "stderr: {}", refused.stderr);
    assert!(posted(&node.take()).is_empty(), "nothing was sent");
}

/// SJ84, SJ110: `application egress` sends the approval addressed to the
/// node, and refuses an answer that is not the approval asked for.
#[test]
fn sj110_application_egress_sends_the_approval_and_checks_the_answer() {
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let node_did = node.did();
    let path = format!("/api/v1/applications/{APP_ID}/egress");
    node.force(
        &path,
        200,
        &json!({"egress_approval": {"external": true}}).to_string(),
    );
    let on = fx.run(
        &node.url(),
        &[
            "--json",
            "application",
            "egress",
            APP_ID,
            "--external",
            "on",
            "--yes",
            "--operation-id",
            "egress-1",
        ],
    );
    assert_eq!(on.code, 0, "stderr: {}", on.stderr);
    let sent = posted(&node.take());
    assert_eq!(sent[0].0, path);
    assert_eq!(
        serde_json::from_str::<Json>(&sent[0].1).expect("JSON"),
        json!({"node": node_did, "operation_id": "egress-1", "external": true})
    );

    // The node answers "on" to a request for "off": refused.
    let off = fx.run(
        &node.url(),
        &[
            "application",
            "egress",
            APP_ID,
            "--external",
            "off",
            "--yes",
        ],
    );
    assert_eq!(off.code, i32::from(exit::REFUSED), "stderr: {}", off.stderr);
}

/// SJ156: `application add --approve-egress lan` and `actuation`, and
/// `application egress --lan on --actuation on`, send each class in the
/// signed body, say what they approve, refuse a class the manifest does not
/// declare before sending anything, and the answer must be the approval
/// asked for.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one administrator walked through add, the refusals, egress and a mismatched answer"
)]
fn sj156_the_administrators_commands_carry_the_lan_class_and_the_actuation() {
    const APPLICATIONS: &str = "/api/v1/applications";
    let fx = Fixture::new();
    let node = FakeNode::start_bound();
    let image = report_manifest()["image_id"].clone();
    let mut declared = report_manifest();
    declared["egress"] = json!({
        "external": [{"host": "api.example.org", "port": 443}],
        "lan": [{"host": "192.168.10.7", "port": 8080}],
        "actuates": true
    });
    declared["schedule"] = json!({"missed": "skip"});
    let file = fx.path("manifest.json");
    std::fs::write(&file, declared.to_string()).expect("write manifest");
    let file = file.to_str().expect("utf8");
    node.force(
        APPLICATIONS,
        200,
        &json!({"application": APP_ID, "state": "approved", "image_id": image}).to_string(),
    );
    let added = fx.run(
        &node.url(),
        &[
            "application",
            "add",
            file,
            "--approve-egress",
            "lan",
            "--approve-egress",
            "actuation",
            "--yes",
            "--operation-id",
            "add-3",
        ],
    );
    assert_eq!(added.code, 0, "stderr: {}", added.stderr);
    for needle in [
        "egress it declares (LAN):",
        "192.168.10.7:8080",
        "it says it ACTS on something outside the node",
        "you are approving what is marked above",
    ] {
        assert!(added.stdout.contains(needle), "{needle}:\n{}", added.stdout);
    }
    let sent = posted(&node.take());
    let body: Json = serde_json::from_str(&sent[0].1).expect("JSON");
    assert_eq!(
        body["egress_approval"],
        json!({"external": false, "lan": true, "actuation": true})
    );

    // A class the manifest does not declare cannot be approved.
    let bare = fx.path("bare.json");
    std::fs::write(&bare, egress_manifest().to_string()).expect("write manifest");
    for class in ["lan", "actuation"] {
        let refused = fx.run(
            &node.url(),
            &[
                "application",
                "add",
                bare.to_str().expect("utf8"),
                "--approve-egress",
                class,
                "--yes",
            ],
        );
        assert_eq!(refused.code, 64, "{class}: {}", refused.stderr);
        assert!(posted(&node.take()).is_empty(), "{class}: nothing was sent");
    }

    // `application egress` states every class it sets; the answer must match.
    let path = format!("/api/v1/applications/{APP_ID}/egress");
    let node_did = node.did();
    node.force(
        &path,
        200,
        &json!({"egress_approval": {"external": true, "lan": true, "actuation": true}}).to_string(),
    );
    let on = fx.run(
        &node.url(),
        &[
            "--json",
            "application",
            "egress",
            APP_ID,
            "--external",
            "on",
            "--lan",
            "on",
            "--actuation",
            "on",
            "--yes",
            "--operation-id",
            "egress-3",
        ],
    );
    assert_eq!(on.code, 0, "stderr: {}", on.stderr);
    let sent = posted(&node.take());
    assert_eq!(
        serde_json::from_str::<Json>(&sent[0].1).expect("JSON"),
        json!({"node": node_did, "operation_id": "egress-3", "external": true, "lan": true, "actuation": true})
    );
    // The answer leaves the LAN class off though it was asked for: refused.
    node.force(
        &path,
        200,
        &json!({"egress_approval": {"external": true, "actuation": true}}).to_string(),
    );
    let mismatch = fx.run(
        &node.url(),
        &[
            "application",
            "egress",
            APP_ID,
            "--external",
            "on",
            "--lan",
            "on",
            "--actuation",
            "on",
            "--yes",
        ],
    );
    assert_eq!(
        mismatch.code,
        i32::from(exit::REFUSED),
        "{}",
        mismatch.stderr
    );
}
