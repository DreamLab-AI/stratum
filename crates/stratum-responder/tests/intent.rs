//! Activation and the intent: AR1 to AR7.

mod support;

use std::sync::Arc;

use stratum_responder::{ActivationError, Config, Gate, Gates, Mode, Refusal, Responder};
use support::*;

fn activate(world: &World, config: Config) -> Result<(), ActivationError> {
    Responder::new(
        config,
        &world.state_file(),
        world.forum.clone(),
        world.prompts.clone(),
        world.work.clone(),
        world.signing.clone(),
    )
    .map(drop)
}

#[tokio::test]
async fn ar01_disabled_by_default_and_live_is_refused() {
    let world = World::new().await;
    let code = |config| activate(&world, config).expect_err("refused").code();
    assert_eq!(code(Config::default()), "disabled");
    let mut unnamed = config();
    unnamed.enabled = false;
    assert_eq!(code(unnamed), "disabled");
    let mut live = config();
    live.mode = Mode::Live;
    assert_eq!(code(live), "live_not_available");
    for agent in ["", "abc", &pubkey(AGENT).to_uppercase()] {
        let mut bad = config();
        bad.agent = agent.to_owned();
        assert_eq!(code(bad), "bad_agent", "{agent}");
    }
    assert!(
        !world.state_file().exists(),
        "a refused start left a state file"
    );
    assert!(activate(&world, config()).is_ok());
}

#[test]
fn ar01_the_file_form_is_strict() {
    let read = |text: &str| toml::from_str::<Config>(text);
    let empty = read("").expect("empty");
    assert!(!empty.enabled);
    assert_eq!(empty.mode, Mode::Simulation);
    assert_eq!(
        read("mode = \"live\"").expect("live").mode,
        Mode::Live,
        "live must be refused by name, not as a typo"
    );
    for bad in ["enable = true", "mode = \"dry-run\"", "enabled = 1"] {
        assert!(read(bad).is_err(), "{bad}");
    }
}

#[tokio::test]
async fn ar02_both_gates_must_be_known_to_enforce() {
    let world = World::new().await;
    let responder = world.responder();
    let intent = world.intent().await;
    let all = [Gate::Enforcing, Gate::NotEnforcing, Gate::Unknown];
    for panel_binding in all {
        for kanban_approval in all {
            if panel_binding == Gate::Enforcing && kanban_approval == Gate::Enforcing {
                continue;
            }
            world.forum.state().gates = Gates {
                panel_binding,
                kanban_approval,
            };
            let error = world.refused_unclaimed(&responder, &intent).await;
            assert_eq!(
                error.code(),
                "gates_not_enforcing",
                "{panel_binding:?} {kanban_approval:?}"
            );
        }
    }
    world.forum.state().gates = enforcing();
    assert!(responder.respond(&intent, NOW).await.is_ok());
}

#[tokio::test]
async fn ar02_a_failed_lookup_is_unavailable_and_retryable() {
    let world = World::new().await;
    let responder = world.responder();
    let intent = world.intent().await;
    for down in ["gates", "agent", "board", "may_write", "is_admin", "cards"] {
        world.forum.state().down = Some(down);
        let error = world.refused_unclaimed(&responder, &intent).await;
        assert_eq!(error.code(), "unavailable", "{down}");
        assert!(error.is_retryable(), "{down}");
    }
    world.forum.state().down = None;
    let prompt = Arc::clone(&world.prompts.0);
    *prompt.lock().expect("prompt") = Err(stratum_responder::LookupError("pod".into()));
    let error = world.refused_unclaimed(&responder, &intent).await;
    assert!(matches!(error.refusal, Refusal::Unavailable(_)), "{error}");
    *prompt.lock().expect("prompt") = Ok(PROMPT.to_vec());
    assert!(responder.respond(&intent, NOW).await.is_ok());
}

#[tokio::test]
async fn ar03_a_malformed_intent_is_refused() {
    let world = World::new().await;
    let responder = world.responder();
    let card = world.card();
    let good = world.intent().await;

    let mut wrong_id = good.clone();
    wrong_id.id = "00".repeat(32);
    let mut wrong_sig = good.clone();
    wrong_sig.sig = "11".repeat(64);
    let mut altered = good.clone();
    altered.content.push(' ');
    let mut cases = vec![
        ("id".to_owned(), wrong_id),
        ("signature".to_owned(), wrong_sig),
        ("content changed after signing".to_owned(), altered),
    ];
    let kind = intent_by(DISPATCHER, NOW, &card, &|u| u.kind = 38001).await;
    cases.push(("kind".to_owned(), kind));
    for name in [
        "p",
        "actor",
        "a",
        "board",
        "card_d",
        "card_version",
        "prompt",
    ] {
        let none = intent_by(DISPATCHER, NOW, &card, &|u| retag(u, name, &[])).await;
        cases.push((format!("no {name}"), none));
        let two = intent_by(DISPATCHER, NOW, &card, &|u| {
            let tag = u.tags.iter().find(|t| t[0] == name).expect("tag").clone();
            u.tags.push(tag);
        })
        .await;
        cases.push((format!("two {name}"), two));
        let empty = intent_by(DISPATCHER, NOW, &card, &|u| retag(u, name, &[&[""]])).await;
        cases.push((format!("empty {name}"), empty));
    }
    for (name, value) in [
        ("board", "nonsense".to_owned()),
        ("a", "nonsense".to_owned()),
        ("a", format!("30302:{}:other", pubkey(DISPATCHER))),
        ("a", coordinate()),
    ] {
        let bad = intent_by(DISPATCHER, NOW, &card, &|u| retag(u, name, &[&[&value]])).await;
        cases.push((format!("{name} = {value}"), bad));
    }
    let signed: serde_json::Value = serde_json::from_str(&good.content).expect("json");
    let mut contents = vec![
        String::new(),
        "Fix it".to_owned(),
        "[]".to_owned(),
        // The fields in order, which a derived reader would accept.
        r#"["kanban_card_task","Be brief"]"#.to_owned(),
    ];
    for field in ["type", "instructions"] {
        let mut without = signed.clone();
        without.as_object_mut().expect("object").remove(field);
        contents.push(without.to_string());
        let mut number = signed.clone();
        number[field] = 1.into();
        contents.push(number.to_string());
    }
    let mut other_type = signed.clone();
    other_type["type"] = "chat".into();
    contents.push(other_type.to_string());
    for content in contents {
        let bad = intent_by(DISPATCHER, NOW, &card, &|u| u.content.clone_from(&content)).await;
        cases.push((format!("content {content}"), bad));
    }
    for (name, intent) in cases {
        let error = world.refused_unclaimed(&responder, &intent).await;
        assert_eq!(error.code(), "bad_intent", "{name}");
    }
}

#[tokio::test]
async fn ar04_the_intent_and_the_signer_must_be_this_agent() {
    let world = World::new().await;
    let responder = world.responder();
    let card = world.card();
    let other = pubkey(SECOND_AGENT);
    for name in ["p", "actor"] {
        let intent = intent_by(DISPATCHER, NOW, &card, &|u| retag(u, name, &[&[&other]])).await;
        let error = world.refused_unclaimed(&responder, &intent).await;
        assert_eq!(error.code(), "wrong_target", "{name}");
    }
    *world.signing.key.lock().expect("key") = SECOND_AGENT;
    let intent = world.intent().await;
    let error = world.refused_unclaimed(&responder, &intent).await;
    assert_eq!(error.code(), "wrong_target", "the signer's key");
}

#[tokio::test]
async fn ar05_an_intent_is_in_date_or_refused() {
    let world = World::new().await;
    let responder = world.responder();
    let card = world.card();
    for at in [NOW - 3601, NOW + 61] {
        let intent = intent_by(DISPATCHER, at, &card, &keep).await;
        let error = world.refused_unclaimed(&responder, &intent).await;
        assert_eq!(error.code(), "out_of_date", "{at}");
    }
    for (n, at) in [NOW - 3600, NOW + 60].into_iter().enumerate() {
        let intent = intent_by(DISPATCHER, at, &card, &keep).await;
        let responder_result = if n == 0 {
            responder.respond(&intent, NOW).await.map(drop)
        } else {
            world
                .open(&world.dir.path().join("second.sqlite"))
                .respond(&intent, NOW)
                .await
                .map(drop)
        };
        assert!(responder_result.is_ok(), "{at}: {responder_result:?}");
    }
}

#[tokio::test]
async fn ar06_an_agent_cannot_dispatch() {
    let world = World::new().await;
    let responder = world.responder();
    let card = world.card();
    world.forum.state().writers.push(pubkey(AGENT));
    let own = intent_by(AGENT, NOW, &card, &keep).await;
    let error = world.refused_unclaimed(&responder, &own).await;
    assert_eq!(error.code(), "not_a_person", "this agent");
    for active in [true, false] {
        {
            let mut state = world.forum.state();
            state.writers.push(pubkey(SECOND_AGENT));
            let mut other = row();
            other.active = active;
            state.agents.insert(pubkey(SECOND_AGENT), other);
        }
        let intent = intent_by(SECOND_AGENT, NOW, &card, &keep).await;
        let error = world.refused_unclaimed(&responder, &intent).await;
        assert_eq!(error.code(), "not_a_person", "another agent, {active}");
    }
}

#[tokio::test]
async fn ar07_the_signer_must_be_able_to_write_to_the_zone() {
    let world = World::new().await;
    let responder = world.responder();
    let intent = intent_by(APPROVER, NOW, &world.card(), &keep).await;
    let error = world.refused_unclaimed(&responder, &intent).await;
    assert_eq!(error.code(), "not_permitted");
}

/// The code for the good intent after `edit`, or `None` when it is accepted.
async fn code_of_edited(
    edit: &dyn Fn(&mut nostr_bbs_core::event::UnsignedEvent),
) -> Option<&'static str> {
    let world = World::new().await;
    let intent = intent_by(DISPATCHER, NOW - 10, &world.card(), edit).await;
    let outcome = world.responder().respond(&intent, NOW).await;
    outcome.err().map(|e| e.code())
}

#[tokio::test]
async fn ar03_exactly_one_card_version() {
    let none = code_of_edited(&|u| retag(u, "card_version", &[])).await;
    assert_eq!(none, Some("bad_intent"), "none");
    let id = card().await.id;
    let two = code_of_edited(&|u| retag(u, "card_version", &[&[&id], &[&id]])).await;
    assert_eq!(two, Some("bad_intent"), "two");
    // The kit's reader takes an event id only.
    let short = code_of_edited(&|u| retag(u, "card_version", &[&[&id[1..]]])).await;
    assert_eq!(short, Some("bad_intent"), "not an event id");
    for other in [
        id.to_uppercase(),
        format!("{id} "),
        format!("{id}0"),
        "g".repeat(64),
    ] {
        let code = code_of_edited(&|u| retag(u, "card_version", &[&[&other]])).await;
        assert_eq!(code, Some("bad_intent"), "{other:?}");
    }
    // An event id that is no version of the card is one for AR11.
    let unknown = code_of_edited(&|u| retag(u, "card_version", &[&[&"a".repeat(64)]])).await;
    assert_eq!(unknown, Some("card_changed"), "an unknown version");
}

/// The kit's reader takes a tag it reads only with its name and one value.
#[tokio::test]
async fn ar03_a_tag_with_a_third_element_is_refused() {
    for name in [
        "p",
        "actor",
        "a",
        "board",
        "card_d",
        "card_version",
        "zone",
        "prompt",
        "expiration",
    ] {
        for third in ["wss://relay.example", ""] {
            let code = code_of_edited(&|u| {
                for tag in u.tags.iter_mut().filter(|tag| tag[0] == name) {
                    tag.push(third.to_owned());
                }
            })
            .await;
            assert_eq!(code, Some("bad_intent"), "{name} with {third:?}");
        }
    }
    // The `d` keeps its value, so nothing but the third element is at fault.
    let world = World::new().await;
    let intent = intent_as_edited(DISPATCHER, NOW - 10, &world.card(), &|u| {
        for tag in u.tags.iter_mut().filter(|tag| tag[0] == "d") {
            tag.push("wss://relay.example".to_owned());
        }
    })
    .await;
    let error = world.refused_unclaimed(&world.responder(), &intent).await;
    assert_eq!(error.code(), "bad_intent", "d");
    // A tag the kit does not read may be there, with any number of elements.
    let code = code_of_edited(&|u| {
        u.tags.push(vec!["client".to_owned()]);
        u.tags.push(
            ["e", &"ab".repeat(32), "wss://relay.example"]
                .map(str::to_owned)
                .to_vec(),
        );
    })
    .await;
    assert_eq!(code, None, "other tags");
}

#[tokio::test]
async fn ar03_instructions_over_65536_bytes_are_refused() {
    for (length, expected) in [(65_536, None), (65_537, Some("bad_intent"))] {
        let content = serde_json::json!({
            "type": "kanban_card_task",
            "instructions": "a".repeat(length),
        })
        .to_string();
        let code = code_of_edited(&|u| u.content.clone_from(&content)).await;
        assert_eq!(code, expected, "{length}");
    }
}

#[tokio::test]
async fn ar03_the_content_does_not_repeat_the_card() {
    for (field, value) in [
        ("title", serde_json::json!("Fix the gate")),
        ("title", serde_json::Value::Null),
        ("description", serde_json::json!("Details in the thread")),
        ("column", serde_json::json!("agent")),
        ("due", serde_json::json!(1)),
    ] {
        let code = code_of_edited(&|u| {
            let mut content: serde_json::Value = serde_json::from_str(&u.content).expect("json");
            content[field] = value.clone();
            u.content = content.to_string();
        })
        .await;
        assert_eq!(code, Some("bad_intent"), "{field} {value}");
    }
}

#[tokio::test]
async fn ar05_an_expired_intent_is_out_of_date() {
    for at in [NOW, NOW - 1, 0] {
        let value = at.to_string();
        let code = code_of_edited(&|u| retag(u, "expiration", &[&[&value]])).await;
        assert_eq!(code, Some("out_of_date"), "{at}");
    }
    let value = (NOW + 1).to_string();
    let code = code_of_edited(&|u| retag(u, "expiration", &[&[&value]])).await;
    assert_eq!(code, None, "not yet expired");
}

#[tokio::test]
async fn ar03_an_expiration_is_one_number() {
    let later = (NOW + 100).to_string();
    for bad in [
        "",
        "soon",
        "-1",
        "+5",
        " 5",
        "1.5",
        "99999999999999999999999",
    ] {
        let code = code_of_edited(&|u| retag(u, "expiration", &[&[bad]])).await;
        assert_eq!(code, Some("bad_intent"), "{bad:?}");
    }
    let code = code_of_edited(&|u| retag(u, "expiration", &[&[]])).await;
    assert_eq!(code, Some("bad_intent"), "no value");
    let code = code_of_edited(&|u| retag(u, "expiration", &[&[&later], &[&later]])).await;
    assert_eq!(code, Some("bad_intent"), "two");
}

#[tokio::test]
async fn ar03_the_board_tag_names_a_board() {
    let value = format!("30302:{}:board", pubkey(MAINTAINER));
    let code = code_of_edited(&|u| retag(u, "board", &[&[&value]])).await;
    assert_eq!(code, Some("bad_intent"));
}

#[tokio::test]
async fn ar06_the_agent_is_not_a_person_even_without_a_row() {
    let world = World::new().await;
    world.forum.state().writers.push(pubkey(AGENT));
    world.forum.state().agents.clear();
    let responder = world.responder();
    let intent = intent_by(AGENT, NOW, &world.card(), &keep).await;
    let error = world.refused_unclaimed(&responder, &intent).await;
    assert_eq!(error.code(), "not_a_person");
}
