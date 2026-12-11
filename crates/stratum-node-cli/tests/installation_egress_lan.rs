//! Step 4f, slice 4, the client's half: SJ154 (the LAN class and the
//! actuation declaration are printed and hashed by the client), SJ155 (the
//! second consent) and SJ156 (the administrator's two commands), against the
//! stand-in gate.

#![allow(
    clippy::fn_params_excessive_bools,
    reason = "test helpers that name the classes of one application"
)]

mod gate_support;
mod support;

use gate_support::{StandInGate, Tamper};
use serde_json::{json, Value as Json};
use stratum_node_cli::exit;
use stratum_node_core::{
    ApplicationId, DidNostr, EgressDestination, EgressTerms, InstallationId, LanDestination,
    MemberState,
};
use support::{key, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX};

const APP_ID: &str = "0123456789abcdef0123456789abcdef";

fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

fn node() -> DidNostr {
    key(NODE_SECRET_HEX).public()
}

/// An application with an external list, a LAN list (a name and a literal)
/// and, when `actuates`, the declaration that it acts and the policy that
/// goes with it.
fn manifest(actuates: bool) -> Json {
    let mut manifest = json!({
        "name": "heating",
        "version": "1.2.3",
        "image_id": format!("sha256:{}", "ab".repeat(32)),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]},
        ],
        "workspace": "none",
        "max_body_bytes": 1_048_576,
        "secrets": [{"name": "api_token", "required": true}],
        "egress": {
            "external": [{"host": "api.example.org", "port": 443}],
            "lan": [
                {"host": "192.168.10.7", "port": 8080},
                {"host": "nas.home.example", "port": 445}
            ],
            "actuates": actuates
        }
    });
    if actuates {
        manifest["schedule"] = json!({"missed": "skip"});
    }
    manifest
}

/// What the administrator approved, per class.
#[derive(Clone, Copy)]
struct Approved {
    external: bool,
    lan: bool,
    actuation: bool,
}

const EVERYTHING: Approved = Approved {
    external: true,
    lan: true,
    actuation: true,
};

fn gate_with(manifest: &Json, approved: Approved) -> StandInGate {
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let pk = tenant().to_hex();
    let root = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n\
         <#owner> a acl:Authorization; acl:agent <did:nostr:{pk}>; acl:accessTo </pods/{pk}/>; \
         acl:default </pods/{pk}/>; acl:mode acl:Read, acl:Write, acl:Control.\n"
    );
    gate.put(&format!("/pods/{pk}.acl"), "text/turtle", root.as_bytes());
    gate.approve(APP_ID, manifest);
    gate.with(|st| {
        st.apps.egress.approved = approved.external;
        st.apps.egress.lan = approved.lan;
        st.apps.egress.actuation = approved.actuation;
    });
    gate
}

fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

fn lan(host: &str, port: u16) -> LanDestination {
    LanDestination::new(host, port).expect("destination")
}

fn terms(installation: &str, external: bool, lan_on: bool, actuates: bool) -> EgressTerms {
    let base = EgressTerms::new(
        installation.parse::<InstallationId>().expect("id"),
        APP_ID.parse::<ApplicationId>().expect("id"),
        if external {
            vec![EgressDestination::new("api.example.org", 443).expect("name")]
        } else {
            Vec::new()
        },
        vec!["api_token".to_owned()],
    );
    let base = if lan_on {
        base.with_lan(vec![
            lan("192.168.10.7", 8080),
            lan("nas.home.example", 445),
        ])
    } else {
        base
    };
    if actuates {
        base.with_actuation()
    } else {
        base
    }
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn only_installation(gate: &StandInGate) -> String {
    gate.with(|st| st.apps.installations.keys().next().cloned().expect("one"))
}

/// SJ154: the client prints the LAN destinations and says that the
/// application acts, sends its own hash of terms that cover both, and the
/// consent carries nothing else.
#[test]
fn sj154_the_client_prints_the_lan_class_and_the_actuation_and_hashes_them() {
    let gate = gate_with(&manifest(true), EVERYTHING);
    let out = run(&Fixture::new(), &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let shown = flat(&format!("{} {}", out.stdout, out.stderr));
    let id = only_installation(&gate);
    let expected = terms(&id, true, true, true);
    for needle in [
        "api.example.org:443",
        "on your local network (LAN):",
        "192.168.10.7:8080",
        "nas.home.example:445",
        "this application says it ACTS on something outside the node",
        &expected.sha256().to_string(),
        &flat(stratum_node_core::EGRESS_STATEMENT),
    ] {
        assert!(shown.contains(needle), "{needle} is printed:\n{shown}");
    }
    let sent = gate.with(|st| st.apps.consents.clone());
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["egress_terms_sha256"], json!(expected.sha256()));
    let members: Vec<&String> = sent[0].as_object().expect("object").keys().collect();
    assert_eq!(
        members,
        [
            "egress_terms_sha256",
            "grant_sha256",
            "operation_id",
            "read_back"
        ],
        "the hash and nothing else about egress"
    );
    // The hash is of terms with the LAN class, so terms without it are not it.
    assert_ne!(expected.sha256(), terms(&id, true, false, true).sha256());
    assert_ne!(expected.sha256(), terms(&id, true, true, false).sha256());

    // Without the actuation approval, an application that acts is offered
    // nothing, and the consent says nothing of egress.
    let gate = gate_with(
        &manifest(true),
        Approved {
            actuation: false,
            ..EVERYTHING
        },
    );
    let out = run(
        &Fixture::new(),
        &gate,
        &["--json", "app", "install", APP_ID, "--yes"],
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert!(out.json()["egress"].is_null());
    assert!(gate.with(|st| st.apps.consents.clone())[0]
        .get("egress_terms_sha256")
        .is_none());
}

/// SJ154: a node that offers a LAN destination, or the declaration that the
/// application acts, which the manifest the client holds does not make, is
/// refused with exit 67 before anything is consented.
#[test]
fn sj154_terms_that_go_beyond_the_manifest_are_refused() {
    for tamper in [Tamper::ExtraLan, Tamper::ExtraActuation] {
        let gate = gate_with(&manifest(false), EVERYTHING);
        gate.with(|st| st.apps.egress.tamper = tamper);
        let out = run(&Fixture::new(), &gate, &["app", "install", APP_ID, "--yes"]);
        assert_eq!(
            out.code,
            i32::from(exit::TERMS_CHANGED),
            "{tamper:?}: {}",
            out.stderr
        );
        assert!(gate.with(|st| st.apps.consents.is_empty()), "{tamper:?}");
    }
}

/// SJ155: `app egress` says when the node offers more than was consented to
/// and nothing of it is in force; `app egress-consent` shows the terms,
/// recomputes their hash, asks, and sends only its own hash; afterwards the
/// view says nothing is waiting.
#[test]
fn sj155_the_second_consent_shows_the_terms_and_sends_the_clients_own_hash() {
    // Installed when only the external class was approved.
    let gate = gate_with(
        &manifest(false),
        Approved {
            lan: false,
            actuation: false,
            ..EVERYTHING
        },
    );
    let fx = Fixture::new();
    let out = run(&fx, &gate, &["app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let id = only_installation(&gate);

    // Nothing more is offered: nothing to consent to, nothing sent.
    let none = run(
        &fx,
        &gate,
        &["--json", "app", "egress-consent", &id, "--yes"],
    );
    assert_eq!(none.code, 0, "{}", none.stderr);
    assert_eq!(none.json()["reconsent"], false);
    assert!(gate.with(|st| st.apps.installations[&id].reconsents.is_empty()));

    // The administrator approves the LAN class.
    gate.with(|st| st.apps.egress.lan = true);
    let shown = run(&fx, &gate, &["app", "egress", &id]);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    let said = flat(&shown.stdout);
    assert!(
        said.contains("the node now offers more than you consented to"),
        "{said}"
    );
    assert!(said.contains("offered now (LAN): 192.168.10.7:8080, nas.home.example:445"));

    // Declined at the question: nothing is sent.
    let declined = run(&fx, &gate, &["app", "egress-consent", &id]);
    assert_eq!(
        declined.code,
        i32::from(exit::NOT_CONFIRMED),
        "{}",
        declined.stderr
    );
    assert!(gate.with(|st| st.apps.installations[&id].reconsents.is_empty()));

    let done = run(&fx, &gate, &["app", "egress-consent", &id, "--yes"]);
    assert_eq!(done.code, 0, "{}", done.stderr);
    let printed = flat(&format!("{} {}", done.stdout, done.stderr));
    let expected = terms(&id, true, true, false);
    for needle in [
        "on your local network (LAN):",
        "192.168.10.7:8080",
        &expected.sha256().to_string(),
    ] {
        assert!(printed.contains(needle), "{needle}:\n{printed}");
    }
    let sent = gate.with(|st| st.apps.installations[&id].reconsents.clone());
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["egress_terms_sha256"], json!(expected.sha256()));
    let members: Vec<&String> = sent[0].as_object().expect("object").keys().collect();
    assert_eq!(
        members,
        ["egress_terms_sha256", "operation_id"],
        "the hash and the operation, and no destination"
    );
    let after = run(&fx, &gate, &["app", "egress", &id]);
    assert!(
        !flat(&after.stdout).contains("the node now offers more"),
        "{}",
        after.stdout
    );
}

/// SJ155: a node whose hash is not the hash of the terms it sent, or that
/// answers `terms_changed`, ends the second consent with exit 67 and writes
/// nothing; a hash is never echoed.
#[test]
fn sj155_a_second_consent_the_client_cannot_verify_is_refused() {
    for spoil in ["tamper", "terms_changed"] {
        let gate = gate_with(
            &manifest(false),
            Approved {
                lan: false,
                actuation: false,
                ..EVERYTHING
            },
        );
        let fx = Fixture::new();
        assert_eq!(
            run(&fx, &gate, &["app", "install", APP_ID, "--yes"]).code,
            0
        );
        let id = only_installation(&gate);
        gate.with(|st| {
            st.apps.egress.lan = true;
            if spoil == "tamper" {
                st.apps.egress.tamper = Tamper::Hash;
            } else {
                st.apps.egress.terms_changed_next = true;
            }
        });
        let out = run(&fx, &gate, &["app", "egress-consent", &id, "--yes"]);
        assert_eq!(
            out.code,
            i32::from(exit::TERMS_CHANGED),
            "{spoil}: {}",
            out.stderr
        );
        let held = gate.with(|st| st.apps.installations[&id].consented.clone());
        let held = held.expect("the first consent");
        assert!(
            held["lan"].is_null() || held["lan"] == json!([]),
            "{spoil}: {held}"
        );
        if spoil == "tamper" {
            assert!(
                gate.with(|st| st.apps.installations[&id].reconsents.is_empty()),
                "refused before anything was sent"
            );
        }
    }
}
