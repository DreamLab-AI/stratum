//! Step 4f, slice 2, SJ67: `stratum app secret list|set|delete` against the
//! stand-in gate, whose scripted controller serves the secret routes with
//! the node-core wire shapes. The node's signer is a post-quantum `age`
//! identity the test holds, so what the client encrypts can be read back.

mod gate_support;
mod support;

use std::io::Read as _;

use base64::Engine as _;
use gate_support::StandInGate;
use serde_json::{json, Value as Json};
use stratum_node_cli::{exit, SECRET_STATEMENT};
use stratum_node_core::{
    DidNostr, MemberState, NostrSecretKey, UnixTime, UnsignedEvent, SECRET_RECIPIENT_DOMAIN,
    SECRET_RECIPIENT_KIND,
};
use support::{key, Fixture, Run, NODE_SECRET_HEX, OPERATOR_SECRET_HEX};
use zeroize::Zeroize as _;

/// The application the tests approve.
const APP_ID: &str = "0123456789abcdef0123456789abcdef";

/// The value every test sets, and a marker nothing may carry.
const VALUE: &[u8] = b"hunter2-but-longer-4f2a9c";

fn tenant() -> DidNostr {
    key(OPERATOR_SECRET_HEX).public()
}

fn node() -> DidNostr {
    key(NODE_SECRET_HEX).public()
}

/// The node DID as the member is given it and passes it with `--node`.
fn node_text() -> String {
    node().to_string()
}

/// The client's clock: the recipient the node signs is fresh.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs()
}

/// The application's manifest: `api_token` required, `extra` not.
fn manifest() -> Json {
    json!({
        "name": "report",
        "version": "1.2.3",
        "image_id": format!("sha256:{}", "ab".repeat(32)),
        "profile": "job",
        "containers": [
            {"path": "reports/", "modes": ["Read", "Write"], "operations": ["GET", "HEAD", "PUT"]},
        ],
        "workspace": "none",
        "max_body_bytes": 1_048_576,
        "secrets": [
            {"name": "api_token", "required": true, "description": "the report API"},
            {"name": "extra"}
        ],
    })
}

/// The node's own signature over `recipient`, as the signer builds it,
/// signed now.
fn signed_recipient(by: &NostrSecretKey, recipient: &str) -> Json {
    signed_recipient_at(by, recipient, now_secs())
}

/// The same, signed at `secs`.
fn signed_recipient_at(by: &NostrSecretKey, recipient: &str, secs: u64) -> Json {
    let event = UnsignedEvent::new(SECRET_RECIPIENT_KIND, UnixTime::from_secs(secs))
        .with_tag(["d", SECRET_RECIPIENT_DOMAIN])
        .with_content(recipient);
    serde_json::to_value(by.sign_event(&event, &[3; 32]).expect("signs")).expect("json")
}

/// A gate with the tenant active, the application approved, one
/// installation, and the signer's recipient scripted. Returns the gate, the
/// installation and the identity the client's ciphertext is for.
fn setup() -> (StandInGate, String, age::pq::Identity) {
    let gate = StandInGate::start(node());
    gate.add_member(tenant(), MemberState::Active);
    let pk = tenant().to_hex();
    let root = format!(
        "@prefix acl: <http://www.w3.org/ns/auth/acl#>.\n\
         <#owner> a acl:Authorization; acl:agent <did:nostr:{pk}>; acl:accessTo </pods/{pk}/>; \
         acl:default </pods/{pk}/>; acl:mode acl:Read, acl:Write, acl:Control.\n"
    );
    gate.put(&format!("/pods/{pk}.acl"), "text/turtle", root.as_bytes());
    gate.approve(APP_ID, &manifest());
    let identity = age::pq::Identity::generate();
    let recipient = identity.to_public().to_string();
    gate.with(|st| {
        st.apps.secrets.recipient.clone_from(&recipient);
        st.apps.secrets.recipient_event = signed_recipient(&key(NODE_SECRET_HEX), &recipient);
    });
    let fx = Fixture::new();
    let out = run(&fx, &gate, &["--json", "app", "install", APP_ID, "--yes"]);
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let installation = out.json()["installation"]
        .as_str()
        .expect("installation")
        .to_owned();
    gate.take();
    (gate, installation, identity)
}

fn run(fx: &Fixture, gate: &StandInGate, args: &[&str]) -> Run {
    let env = gate.env();
    let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    fx.run_env("http://127.0.0.1:9", args, &pairs)
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Writes `bytes` to a file in the fixture's directory.
fn file(fx: &Fixture, name: &str, bytes: &[u8]) -> String {
    let path = fx.dir.path().join(name);
    std::fs::write(&path, bytes).expect("write");
    path.display().to_string()
}

/// Reads an `age` file back with `identity`.
fn decrypt(identity: &age::pq::Identity, value_age: &str) -> Vec<u8> {
    let file = base64::engine::general_purpose::STANDARD
        .decode(value_age)
        .expect("base64");
    let decryptor = age::Decryptor::new_buffered(file.as_slice()).expect("an age file");
    let as_identity: &dyn age::Identity = identity;
    let mut reader = decryptor
        .decrypt(std::iter::once(as_identity))
        .expect("decrypts to the signer's identity");
    let mut out = Vec::new();
    reader.read_to_end(&mut out).expect("read");
    out
}

#[test]
fn sj67_list_shows_names_and_states_never_a_value_and_exits_66_while_a_required_one_is_unset() {
    let fx = Fixture::new();
    let (gate, installation, _identity) = setup();
    let out = run(
        &fx,
        &gate,
        &["--json", "app", "secret", "list", &installation],
    );
    assert_eq!(out.code, i32::from(exit::SECRET_MISSING), "{}", out.stderr);
    let report = out.json();
    assert_eq!(report["required_missing"], true, "{report}");
    assert_eq!(report["secrets"][0]["name"], "api_token");
    assert_eq!(report["secrets"][0]["state"], "unset");
    assert_eq!(report["secrets"][1]["state"], "unset");
    // The human form says the same, with the manifest's words.
    let text = run(&fx, &gate, &["app", "secret", "list", &installation]);
    assert_eq!(text.code, i32::from(exit::SECRET_MISSING));
    assert!(
        text.stdout.contains("api_token: unset (required)"),
        "{}",
        text.stdout
    );
    assert!(text.stdout.contains("extra: unset"), "{}", text.stdout);

    gate.with(|st| {
        st.apps
            .secrets
            .states
            .insert("api_token".into(), "set".into());
    });
    let out = run(
        &fx,
        &gate,
        &["--json", "app", "secret", "list", &installation],
    );
    assert_eq!(out.code, 0, "a required secret is set: {}", out.stderr);
    assert_eq!(out.json()["required_missing"], false);
    // A secret that was set and is gone says `missing`, and a required one
    // missing is exit 66 again.
    gate.with(|st| {
        st.apps
            .secrets
            .states
            .insert("api_token".into(), "missing".into());
    });
    let out = run(&fx, &gate, &["app", "secret", "list", &installation]);
    assert_eq!(out.code, i32::from(exit::SECRET_MISSING));
    assert!(
        out.stdout.contains("api_token: missing (required)"),
        "{}",
        out.stdout
    );
}

#[test]
fn sj67_set_encrypts_to_the_verified_recipient_prints_the_statement_and_sends_no_clear_value() {
    let fx = Fixture::new();
    let (gate, installation, identity) = setup();
    let path = file(&fx, "token.txt", VALUE);
    let out = run(
        &fx,
        &gate,
        &[
            "--json",
            "app",
            "secret",
            "set",
            "--node",
            &node_text(),
            &installation,
            "api_token",
            "--file",
            &path,
            "--yes",
        ],
    );
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    assert_eq!(out.json()["secret"]["state"], "set", "{}", out.stdout);

    // What the node was sent: the four members and nothing else, an `age`
    // file that only the signer's identity opens, and no line break.
    let sets = gate.with(|st| st.apps.secrets.sets.clone());
    assert_eq!(sets.len(), 1, "one set");
    let body = &sets[0];
    let mut members: Vec<&str> = body
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    members.sort_unstable();
    assert_eq!(members, ["name", "node", "operation_id", "value_age"]);
    assert_eq!(body["name"], "api_token");
    assert_eq!(body["node"], json!(node()));
    let value_age = body["value_age"].as_str().expect("value_age");
    assert_eq!(
        decrypt(&identity, value_age),
        VALUE,
        "the signer's identity opens it"
    );
    let requests = gate.take();
    let sent = requests
        .iter()
        .find(|r| r.method == "POST" && r.path().ends_with("/secret"))
        .expect("the set was sent");
    assert!(!sent.body.contains(&b'\n') && !sent.body.contains(&b'\r'));
    // Nothing in the clear, anywhere the node or the terminal could see it.
    for request in &requests {
        assert!(
            !request
                .body
                .windows(VALUE.len())
                .any(|window| window == VALUE),
            "{} {}",
            request.method,
            request.target
        );
    }
    let everything = format!("{}{}", out.stdout, out.stderr);
    assert!(
        !everything.contains(std::str::from_utf8(VALUE).expect("utf8")),
        "{everything}"
    );

    // The statement of who can read it was printed before the value left.
    assert!(
        flat(&out.stdout).contains(&flat(SECRET_STATEMENT))
            || flat(&out.stderr).contains(&flat(SECRET_STATEMENT)),
        "stdout: {}\nstderr: {}",
        out.stdout,
        out.stderr
    );
    assert!(SECRET_STATEMENT.contains("operator can read every secret"));
    // SJ75: what a compromised controller can do is said, not denied.
    assert!(SECRET_STATEMENT.contains("could still plant or replace"));
    assert!(!SECRET_STATEMENT.contains("cannot plant"));
    assert!(SECRET_STATEMENT.contains("--node"));
    // The wording is pinned: the controller holds ciphertext, and a
    // compromised one can still cause a release to a container it chooses.
    assert!(SECRET_STATEMENT.contains("hold only ciphertext, in transit and at rest"));
    assert!(SECRET_STATEMENT.contains("cause a value to be released to a job container it chooses"));
    assert!(!SECRET_STATEMENT.contains("see only an encrypted value"));

    // A secret that is set shows so; the list still carries no value.
    let listed = run(
        &fx,
        &gate,
        &["--json", "app", "secret", "list", &installation],
    );
    assert_eq!(listed.code, 0);
    assert_eq!(listed.json()["secrets"][0]["state"], "set");
}

#[test]
fn sj67_without_yes_the_client_asks_and_a_no_sends_nothing() {
    let fx = Fixture::new();
    let (gate, installation, _identity) = setup();
    let path = file(&fx, "token.txt", VALUE);
    // The runner has no terminal: an unconfirmed question is exit 6.
    let out = run(
        &fx,
        &gate,
        &[
            "app",
            "secret",
            "set",
            "--node",
            &node_text(),
            &installation,
            "api_token",
            "--file",
            &path,
        ],
    );
    assert_eq!(out.code, 6, "{}", out.stderr);
    assert!(
        gate.with(|st| st.apps.secrets.sets.is_empty()),
        "nothing was sent"
    );
}

#[test]
fn sj67_a_recipient_the_node_did_not_sign_is_exit_65_and_nothing_is_sent() {
    let fx = Fixture::new();
    let (gate, installation, identity) = setup();
    let recipient = identity.to_public().to_string();
    let other = NostrSecretKey::from_hex(&"09".repeat(32)).expect("key");
    let classical = "age1t7rxyev2z3rw82stdlrrepyc39nvn86l5078zqkf5uasdy86jp6svpy7pa";
    let path = file(&fx, "token.txt", VALUE);
    let cases: Vec<(&str, String, Json)> = vec![
        (
            "signed by another key",
            recipient.clone(),
            signed_recipient(&other, &recipient),
        ),
        (
            "a classical recipient the node signed",
            classical.to_owned(),
            signed_recipient(&key(NODE_SECRET_HEX), classical),
        ),
        (
            "a recipient other than the one signed",
            age::pq::Identity::generate().to_public().to_string(),
            signed_recipient(&key(NODE_SECRET_HEX), &recipient),
        ),
    ];
    for (what, stated, event) in cases {
        gate.with(|st| {
            st.apps.secrets.recipient = stated.clone();
            st.apps.secrets.recipient_event = event.clone();
        });
        let out = run(
            &fx,
            &gate,
            &[
                "app",
                "secret",
                "set",
                "--node",
                &node_text(),
                &installation,
                "api_token",
                "--file",
                &path,
                "--yes",
            ],
        );
        assert_eq!(
            out.code,
            i32::from(exit::SECRET_REFUSED),
            "{what}: {}",
            out.stderr
        );
        assert!(
            flat(&out.stderr).contains("nothing was sent"),
            "{what}: {}",
            out.stderr
        );
        assert!(
            gate.with(|st| st.apps.secrets.sets.is_empty()),
            "{what}: no value left the machine"
        );
        let posted = gate
            .take()
            .iter()
            .any(|r| r.method == "POST" && r.path().ends_with("/secret"));
        assert!(!posted, "{what}: no request was made");
    }
}

/// Runs `app secret set` with the given extra arguments and the value file.
fn set_with(fx: &Fixture, gate: &StandInGate, installation: &str, extra: &[&str]) -> Run {
    let path = file(fx, "token.txt", VALUE);
    let mut args = vec!["app", "secret", "set", installation, "api_token"];
    args.extend_from_slice(extra);
    args.extend_from_slice(&["--file", &path, "--yes"]);
    run(fx, gate, &args)
}

/// Nothing was sent: no value, and no POST of any kind.
fn assert_nothing_sent(gate: &StandInGate, what: &str) {
    assert!(
        gate.with(|st| st.apps.secrets.sets.is_empty()),
        "{what}: no value left the machine"
    );
    let posted = gate.take().iter().any(|r| r.method == "POST");
    assert!(!posted, "{what}: no POST was made");
}

#[test]
fn sj73_a_node_that_answers_with_its_own_did_and_its_own_recipient_is_refused() {
    // Whoever answers for the node (the tunnel, the gate, the controller)
    // names its own DID in the notice and signs its own recipient with it.
    // Both are well formed. Only the DID the member named stops it.
    let fx = Fixture::new();
    let (gate, installation, _identity) = setup();
    let attacker = NostrSecretKey::from_hex(&"0a".repeat(32)).expect("key");
    let attacker_recipient = age::pq::Identity::generate().to_public().to_string();
    gate.with(|st| {
        st.node = attacker.public();
        st.apps.secrets.recipient.clone_from(&attacker_recipient);
        st.apps.secrets.recipient_event = signed_recipient(&attacker, &attacker_recipient);
    });
    let out = set_with(&fx, &gate, &installation, &["--node", &node_text()]);
    assert_eq!(out.code, i32::from(exit::SECRET_REFUSED), "{}", out.stderr);
    assert!(
        flat(&out.stderr).contains("the node answering is not the one you named"),
        "{}",
        out.stderr
    );
    assert!(!out
        .stderr
        .contains(std::str::from_utf8(VALUE).expect("utf8")));
    assert_nothing_sent(&gate, "attacker DID in the notice");

    // The notice names the real node but the recipient is the attacker's:
    // the signature check refuses it, as before.
    gate.with(|st| st.node = node());
    let out = set_with(&fx, &gate, &installation, &["--node", &node_text()]);
    assert_eq!(out.code, i32::from(exit::SECRET_REFUSED), "{}", out.stderr);
    assert!(
        flat(&out.stderr).contains("does not verify"),
        "{}",
        out.stderr
    );
    assert_nothing_sent(&gate, "attacker recipient under the real DID");

    // A pin that is not the notice's DID is refused too.
    let out = set_with(
        &fx,
        &gate,
        &installation,
        &["--node", &attacker.public().to_string()],
    );
    assert_eq!(out.code, i32::from(exit::SECRET_REFUSED), "{}", out.stderr);
    assert_nothing_sent(&gate, "a pin that does not match the notice");
}

#[test]
fn sj73_a_node_the_member_did_not_name_is_refused_even_when_everything_else_verifies() {
    let fx = Fixture::new();
    let (gate, installation, identity) = setup();
    let other = key(&"0b".repeat(32)).public().to_string();
    let out = set_with(&fx, &gate, &installation, &["--node", &other]);
    assert_eq!(out.code, i32::from(exit::SECRET_REFUSED), "{}", out.stderr);
    assert!(
        flat(&out.stderr).contains("the node answering is not the one you named"),
        "{}",
        out.stderr
    );
    assert_nothing_sent(&gate, "another node named");
    // And the right one goes through, so the refusal was the pin's.
    let out = set_with(&fx, &gate, &installation, &["--node", &node_text()]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let sent = gate.with(|st| st.apps.secrets.sets.clone());
    assert_eq!(sent.len(), 1);
    assert_eq!(
        decrypt(&identity, sent[0]["value_age"].as_str().expect("value_age")),
        VALUE
    );
}

#[test]
fn sj73_set_without_node_is_refused_with_a_clear_message_and_nothing_is_sent() {
    let fx = Fixture::new();
    let (gate, installation, _identity) = setup();
    let out = set_with(&fx, &gate, &installation, &[]);
    assert_eq!(out.code, i32::from(exit::USAGE), "{}", out.stderr);
    let err = flat(&out.stderr);
    assert!(err.contains("--node"), "{err}");
    assert!(err.contains("required"), "{err}");
    assert!(gate.take().is_empty(), "the node was not even asked");
    // The environment variable is the other way to give it.
    let path = file(&fx, "token2.txt", VALUE);
    let env = gate.env();
    let mut pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let did = node_text();
    pairs.push(("STRATUM_NODE", &did));
    let out = fx.run_env(
        "http://127.0.0.1:9",
        &[
            "app",
            "secret",
            "set",
            &installation,
            "api_token",
            "--file",
            &path,
            "--yes",
        ],
        &pairs,
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
}

#[test]
fn sj74_a_recipient_signed_more_than_300_seconds_ago_or_ahead_is_refused() {
    let fx = Fixture::new();
    let (gate, installation, identity) = setup();
    let recipient = identity.to_public().to_string();
    let node_key = key(NODE_SECRET_HEX);
    for (what, secs) in [
        ("an hour old", now_secs() - 3600),
        ("301 s old", now_secs() - 301),
        ("an hour ahead", now_secs() + 3600),
    ] {
        gate.with(|st| {
            st.apps.secrets.recipient_event = signed_recipient_at(&node_key, &recipient, secs);
        });
        let out = set_with(&fx, &gate, &installation, &["--node", &node_text()]);
        assert_eq!(
            out.code,
            i32::from(exit::SECRET_REFUSED),
            "{what}: {}",
            out.stderr
        );
        assert!(
            flat(&out.stderr).contains("too long ago or too far ahead"),
            "{what}: {}",
            out.stderr
        );
        assert_nothing_sent(&gate, what);
    }
    // 60 s either way is inside the bound.
    for secs in [now_secs() - 60, now_secs() + 60] {
        gate.with(|st| {
            st.apps.secrets.recipient_event = signed_recipient_at(&node_key, &recipient, secs);
        });
        let out = set_with(&fx, &gate, &installation, &["--node", &node_text()]);
        assert_eq!(out.code, 0, "{}", out.stderr);
    }
}

#[test]
fn sj67_a_name_the_application_does_not_declare_is_refused_before_anything_is_sent() {
    let fx = Fixture::new();
    let (gate, installation, _identity) = setup();
    let path = file(&fx, "token.txt", VALUE);
    let out = run(
        &fx,
        &gate,
        &[
            "app",
            "secret",
            "set",
            "--node",
            &node_text(),
            &installation,
            "nosuch",
            "--file",
            &path,
            "--yes",
        ],
    );
    assert_eq!(out.code, i32::from(exit::SECRET_REFUSED), "{}", out.stderr);
    assert!(gate.with(|st| st.apps.secrets.sets.is_empty()));
    // A name outside the grammar is a usage error, and the node is not even asked.
    gate.take();
    let out = run(
        &fx,
        &gate,
        &[
            "app",
            "secret",
            "set",
            "--node",
            &node_text(),
            &installation,
            "No-Good",
            "--file",
            &path,
            "--yes",
        ],
    );
    assert_eq!(out.code, i32::from(exit::USAGE), "{}", out.stderr);
    assert!(gate.take().is_empty(), "nothing was sent at all");
}

#[test]
fn sj67_a_value_outside_one_to_4096_bytes_is_a_usage_error_before_the_node_is_asked() {
    let fx = Fixture::new();
    let (gate, installation, _identity) = setup();
    let empty = file(&fx, "empty", b"");
    let large = file(&fx, "large", &vec![b'x'; 4097]);
    let exact = file(&fx, "exact", &vec![b'x'; 4096]);
    for (what, path) in [("empty", &empty), ("4097 bytes", &large)] {
        let out = run(
            &fx,
            &gate,
            &[
                "app",
                "secret",
                "set",
                "--node",
                &node_text(),
                &installation,
                "api_token",
                "--file",
                path,
                "--yes",
            ],
        );
        assert_eq!(out.code, i32::from(exit::USAGE), "{what}: {}", out.stderr);
        assert!(gate.take().is_empty(), "{what}: nothing was sent");
    }
    // Standard input is empty under the test runner: the same refusal.
    let out = run(
        &fx,
        &gate,
        &[
            "app",
            "secret",
            "set",
            &installation,
            "api_token",
            "--node",
            &node_text(),
            "--yes",
        ],
    );
    assert_eq!(out.code, i32::from(exit::USAGE), "{}", out.stderr);
    // 4,096 bytes are the largest value.
    let out = run(
        &fx,
        &gate,
        &[
            "app",
            "secret",
            "set",
            "--node",
            &node_text(),
            &installation,
            "api_token",
            "--file",
            &exact,
            "--yes",
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    // The value is never an argument: the command has no place for one.
    let out = run(
        &fx,
        &gate,
        &[
            "app",
            "secret",
            "set",
            "--node",
            &node_text(),
            &installation,
            "api_token",
            "hunter2",
            "--yes",
        ],
    );
    assert_eq!(out.code, i32::from(exit::USAGE), "{}", out.stderr);
}

#[test]
fn sj67_the_nodes_refusals_are_exit_65_with_their_advice() {
    let fx = Fixture::new();
    let (gate, installation, _identity) = setup();
    let path = file(&fx, "token.txt", VALUE);
    let route = format!("/api/v1/installations/{installation}/secret");
    for (status, code) in [
        (400, "secret_invalid"),
        (400, "secret_undeclared"),
        (409, "secret_stale"),
    ] {
        gate.force(
            "POST",
            &route,
            status,
            &format!(r#"{{"error":{{"code":"{code}","message":"refused by the script"}}}}"#),
        );
        let out = run(
            &fx,
            &gate,
            &[
                "app",
                "secret",
                "set",
                "--node",
                &node_text(),
                &installation,
                "api_token",
                "--file",
                &path,
                "--yes",
            ],
        );
        assert_eq!(
            out.code,
            i32::from(exit::SECRET_REFUSED),
            "{code}: {}",
            out.stderr
        );
        assert!(out.stderr.contains(code), "{code}: {}", out.stderr);
    }
}

#[test]
fn sj67_delete_asks_and_sends_the_name_and_nothing_else() {
    let fx = Fixture::new();
    let (gate, installation, _identity) = setup();
    gate.with(|st| {
        st.apps
            .secrets
            .states
            .insert("api_token".into(), "set".into());
    });
    let out = run(
        &fx,
        &gate,
        &[
            "--json",
            "app",
            "secret",
            "delete",
            &installation,
            "api_token",
            "--yes",
        ],
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(out.json()["secret"]["state"], "unset");
    let deletes = gate.with(|st| st.apps.secrets.deletes.clone());
    assert_eq!(deletes.len(), 1);
    let mut members: Vec<&str> = deletes[0]
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    members.sort_unstable();
    assert_eq!(members, ["name", "node", "operation_id"]);
    // Without --yes, no terminal: not confirmed, nothing sent.
    gate.with(|st| st.apps.secrets.deletes.clear());
    let out = run(
        &fx,
        &gate,
        &["app", "secret", "delete", &installation, "api_token"],
    );
    assert_eq!(out.code, 6, "{}", out.stderr);
    assert!(gate.with(|st| st.apps.secrets.deletes.is_empty()));
}

#[test]
fn sj67_the_exit_codes_are_listed_and_distinct() {
    assert_eq!(exit::SECRET_REFUSED, 65);
    assert_eq!(exit::SECRET_MISSING, 66);
    let fx = Fixture::new();
    let help = fx.run("http://127.0.0.1:9", &["--help"]);
    assert!(help.stdout.contains("65  app secret"), "{}", help.stdout);
    assert!(
        help.stdout.contains("66  app secret list"),
        "{}",
        help.stdout
    );
    let mut zeroed = VALUE.to_vec();
    zeroed.zeroize();
    assert!(zeroed.iter().all(|b| *b == 0));
}
