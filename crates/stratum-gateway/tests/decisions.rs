//! Cases G56 to G59 of `docs/expectations/step-4c-gateway.md`: every tool
//! has a class, and a call of one that needs a decision is reported, or in
//! enforce mode refused, unless it cites a signed decision for exactly that
//! call.

mod common;

use std::path::Path;

use common::{
    eventually, logs, member, post, raw, route, scratch, socket, start, usage_today, Canned, Fake,
    Now, BODY_MARK,
};
use nostr_bbs_core::event::{recompute_event_id, NostrEvent};
use nostr_bbs_core::keys::signing_key_from_bytes;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use stratum_gateway::{tool_class, Config, Gateway, ToolClass};
use stratum_node_core::{NostrSecretKey, UnixTime, UnsignedEvent};

/// 2026-12-08T12:00:00Z, which [`Now::noon`] starts at.
const NOON: u64 = 1_796_731_200;
const PATH: &str = "/mcp/desk";
/// A tool nobody has classified.
const TOOL: &str = "wallet.pay";

/// A key that signs, and its public key as hex.
struct Signer {
    key: NostrSecretKey,
    id: String,
}

/// The two members, who sign their own requests.
fn alice_key() -> Signer {
    signer(2)
}

fn bob_key() -> Signer {
    signer(4)
}

fn signer(byte: u8) -> Signer {
    let key = NostrSecretKey::from_hex(&hex::encode([byte; 32])).expect("a key");
    let id = key.public().to_hex();
    Signer { key, id }
}

impl Signer {
    fn sign(&self, kind: u16, at: u64, tags: &[&[&str]], content: &Value) -> Value {
        let mut event =
            UnsignedEvent::new(kind, UnixTime::from_secs(at)).with_content(content.to_string());
        for tag in tags {
            event = event.with_tag(tag.iter().map(|part| (*part).to_owned()));
        }
        let signed = self.key.sign_event(&event, &[7; 32]).expect("sign");
        serde_json::to_value(&signed).expect("an event is JSON")
    }

    /// A kind-31402 request for the call whose digest is `digest`.
    fn request(&self, digest: &str) -> Value {
        self.sign(
            31402,
            NOON,
            &[&["d", "case-1"]],
            &json!({"fields": {"stratum_call_digest": digest}, "reasoning": "pay the invoice"}),
        )
    }

    /// A kind-31403 response of `action` to `request`.
    fn answer(&self, request: &Value, action: &str, at: u64) -> Value {
        let id = request["id"].as_str().expect("an id");
        self.sign(
            31403,
            at,
            &[&["d", "case-1"], &["e", id]],
            &json!({"action": action}),
        )
    }
}

/// `event` signed again by `signer(byte)`, its author's key written as `spell`
/// has it: the id is computed over that spelling and the signature is over the
/// id.
fn spelt(byte: u8, event: &Value, spell: fn(&str) -> String) -> Value {
    let mut event: NostrEvent = serde_json::from_value(event.clone()).expect("an event");
    event.pubkey = spell(&event.pubkey);
    let id = recompute_event_id(&event);
    let key = signing_key_from_bytes(&[byte; 32]).expect("a key");
    let signature = key.sign_raw(&id, &[7; 32]).expect("sign");
    event.id = hex::encode(id);
    event.sig = hex::encode(signature.to_bytes());
    serde_json::to_value(&event).expect("an event is JSON")
}

/// The digest of a call, worked out from the documented format and not by
/// the gateway's code. `arguments` is canonical JSON text already.
fn digest(member: &str, arguments: &str) -> String {
    let call = format!(
        r#"{{"arguments":{arguments},"member":"{member}","route":"desk","tool":"{TOOL}","v":1}}"#
    );
    hex::encode(Sha256::digest(call.as_bytes()))
}

fn tool_call(arguments: &Value, cited: Option<&Value>) -> Value {
    let mut params = json!({"name": TOOL, "arguments": arguments});
    if let Some(cited) = cited {
        params["_meta"] = json!({"stratum/decision": cited, "progressToken": 5});
    }
    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params})
}

async fn tool_server() -> Fake {
    Fake::start(|seen| {
        Canned::json(
            200,
            &json!({"jsonrpc": "2.0", "id": seen.body["id"], "result": {"content": []}}),
        )
    })
    .await
}

fn gateway(dir: &Path, fake: &Fake, table: &str, now: &Now) -> Gateway {
    let body = format!(
        "\n[tool_decisions]\n{table}\n{}{}{}",
        route(
            "desk",
            "mcp",
            "local",
            &format!("{}/mcp", fake.url()),
            &format!("tools = [\"{TOOL}\", \"loom.browse\"]"),
        ),
        member(&alice_key().id, &["desk"], ""),
        member(&bob_key().id, &["desk"], ""),
    );
    start(dir, &body, now)
}

fn enforce(approver: &Signer) -> String {
    format!("mode = \"enforce\"\napprovers = [\"{}\"]", approver.id)
}

/// Asserts a refusal and returns its reason.
fn reason(got: &common::Got) -> String {
    let body = got.json();
    assert_eq!(got.status, 200, "{body}");
    assert_eq!(body["id"], 1, "{body}");
    assert_eq!(body["error"]["code"], -32000, "{body}");
    assert_eq!(
        body["error"]["data"]["stratum"], "decision_required",
        "{body}"
    );
    body["error"]["data"]["reason"]
        .as_str()
        .expect("a reason")
        .to_owned()
}

/// Every tool a shipped route file offers, or the gateway's page names in a
/// route, has a class. Add the tool to `TOOL_CLASSES` when this fails.
#[test]
fn g56_every_tool_the_gateway_exposes_has_a_class() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![root.join("docs/crates/stratum-gateway.md")];
    let mut dirs = vec![root.join("deploy")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("a directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "toml" || ext == "md")
            {
                files.push(path);
            }
        }
    }
    let mut seen = 0;
    for file in files {
        let text = std::fs::read_to_string(&file).expect("a text file");
        // Other files list tools of their own kind; a route of the gateway
        // that offers tools says so.
        if !text.contains("api = \"mcp\"") {
            continue;
        }
        for line in text.lines() {
            let Some(list) = line
                .trim_start_matches(['#', ' '])
                .strip_prefix("tools = [")
            else {
                continue;
            };
            for tool in list.split('"').skip(1).step_by(2) {
                seen += 1;
                assert!(
                    tool_class(tool).is_some(),
                    "{}: {tool} has no class in TOOL_CLASSES",
                    file.display()
                );
            }
        }
    }
    assert!(seen >= 5, "the shipped route file was read: {seen} tools");
    assert_eq!(tool_class("loom.browse"), Some(ToolClass::ReadOnly));
    assert_eq!(tool_class(TOOL), None);
}

#[tokio::test]
async fn g57_without_a_setting_the_call_is_carried_and_reported() {
    let dir = scratch();
    let fake = tool_server().await;
    let gateway = gateway(dir.path(), &fake, "", &Now::noon());
    let alice = socket(dir.path(), &alice_key().id);
    let sent = tool_call(&json!({"to": BODY_MARK, "n": 1.0}), None);

    let got = post(&alice, PATH, &sent).await;
    assert_eq!(got.json()["result"], json!({"content": []}));
    assert_eq!(fake.seen()[0].body, sent, "carried as it arrived");
    assert!(
        !dir.path().join("state/decisions.sqlite").exists(),
        "a gateway that reports keeps no new file"
    );
    let line = logs()
        .lines()
        .find(|line| line.contains("would_refuse=true") && line.contains(TOOL))
        .map(str::to_owned)
        .expect("the call is reported");
    assert!(line.contains("unclassified"), "{line}");
    assert!(line.contains("no_decision"), "{line}");
    assert!(!logs().contains(BODY_MARK), "no argument is logged");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g58_enforced_an_unclassified_tool_is_refused_without_a_decision() {
    let dir = scratch();
    let fake = tool_server().await;
    let owner = signer(1);
    let gateway = gateway(dir.path(), &fake, &enforce(&owner), &Now::noon());
    let alice = socket(dir.path(), &alice_key().id);

    let got = post(&alice, PATH, &tool_call(&json!({"b": 2, "a": 1}), None)).await;
    assert_eq!(reason(&got), "no_decision");
    assert_eq!(
        got.json()["error"]["data"]["call_digest"],
        digest(&alice_key().id, r#"{"a":1,"b":2}"#),
        "the caller is told what a decision must carry"
    );
    assert_eq!(fake.count(), 0, "nothing is sent");
    assert_eq!(usage_today(&alice).await, json!([]), "nothing is charged");

    // A tool with a harmless class needs nothing.
    let browse = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "loom.browse", "arguments": {}}});
    assert!(post(&alice, PATH, &browse).await.json()["result"].is_object());
    gateway.shutdown().await;
}

#[tokio::test]
async fn g58_a_decision_lets_exactly_its_call_through_once() {
    let dir = scratch();
    let fake = tool_server().await;
    let (owner, agent) = (signer(1), alice_key());
    let started = gateway(dir.path(), &fake, &enforce(&owner), &Now::noon());
    let alice = socket(dir.path(), &alice_key().id);
    let arguments = json!({"to": "shop", "pence": 500});
    let request = agent.request(&digest(&alice_key().id, r#"{"pence":500,"to":"shop"}"#));
    let cited = json!({"request": request, "response": owner.answer(&request, "approve", NOON)});

    // Changed arguments are another call. Another member cannot use this
    // one's request, nor ask for itself with this one's digest.
    let changed = json!({"to": "shop", "pence": 50_000});
    let got = post(&alice, PATH, &tool_call(&changed, Some(&cited))).await;
    assert_eq!(reason(&got), "other_call");
    let bob = socket(dir.path(), &bob_key().id);
    let got = post(&bob, PATH, &tool_call(&arguments, Some(&cited))).await;
    assert_eq!(reason(&got), "not_the_members_request");
    let copied = bob_key().request(&digest(&agent.id, r#"{"pence":500,"to":"shop"}"#));
    let copied = json!({"request": copied, "response": owner.answer(&copied, "approve", NOON)});
    let got = post(&bob, PATH, &tool_call(&arguments, Some(&copied))).await;
    assert_eq!(reason(&got), "other_call");
    assert_eq!(fake.count(), 0);

    // The refusals above spent nothing. What is sent is the approved call:
    // no citation, and nothing the decision does not cover.
    let mut call = tool_call(&arguments, Some(&cited));
    call["params"]["dryRun"] = json!(false);
    call["extra"] = json!(1);
    let got = post(&alice, PATH, &call).await;
    assert_eq!(got.json()["result"], json!({"content": []}));
    assert_eq!(fake.seen()[0].body, tool_call(&arguments, None));

    let got = post(&alice, PATH, &call).await;
    assert_eq!(reason(&got), "already_used");
    // A second approval of the same request is not a second use, and a
    // restart forgets nothing.
    started.shutdown().await;
    let started = gateway(dir.path(), &fake, &enforce(&owner), &Now::noon());
    let again =
        json!({"request": request, "response": owner.answer(&request, "approve", NOON + 1)});
    let got = post(&alice, PATH, &tool_call(&arguments, Some(&again))).await;
    assert_eq!(reason(&got), "already_used");
    assert_eq!(fake.count(), 1);
    eventually("the one call is charged", || async {
        usage_today(&alice).await[0]["requests"] == 1
    })
    .await;
    started.shutdown().await;
}

#[tokio::test]
async fn g58_a_repeated_key_cannot_hide_what_is_sent() {
    let dir = scratch();
    let fake = tool_server().await;
    let (owner, agent) = (signer(1), alice_key());
    let gateway = gateway(dir.path(), &fake, &enforce(&owner), &Now::noon());
    let request = agent.request(&digest(&alice_key().id, r#"{"pence":1}"#));
    let cited = json!({"request": request, "response": owner.answer(&request, "approve", NOON)});
    let body = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{TOOL}",
            "arguments":{{"pence":900,"pence":1}},"_meta":{{"stratum/decision":{cited}}}}}}}"#
    );
    let head = format!(
        "POST {PATH} HTTP/1.1\r\nhost: g\r\ncontent-type: application/json\r\n\
         content-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let got = common::raw(
        &socket(dir.path(), &alice_key().id),
        format!("{head}{body}").as_bytes(),
    )
    .await;
    assert!(got.contains("\"result\""), "{got}");
    let sent = fake.seen()[0].text.clone();
    assert!(sent.contains(r#"{"pence":1}"#), "{sent}");
    assert!(!sent.contains("900"), "{sent}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn g58_a_decision_that_is_not_the_approvers_is_refused() {
    let dir = scratch();
    let fake = tool_server().await;
    let (owner, agent, other) = (signer(1), alice_key(), signer(3));
    let now = Now::noon();
    let gateway = gateway(dir.path(), &fake, &enforce(&owner), &now);
    let alice = socket(dir.path(), &alice_key().id);
    let right = digest(&alice_key().id, "{}");
    let request = agent.request(&right);
    let own = owner.request(&right);
    let elsewhere = agent.sign(31402, NOON, &[&["d", "case-2"]], &json!({"fields": {}}));
    let approval = owner.answer(&request, "approve", NOON);
    let mut forged = approval.clone();
    forged["content"] = json!(r#"{"action":"approve","x":1}"#);
    // An approved request made to name this call: its id still matches the
    // approval, but no longer its content.
    let approved = agent.request(&digest(&agent.id, r#"{"pence":1}"#));
    let mut tampered = approved.clone();
    tampered["content"] = request["content"].clone();
    // The same with the id put right, so that only the signature is wrong.
    let mut resigned = request.clone();
    resigned["sig"] = approved["sig"].clone();
    let throwaway = other.request(&right);

    for (why, request, response) in [
        ("self_approved", &own, owner.answer(&own, "approve", NOON)),
        // The agent answers its own request.
        (
            "not_an_approver",
            &request,
            agent.answer(&request, "approve", NOON),
        ),
        (
            "not_an_approver",
            &request,
            other.answer(&request, "approve", NOON),
        ),
        (
            "not_approved",
            &request,
            owner.answer(&request, "reject", NOON),
        ),
        ("bad_signature", &request, forged),
        (
            "bad_signature",
            &tampered,
            owner.answer(&approved, "approve", NOON),
        ),
        ("bad_signature", &resigned, approval.clone()),
        // The approver is real, but the member did not ask.
        (
            "not_the_members_request",
            &throwaway,
            owner.answer(&throwaway, "approve", NOON),
        ),
        ("other_request", &elsewhere, approval.clone()),
        (
            "other_call",
            &elsewhere,
            owner.answer(&elsewhere, "approve", NOON),
        ),
        ("wrong_kind", &approval, approval.clone()),
        (
            "out_of_date",
            &request,
            owner.answer(&request, "approve", NOON - 3601),
        ),
        (
            "out_of_date",
            &request,
            owner.answer(&request, "approve", NOON + 61),
        ),
    ] {
        let cited = json!({"request": request, "response": response});
        let got = post(&alice, PATH, &tool_call(&json!({}), Some(&cited))).await;
        assert_eq!(reason(&got), why);
    }
    let got = post(&alice, PATH, &tool_call(&json!({}), Some(&json!("yes")))).await;
    assert_eq!(reason(&got), "malformed");
    assert_eq!(fake.count(), 0);
    gateway.shutdown().await;
}

/// The id does not cover the signature, so only the strict check sees its case.
#[tokio::test]
async fn g58_a_signature_in_upper_case_hexadecimal_is_refused() {
    let dir = scratch();
    let fake = tool_server().await;
    let (owner, agent, now) = (signer(1), alice_key(), Now::noon());
    let gateway = gateway(dir.path(), &fake, &enforce(&owner), &now);
    let alice = socket(dir.path(), &agent.id);
    let request = agent.request(&digest(&agent.id, "{}"));
    let approval = owner.answer(&request, "approve", NOON);
    let upper = |event: &Value| {
        let mut event = event.clone();
        let sig = event["sig"].as_str().expect("a signature").to_uppercase();
        event["sig"] = json!(sig);
        event
    };
    for (request, response) in [
        (upper(&request), approval.clone()),
        (request.clone(), upper(&approval)),
    ] {
        let cited = json!({"request": request, "response": response});
        let got = post(&alice, PATH, &tool_call(&json!({}), Some(&cited))).await;
        assert_eq!(reason(&got), "bad_signature");
    }
    assert!(fake.seen().is_empty(), "nothing was sent");

    let cited = json!({"request": request, "response": approval});
    post(&alice, PATH, &tool_call(&json!({}), Some(&cited))).await;
    assert_eq!(fake.seen().len(), 1, "the same decision in lower case");
    gateway.shutdown().await;
}

/// The id covers the key as it is spelt, so it is computed over the upper-case
/// one and signed: nothing but the case of the key is wrong.
#[tokio::test]
async fn g58_a_public_key_in_upper_case_hexadecimal_is_refused() {
    let dir = scratch();
    let fake = tool_server().await;
    let (owner, agent, now) = (signer(1), alice_key(), Now::noon());
    let gateway = gateway(dir.path(), &fake, &enforce(&owner), &now);
    let alice = socket(dir.path(), &agent.id);
    let request = agent.request(&digest(&agent.id, "{}"));
    let approval = owner.answer(&request, "approve", NOON);

    let upper_request = spelt(2, &request, str::to_uppercase);
    let answered = owner.answer(&upper_request, "approve", NOON);
    let upper_approval = spelt(1, &approval, str::to_uppercase);
    for (request, response) in [(upper_request, answered), (request.clone(), upper_approval)] {
        let cited = json!({"request": request, "response": response});
        let got = post(&alice, PATH, &tool_call(&json!({}), Some(&cited))).await;
        assert_eq!(reason(&got), "bad_signature");
    }
    assert!(fake.seen().is_empty(), "nothing was sent");

    // The same signing by hand, with the keys left as they were.
    let cited = json!({
        "request": spelt(2, &request, str::to_owned),
        "response": spelt(1, &approval, str::to_owned),
    });
    post(&alice, PATH, &tool_call(&json!({}), Some(&cited))).await;
    assert_eq!(fake.seen().len(), 1, "the same decision in lower case");
    gateway.shutdown().await;
}

/// A member whose own key is a listed approver cannot approve its own call,
/// not even one that another key asks for. Another approver still can.
#[tokio::test]
async fn g58_a_member_cannot_approve_its_own_call() {
    let dir = scratch();
    let fake = tool_server().await;
    let (owner, agent, throwaway) = (signer(1), alice_key(), signer(9));
    let table = format!(
        "mode = \"enforce\"\napprovers = [\"{}\", \"{}\"]",
        owner.id, agent.id
    );
    let gateway = gateway(dir.path(), &fake, &table, &Now::noon());
    let alice = socket(dir.path(), &agent.id);
    let right = digest(&agent.id, "{}");
    for asked_by in [&throwaway, &agent] {
        let request = asked_by.request(&right);
        let cited =
            json!({"request": request, "response": agent.answer(&request, "approve", NOON)});
        let got = post(&alice, PATH, &tool_call(&json!({}), Some(&cited))).await;
        assert_eq!(reason(&got), "self_approved");
    }
    assert_eq!(fake.count(), 0);

    let request = agent.request(&right);
    let cited = json!({"request": request, "response": owner.answer(&request, "approve", NOON)});
    let got = post(&alice, PATH, &tool_call(&json!({}), Some(&cited))).await;
    assert_eq!(got.json()["result"], json!({"content": []}));
    gateway.shutdown().await;
}

/// Arguments over 64 KiB are not read for a decision: carried and reported
/// by default, refused without a digest when enforced.
#[tokio::test]
async fn g58_long_arguments_are_judged_by_their_length() {
    let long = json!({"text": "x".repeat(64 * 1024)});
    let fits = json!({"text": "x".repeat(64 * 1024 - 11)});
    let fake = tool_server().await;
    let dir = scratch();
    let started = gateway(dir.path(), &fake, &enforce(&signer(1)), &Now::noon());
    let alice = socket(dir.path(), &alice_key().id);
    let got = post(&alice, PATH, &tool_call(&long, None)).await;
    assert_eq!(reason(&got), "arguments_too_long");
    assert_eq!(got.json()["error"]["data"]["call_digest"], Value::Null);
    let got = post(&alice, PATH, &tool_call(&fits, None)).await;
    assert_eq!(reason(&got), "no_decision", "64 KiB exactly is read");
    assert_eq!(fake.count(), 0);

    // A valid decision, padded with white space: only its length is wrong.
    let request = alice_key().request(&digest(&alice_key().id, "{}"));
    let cited =
        json!({"request": request, "response": signer(1).answer(&request, "approve", NOON)});
    let call = tool_call(&json!({}), Some(&cited)).to_string();
    let text = cited.to_string();
    let send = |length: usize| {
        let padded = format!("{{{}{}", " ".repeat(length - text.len()), &text[1..]);
        let body = call.replace(&text, &padded);
        let request = format!(
            "POST {PATH} HTTP/1.1\r\nhost: gateway\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let alice = &alice;
        async move { raw(alice, request.as_bytes()).await }
    };
    let got = send(64 * 1024 + 1).await;
    assert!(got.contains("\"reason\":\"malformed\""), "{got}");
    let got = send(64 * 1024).await;
    assert!(got.contains("\"result\""), "64 KiB exactly is read: {got}");
    started.shutdown().await;

    let started = gateway(dir.path(), &fake, "", &Now::noon());
    let got = post(&alice, PATH, &tool_call(&long, None)).await;
    assert_eq!(got.json()["result"], json!({"content": []}));
    started.shutdown().await;
}

#[tokio::test]
async fn g59_the_settings_are_checked_and_shown() {
    let dir = scratch();
    let fake = tool_server().await;
    let body = |table: &str| {
        format!(
            "\n[tool_decisions]\n{table}\n{}{}",
            route(
                "desk",
                "mcp",
                "local",
                &fake.url(),
                &format!("tools = [\"{TOOL}\", \"loom.browse\"]"),
            ),
            member(&alice_key().id, &["desk"], ""),
        )
    };
    for (table, expected) in [
        ("mode = \"off\"", "unknown variant"),
        ("max_age_secs = 0", "max_age_secs must be at least 1"),
        ("modes = 1", "unknown field"),
    ] {
        let error = Config::parse_for_tests(&common::config_text(dir.path(), &body(table)))
            .expect_err(table)
            .to_string();
        assert!(error.contains(expected), "{table}: {error}");
    }
    // An approver that is no public key is named by its place, never shown.
    let good = signer(1).id;
    let no_point = format!("{:064x}", 5);
    for (entry, place) in [
        (r#""nsec1notshown""#, "entry 2 of approvers"),
        (r#""AB""#, "entry 2 of approvers"),
        (&format!("\"{no_point}\""), "entry 2 of approvers"),
        (r#"["nsec1notshown"]"#, "entry 2 of approvers"),
        ("77", "entry 2 of approvers"),
        ("nsec1notshown", ""),
    ] {
        let table = format!("approvers = [\"{good}\", {entry}]");
        let error = Config::parse_for_tests(&common::config_text(dir.path(), &body(&table)))
            .expect_err(entry);
        for text in [error.to_string(), format!("{error:?}")] {
            assert!(text.contains(place), "{entry}: {text}");
            for hidden in ["nsec1", "\"AB\"", "77", &no_point] {
                assert!(!text.contains(hidden), "{entry}: {text}");
            }
        }
    }
    let error = Config::parse_for_tests(&common::config_text(
        dir.path(),
        &body("approvers = \"nsec1notshown\""),
    ))
    .expect_err("not a list")
    .to_string();
    assert!(
        error.contains("must be a list") && !error.contains("nsec1"),
        "{error}"
    );
    let shown = |table: &str| {
        stratum_gateway::describe(&common::test_config(dir.path(), &body(table)))
            .expect("describe")
            .into_iter()
            .skip_while(|line| !line.starts_with("tool decisions"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shown(""),
        ["tool decisions: report, 0 approver(s); needed by wallet.pay (unclassified)"]
    );
    assert_eq!(
        shown(&enforce(&signer(1))),
        [
            "tool decisions: enforce, 1 approver(s); needed by wallet.pay (unclassified)"
                .to_owned(),
            format!("approver {}", signer(1).id),
        ]
    );
    let alice = alice_key();
    assert_eq!(
        shown(&enforce(&alice))[1],
        format!("approver {} (a member of this gateway)", alice.id)
    );
}
