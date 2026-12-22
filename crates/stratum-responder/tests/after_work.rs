//! After the work: AR18 to AR22.

mod support;

use nostr_bbs_core::event::verify_event_strict;
use nostr_bbs_core::governance::{validate_governance_event, KIND_ACTION_REQUEST};
use nostr_bbs_core::{
    card_coord, is_kanban_approval_d, is_kanban_approval_request, kanban_namespace_refusal,
};
use stratum_responder::{Error, WorkResult};
use support::*;

/// The error of a dispatch in which `during` happens while the worker runs.
async fn disturbed(during: impl FnOnce(&Forum) + Send + 'static) -> (Error, World) {
    let world = World::new().await;
    let responder = world.responder();
    let intent = world.intent().await;
    world.work.then(during);
    let error = responder.respond(&intent, NOW).await.expect_err("refused");
    assert_eq!(world.work.count(), 1, "{error}: the work was done");
    assert_eq!(world.signatures(), 0, "{error}: signed");
    assert!(error.spent, "{error}: the claim is spent");
    let again = responder.respond(&intent, NOW).await.expect_err("spent");
    assert_eq!(world.work.count(), 1, "{again}: ran again");
    drop(responder);
    (error, world)
}

#[tokio::test]
async fn ar18_what_changes_during_the_work_signs_nothing() {
    type Change = fn(&mut ForumState);
    let cases: [(&str, Change); 9] = [
        ("agent_not_active", |f| {
            f.agents.values_mut().for_each(|r| r.active = false);
        }),
        ("agent_not_bound", |f| {
            f.agents.values_mut().for_each(|r| r.panel_address = None);
        }),
        ("agent_is_admin", |f| f.admins.push(pubkey(AGENT))),
        ("not_a_person", |f| {
            f.agents.insert(pubkey(DISPATCHER), row());
        }),
        ("not_permitted", |f| f.writers.clear()),
        ("gates_not_enforcing", |f| {
            f.gates.panel_binding = stratum_responder::Gate::NotEnforcing;
        }),
        ("board_not_binding", |f| f.board = None),
        ("card_changed", |f| f.cards.clear()),
        ("unavailable", |f| f.down = Some("cards")),
    ];
    for (code, change) in cases {
        let (error, _) = disturbed(move |forum| change(&mut forum.state())).await;
        assert_eq!(error.code(), code);
        assert!(!error.is_retryable(), "{code}");
    }
}

#[tokio::test]
async fn ar18_another_version_that_still_passes_signs_nothing() {
    // The same board republished, and the same card saved again.
    let board = board_by(MAINTAINER, NOW - 1, &keep).await;
    let (error, _) = disturbed(move |forum| forum.state().board = Some(board)).await;
    assert_eq!(error.code(), "board_changed");
    let card = card_by(DISPATCHER, NOW - 1, &card_input(), &keep).await;
    let (error, _) = disturbed(move |forum| forum.state().cards.push(card)).await;
    assert_eq!(error.code(), "card_changed");
}

#[tokio::test]
async fn ar19_the_references_have_one_form() {
    let digest = "ab".repeat(32);
    let good = result_ref();
    let long = |prefix: &str, suffix: &str, total: usize| {
        format!(
            "{prefix}{}{suffix}",
            "a".repeat(total - prefix.len() - suffix.len())
        )
    };
    let fragment = format!("#sha256={digest}");
    let bad_results = [
        String::new(),
        "https://pod.example/r".to_owned(),
        format!("http://pod.example/r{fragment}"),
        format!("https://pod.example/r#sha256={}", "AB".repeat(32)),
        format!("https://pod.example/r#sha256={}", &digest[1..]),
        format!("{good}0"),
        format!("https://pod.example/r\n{fragment}"),
        format!("https://pod.example/\u{202e}{fragment}"),
        format!("https://pod.example/é{fragment}"),
        long("https://pod.example/", &fragment, 513),
    ];
    let bad_runs = [
        String::new(),
        "http://pod.example/run".to_owned(),
        "pod.example/run".to_owned(),
        "https://".to_owned(),
        "https://pod.example/a b".to_owned(),
        "https://pod.example/\u{7f}".to_owned(),
        long("https://pod.example/", "", 513),
    ];
    let cases = bad_results
        .into_iter()
        .map(|r| (r, RUN.to_owned()))
        .chain(bad_runs.into_iter().map(|r| (good.clone(), r)));
    for (result, run) in cases {
        let world = World::new().await;
        *world.work.outcome.lock().expect("outcome") = Ok(WorkResult {
            result: result.clone(),
            run: run.clone(),
        });
        let intent = world.intent().await;
        let error = world
            .responder()
            .respond(&intent, NOW)
            .await
            .expect_err("refused");
        assert_eq!(error.code(), "bad_result", "{result:?} {run:?}");
        assert_eq!(world.signatures(), 0, "{result:?} {run:?}: signed");
        assert!(error.spent);
    }
    let world = World::new().await;
    *world.work.outcome.lock().expect("outcome") = Ok(WorkResult {
        result: long("https://pod.example/", &fragment, 512),
        run: long("https://pod.example/", "", 512),
    });
    let intent = world.intent().await;
    let outcome = world.responder().respond(&intent, NOW).await;
    assert!(outcome.is_ok(), "512 bytes each: {outcome:?}");
}

#[tokio::test]
async fn ar20_only_the_event_asked_for_is_returned() {
    for (answer, reason) in [
        (Answer::Refuses, "policy forbids this kind"),
        (Answer::OtherKind, "the answer is of another kind"),
        (Answer::OtherTags, "the answer has other tags"),
        (Answer::OtherContent, "the answer has other content"),
        (Answer::OtherAuthor, "the answer is by another author"),
        (Answer::BadSignature, "the answer does not verify"),
        (Answer::Earlier, "the answer is dated earlier than asked"),
    ] {
        let world = World::new().await;
        world.answers(answer);
        let intent = world.intent().await;
        let responder = world.responder();
        let error = responder.respond(&intent, NOW).await.expect_err("refused");
        assert_eq!(
            error.refusal,
            stratum_responder::Refusal::SignerRefused(reason.to_owned()),
            "{answer:?}"
        );
        assert_eq!(error.code(), "signer_refused");
        assert!(error.spent);
        world.answers(Answer::Honest);
        let again = responder.respond(&intent, NOW).await.expect_err("spent");
        assert_eq!(again.code(), "claim_spent", "{answer:?}");
    }
}

#[tokio::test]
async fn ar20_a_later_date_is_accepted() {
    let world = World::new().await;
    world.answers(Answer::Later);
    let intent = world.intent().await;
    let proposal = world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect("a proposal");
    assert_eq!(proposal.request.created_at, NOW + 30);
}

#[tokio::test]
async fn ar22_the_request_names_the_card_the_result_and_the_version() {
    let world = World::new().await;
    let card = world.card();
    let intent = world.intent().await;
    let request = world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect("a proposal")
        .request;
    assert_eq!(request.kind, KIND_ACTION_REQUEST);
    assert_eq!(request.pubkey, pubkey(AGENT));
    assert_eq!(request.created_at, NOW);
    assert!(verify_event_strict(&request).is_ok());
    assert!(validate_governance_event(&request).is_ok());
    assert!(is_kanban_approval_request(&request));
    assert_eq!(kanban_namespace_refusal(&request), None);
    assert!(is_kanban_approval_d(tag_values(&request, "d")[0]));
    for (name, value) in [
        ("a", card_coord(&pubkey(DISPATCHER), "card")),
        ("board", coordinate()),
        ("card_d", "card".to_owned()),
        ("target_col", "review".to_owned()),
        ("zone", ZONE.to_owned()),
        ("result", result_ref()),
        ("run", RUN.to_owned()),
        ("card_version", card.id.clone()),
    ] {
        assert_eq!(tag_values(&request, name), [value], "{name}");
    }
    let content: serde_json::Value = serde_json::from_str(&request.content).expect("json");
    let read = content["reasoning"].as_str().expect("reasoning");
    assert!(read.contains("SIMULATION"), "{read}");
    assert!(read.contains(&result_ref()), "{read}");
    assert_eq!(
        world.signing.asked.lock().expect("asked").as_slice(),
        [31402]
    );

    let task = world.work.tasks.lock().expect("tasks")[0].clone();
    assert_eq!(task.intent_id, intent.id);
    assert_eq!(task.instructions, "Be brief");
    assert_eq!(task.prompt, PROMPT);
    assert_eq!(task.title, "Fix the gate");
}

#[tokio::test]
async fn ar27_standing_is_checked_again_after_the_signature() {
    type Change = fn(&mut ForumState);
    let cases: [(&str, Change); 4] = [
        ("agent_not_active", |f| {
            f.agents.values_mut().for_each(|r| r.active = false);
        }),
        ("gates_not_enforcing", |f| {
            f.gates.kanban_approval = stratum_responder::Gate::NotEnforcing;
        }),
        ("agent_is_admin", |f| f.admins.push(pubkey(AGENT))),
        ("unavailable", |f| f.down = Some("gates")),
    ];
    for (code, change) in cases {
        let world = World::new().await;
        let responder = world.responder();
        let intent = world.intent().await;
        let forum = world.forum.clone();
        *world.signing.waiting.lock().expect("waiting") =
            Some(Box::new(move || change(&mut forum.state())));
        let error = responder.respond(&intent, NOW).await.expect_err(code);
        assert_eq!(error.code(), code);
        assert!(error.spent, "{code}: spent");
        assert_eq!(error.is_retryable(), code == "unavailable", "{code}");
        assert_eq!(world.signatures(), 1, "{code}: it was signed");

        // The claim is finished: once all is well again, AR14 answers.
        {
            let mut forum = world.forum.state();
            forum.gates = enforcing();
            forum.agents.insert(pubkey(AGENT), row());
            forum.admins.retain(|a| *a != pubkey(AGENT));
            forum.down = None;
        }
        let proposal = responder.respond(&intent, NOW).await.expect("stored");
        assert_eq!(proposal.request.pubkey, pubkey(AGENT), "{code}");
        assert_eq!(world.work.count(), 1, "{code}: ran again");
        assert_eq!(world.signatures(), 1, "{code}: signed again");
    }
}

/// The request the state file holds.
fn stored(world: &World) -> String {
    rusqlite::Connection::open(world.state_file())
        .expect("state file")
        .query_row("SELECT request FROM dispatch", [], |row| row.get(0))
        .expect("a stored request")
}

#[tokio::test]
async fn ar27_a_lookup_failing_after_the_request_is_stored_is_retryable() {
    for down in ["gates", "agent", "is_admin"] {
        let world = World::new().await;
        let responder = world.responder();
        let intent = world.intent().await;
        let forum = world.forum.clone();
        *world.signing.waiting.lock().expect("waiting") =
            Some(Box::new(move || forum.state().down = Some(down)));
        let error = responder.respond(&intent, NOW).await.expect_err(down);
        assert_eq!(error.code(), "unavailable", "{down}");
        assert!(error.spent, "{down}: spent");
        assert!(error.is_retryable(), "{down}: retryable");

        world.forum.state().down = None;
        let proposal = responder.respond(&intent, NOW).await.expect("stored");
        let request = serde_json::to_string(&proposal.request).expect("json");
        assert_eq!(request, stored(&world), "{down}");
        assert_eq!(world.signatures(), 1, "{down}: signed again");
    }
}

#[tokio::test]
async fn ar14_a_lookup_failing_on_a_repeat_is_retryable() {
    for down in ["agent", "is_admin"] {
        let world = World::new().await;
        let responder = world.responder();
        let intent = world.intent().await;
        let first = responder.respond(&intent, NOW).await.expect("a proposal");
        world.forum.state().down = Some(down);
        let error = responder.respond(&intent, NOW).await.expect_err(down);
        assert_eq!(error.code(), "unavailable", "{down}");
        assert!(error.spent, "{down}: spent");
        assert!(error.is_retryable(), "{down}: retryable");

        world.forum.state().down = None;
        let again = responder.respond(&intent, NOW).await.expect("stored");
        assert_eq!(bytes(&first), bytes(&again), "{down}");
        assert_eq!(world.signatures(), 1, "{down}: signed again");
    }
}

#[tokio::test]
async fn ar18_a_lookup_failing_during_the_work_is_not_retryable() {
    for down in ["gates", "agent", "is_admin", "may_write", "board", "cards"] {
        let (error, _) = disturbed(move |forum| forum.state().down = Some(down)).await;
        assert_eq!(error.code(), "unavailable", "{down}");
        assert!(!error.is_retryable(), "{down}");
    }
}

#[tokio::test]
async fn ar19_a_reference_names_one_host() {
    let digest = "ab".repeat(32);
    for bad in [
        "https://pod.example@evil.example/x",
        "https://pod.example:pw@evil.example/x",
        "https://@evil.example/x",
        "https://evil.example\\@pod.example/x",
        "https:///evil.example/x",
        "https://evil.example\\.pod.example/x",
    ] {
        for (result, run) in [
            (format!("{bad}#sha256={digest}"), RUN.to_owned()),
            (result_ref(), bad.to_owned()),
        ] {
            let world = World::new().await;
            *world.work.outcome.lock().expect("outcome") = Ok(WorkResult { result, run });
            let intent = world.intent().await;
            let outcome = world.responder().respond(&intent, NOW).await;
            assert_eq!(outcome.err().map(|e| e.code()), Some("bad_result"), "{bad}");
        }
    }
    // An `@` after the authority is only part of the address.
    let world = World::new().await;
    *world.work.outcome.lock().expect("outcome") = Ok(WorkResult {
        result: result_ref(),
        run: "https://pod.example/@alice?by=a@b".to_owned(),
    });
    let intent = world.intent().await;
    let outcome = world.responder().respond(&intent, NOW).await;
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[tokio::test]
async fn ar20_a_date_over_seven_days_ahead_is_refused() {
    const WEEK: u64 = 7 * 24 * 60 * 60;
    for (secs, expected) in [(WEEK, None), (WEEK + 1, Some("signer_refused"))] {
        let world = World::new().await;
        world.answers(Answer::Delayed(secs));
        let intent = world.intent().await;
        let outcome = world.responder().respond(&intent, NOW).await;
        assert_eq!(outcome.err().map(|e| e.code()), expected, "{secs}");
    }
}

#[tokio::test]
async fn ar20_reasons_are_cut_to_500_characters() {
    let long = "\u{1f389}".repeat(501);
    let kept = "\u{1f389}".repeat(500);

    let world = World::new().await;
    *world.work.outcome.lock().expect("outcome") = Err(stratum_responder::WorkFailed(long.clone()));
    let intent = world.intent().await;
    let error = world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect_err("failed");
    assert_eq!(
        error.refusal,
        stratum_responder::Refusal::WorkerFailed(kept.clone())
    );

    let world = World::new().await;
    *world.signing.reason.lock().expect("reason") = long;
    world.answers(Answer::Refuses);
    let intent = world.intent().await;
    let error = world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect_err("refused");
    assert_eq!(
        error.refusal,
        stratum_responder::Refusal::SignerRefused(kept)
    );
}

#[tokio::test]
async fn ar18_a_signer_key_changed_during_the_work_is_not_asked() {
    let world = World::new().await;
    let responder = world.responder();
    let intent = world.intent().await;
    let key = std::sync::Arc::clone(&world.signing.key);
    world
        .work
        .then(move |_| *key.lock().expect("key") = SECOND_AGENT);
    let error = responder.respond(&intent, NOW).await.expect_err("refused");
    assert_eq!(error.code(), "wrong_target");
    assert_eq!(world.signatures(), 0, "asked");
}

fn demote(forum: &Forum) {
    forum.state().admins.retain(|a| *a != pubkey(MAINTAINER));
}

#[tokio::test]
async fn ar18_an_author_no_longer_an_admin_after_the_work_is_refused() {
    let world = World::new().await;
    world.work.then(demote);
    let intent = world.intent().await;
    let error = world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect_err("refused");
    assert_eq!(error.code(), "board_not_binding");
    assert!(error.spent && !error.stored);
    assert_eq!(world.signatures(), 0, "asked");
}

#[tokio::test]
async fn ar27_an_author_no_longer_an_admin_after_the_signature_is_refused() {
    let world = World::new().await;
    let responder = world.responder();
    let intent = world.intent().await;
    let forum = world.forum.clone();
    *world.signing.waiting.lock().expect("waiting") = Some(Box::new(move || demote(&forum)));
    let error = responder.respond(&intent, NOW).await.expect_err("withheld");
    assert_eq!(error.code(), "board_not_binding");
    assert!(error.spent && error.stored && !error.is_retryable());

    // A repeat asks again.
    let error = responder.respond(&intent, NOW).await.expect_err("repeat");
    assert_eq!(error.code(), "board_not_binding");
    world.forum.state().admins.push(pubkey(MAINTAINER));
    responder
        .respond(&intent, NOW)
        .await
        .expect("an admin again");
    assert_eq!(world.signatures(), 1, "signed again");
}

#[tokio::test]
async fn ar27_an_unknown_author_after_the_signature_is_retryable() {
    let world = World::new().await;
    let responder = world.responder();
    let intent = world.intent().await;
    let forum = world.forum.clone();
    *world.signing.waiting.lock().expect("waiting") =
        Some(Box::new(move || forum.state().down = Some("author")));
    for call in ["first", "repeat"] {
        let error = responder.respond(&intent, NOW).await.expect_err(call);
        assert_eq!(error.code(), "unavailable", "{call}");
        assert!(error.spent && error.is_retryable(), "{call}");
    }
    world.forum.state().down = None;
    responder.respond(&intent, NOW).await.expect("stored");
    assert_eq!(world.signatures(), 1, "signed again");
}
