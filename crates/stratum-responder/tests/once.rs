//! Once only: AR14 to AR17.

mod support;

use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use stratum_responder::{ActivationError, Responder, WorkFailed};
use support::*;

#[tokio::test]
async fn ar14_the_claim_is_on_disk_before_the_worker_runs() {
    // So that the file's mode is the responder's doing, not the shell's.
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
    let world = World::new().await;
    let path = world.state_file();
    let responder = world.responder();
    let intent = world.intent().await;
    let (id, file) = (intent.id.clone(), path.clone());
    world.work.then(move |_| {
        let rows: i64 = rusqlite::Connection::open(file)
            .expect("state file")
            .query_row(
                "SELECT count(*) FROM dispatch WHERE intent = ?1 AND request IS NULL",
                [id],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(rows, 1, "the claim");
    });
    responder.respond(&intent, NOW).await.expect("a proposal");
    let mode = std::fs::metadata(&path)
        .expect("state file")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "private");
}

#[tokio::test]
async fn ar14_a_finished_intent_gets_the_same_event_again() {
    let world = World::new().await;
    let intent = world.intent().await;
    let first = {
        let responder = world.responder();
        let first = responder.respond(&intent, NOW).await.expect("a proposal");
        let again = responder.respond(&intent, NOW).await.expect("again");
        assert_eq!(bytes(&first), bytes(&again));
        first
    };
    // After a restart, long past the intent's age, with the card moved on and
    // the prompt gone.
    world.forum.state().cards.clear();
    world.forum.state().board = None;
    *world.prompts.0.lock().expect("prompt") = Err(stratum_responder::LookupError("gone".into()));
    let again = world
        .responder()
        .respond(&intent, NOW + 1_000_000)
        .await
        .expect("again");
    assert_eq!(bytes(&first), bytes(&again));
    assert_eq!(world.work.count(), 1, "ran again");
    assert_eq!(world.signatures(), 1, "signed again");
}

/// Puts `request` in the place of the stored request of every finished
/// intent, as a state file written by another version would hold it.
fn store(world: &World, request: &nostr_bbs_core::event::NostrEvent) {
    let file = rusqlite::Connection::open(world.state_file()).expect("the state file");
    let changed = file
        .execute(
            "UPDATE dispatch SET request = ?1 WHERE request IS NOT NULL",
            [serde_json::to_string(request).expect("json")],
        )
        .expect("an update");
    assert_eq!(changed, 1, "one finished intent");
}

/// A state file from before the kit's result request holds a request in the
/// form the responder then wrote: the kit's plain request, a sentence of the
/// responder's own, and three tags added to it. The kit's reader shows no
/// result from it, so a repeat is not answered with it.
#[tokio::test]
async fn ar14_a_stored_request_of_another_form_is_not_handed_out() {
    let world = World::new().await;
    let intent = world.intent().await;
    let stored = world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect("a proposal")
        .request;
    assert!(matches!(
        nostr_bbs_core::read_card_result(&stored),
        Ok(Some(_))
    ));

    let card = world.card();
    let added = |u: &mut nostr_bbs_core::event::UnsignedEvent| {
        for (name, value) in [
            ("result", &result_ref()),
            ("run", &RUN.to_owned()),
            ("card_version", &card.id),
        ] {
            u.tags.push(vec![name.to_owned(), value.clone()]);
        }
    };
    let sentence = format!("SIMULATION. Result: {}. Run record: {RUN}", result_ref());
    let old = nostr_bbs_core::create_card_approval_request_signer(
        &editing(AGENT, NOW, &added),
        &parsed(&card),
        "review",
        &sentence,
    )
    .await
    .expect("a request in the old form");
    // A request with the note and the kit's form whose tags name no result,
    // and an event of another kind with the stored request's tags and text.
    let mut no_result = stored.clone();
    no_result.tags.retain(|tag| tag[0] != "result");
    let mut other_kind = stored.clone();
    other_kind.kind = 1;

    for (case, request) in [
        ("old form", &old),
        ("no result", &no_result),
        ("kind 1", &other_kind),
    ] {
        store(&world, request);
        let error = world
            .responder()
            .respond(&intent, NOW)
            .await
            .expect_err(case);
        assert_eq!(error.code(), "signer_refused", "{case}");
        assert_eq!(
            error.to_string(),
            "the signer refused: the request is not a result request with the simulation note",
            "{case}"
        );
        assert!(
            error.spent && error.stored && !error.is_retryable(),
            "{case}"
        );
    }
    assert_eq!(world.work.count(), 1, "ran again");
    assert_eq!(world.signatures(), 1, "signed again");

    // The request the responder wrote is still answered with.
    store(&world, &stored);
    let again = world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect("again");
    assert_eq!(again.request.id, stored.id);
}

#[tokio::test]
async fn ar14_a_repeat_checks_the_gates_and_the_agent_first() {
    type Disturb = fn(&mut ForumState);
    let cases: [(&str, Disturb); 6] = [
        ("gates_not_enforcing", |f| {
            f.gates.kanban_approval = stratum_responder::Gate::Unknown;
        }),
        ("agent_not_active", |f| {
            f.agents.values_mut().for_each(|r| r.active = false);
        }),
        ("agent_not_active", |f| f.agents.clear()),
        ("agent_not_bound", |f| {
            f.agents.values_mut().for_each(|r| r.panel_address = None);
        }),
        ("agent_is_admin", |f| f.admins.push(pubkey(AGENT))),
        ("unavailable", |f| f.down = Some("is_admin")),
    ];
    for (code, disturb) in cases {
        let world = World::new().await;
        let responder = world.responder();
        let intent = world.intent().await;
        responder.respond(&intent, NOW).await.expect("a proposal");
        disturb(&mut world.forum.state());
        let error = responder.respond(&intent, NOW).await.expect_err(code);
        assert_eq!(error.code(), code);
        assert_eq!(world.signatures(), 1, "{code}: signed again");
    }
}

#[tokio::test]
async fn ar14_a_failed_run_stays_claimed_with_its_reason() {
    let world = World::new().await;
    let responder = world.responder();
    let intent = world.intent().await;
    let good = world.work.outcome.lock().expect("outcome").clone();
    *world.work.outcome.lock().expect("outcome") = Err(WorkFailed("out of memory".into()));
    let first = responder.respond(&intent, NOW).await.expect_err("failed");
    assert_eq!(first.code(), "worker_failed");
    assert!(first.spent && !first.is_retryable(), "spent");

    *world.work.outcome.lock().expect("outcome") = good;
    let again = responder.respond(&intent, NOW).await.expect_err("spent");
    assert_eq!(again.code(), "claim_spent");
    assert_eq!(
        again.refusal,
        stratum_responder::Refusal::ClaimSpent("worker_failed".into())
    );
    assert_eq!(world.work.count(), 1, "ran again");
    assert_eq!(world.signatures(), 0, "signed");
}

#[tokio::test]
async fn ar15_one_dispatch_for_a_card_version() {
    let world = World::new().await;
    let responder = world.responder();
    let card = world.card();
    let first = intent_for(&card).await;
    let second = intent_by(MAINTAINER, NOW - 5, &card, &keep).await;
    responder.respond(&first, NOW).await.expect("a proposal");
    let error = responder.respond(&second, NOW).await.expect_err("refused");
    assert_eq!(error.code(), "already_dispatched");
    assert!(!error.spent, "the second intent was never claimed");
    assert_eq!(world.work.count(), 1, "ran twice");
    assert_eq!(world.signatures(), 1, "signed twice");

    let newer = card_by(DISPATCHER, NOW - 1, &card_input(), &keep).await;
    world.forum.state().cards.push(newer.clone());
    // Same date and text as the first: the version alone tells them apart.
    let third = intent_for(&newer).await;
    responder.respond(&third, NOW).await.expect("a new version");
    assert_eq!(world.work.count(), 2);
}

#[tokio::test]
async fn ar16_a_run_that_stopped_is_never_retried() {
    let world = World::new().await;
    let intent = world.intent().await;
    *world.work.hang.lock().expect("hang") = true;
    {
        let responder = world.responder();
        let call = responder.respond(&intent, NOW);
        let stopped = tokio::time::timeout(Duration::from_millis(50), call).await;
        assert!(stopped.is_err(), "the call was meant to be dropped");
        // The same responder, after its own call was dropped.
        let error = responder.respond(&intent, NOW).await.expect_err("stopped");
        assert_eq!(error.code(), "interrupted");
    }
    *world.work.hang.lock().expect("hang") = false;
    // And a later process.
    let error = world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect_err("stopped");
    assert_eq!(error.code(), "interrupted");
    assert!(error.spent);
    assert_eq!(world.work.count(), 1, "retried");
    assert_eq!(world.signatures(), 0, "signed");
}

#[tokio::test]
async fn ar17_two_calls_at_once_run_the_worker_once() {
    let world = World::new().await;
    let responder = world.responder();
    let intent = world.intent().await;
    let (a, b) = tokio::join!(
        responder.respond(&intent, NOW),
        responder.respond(&intent, NOW)
    );
    let (proposal, error) = match (a, b) {
        (Ok(p), Err(e)) | (Err(e), Ok(p)) => (p, e),
        other => panic!("one of each, not {other:?}"),
    };
    assert_eq!(error.code(), "in_progress");
    assert_eq!(world.work.count(), 1, "ran twice");
    assert_eq!(world.signatures(), 1, "signed twice");
    let later = responder.respond(&intent, NOW).await.expect("finished");
    assert_eq!(bytes(&proposal), bytes(&later));
}

#[tokio::test]
async fn ar17_one_responder_has_the_state_file_at_a_time() {
    let world = World::new().await;
    let held = world.responder();
    let second = |path: &std::path::Path| {
        Responder::new(
            config(),
            path,
            world.forum.clone(),
            world.prompts.clone(),
            world.work.clone(),
            world.signing.clone(),
        )
    };
    let refused = second(&world.state_file()).expect_err("in use");
    assert!(
        matches!(refused, ActivationError::StateInUse(_)),
        "{refused}"
    );
    let link = world.dir.path().join("link.sqlite");
    std::os::unix::fs::symlink(world.state_file(), &link).expect("link");
    let refused = second(&link).expect_err("in use by another name");
    assert_eq!(refused.code(), "state_in_use");
    drop(held);
    assert!(second(&world.state_file()).is_ok());
}
