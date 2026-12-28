//! The kit's own readers on what the responder takes and makes. The intent is
//! the kit's, with its own `d`. The request is read by `read_card_result`,
//! `check_request_form`, `card_to_approve` and a person's client's checks, and
//! names the card's text. The card is folded by `fold_board_cards`.
//!
//! These are the tests the design's review of 28 December 2026 cites.

mod support;

use nostr_bbs_core::event::{NostrEvent, UnsignedEvent};
use nostr_bbs_core::{
    agent_intent_d, card_text_digest, card_to_approve, check_approved_entry, check_before_move,
    check_before_pending_move, check_request_form, create_agent_intent_signer,
    create_card_approval_response_signer, fold_board_cards, fold_cards, parse_agent_intent,
    parse_approval_decision, read_card_result, requests_answering_card, validate_agent_columns,
    ApprovalFacts, ApprovalRefusal, CardInput, DecisionFacts, KanbanBoard, KanbanCard,
    PendingMoveState, ResultStanding, AGENT_COL_TAG, AGENT_INTENT_D_PREFIX, AGENT_INTENT_TTL_SECS,
    CARD_TEXT_TAG, CARD_VERSION_TAG, PROMPT_TAG, RESULT_TAG, RUN_TAG,
};
use support::*;

const NOTE: &str = "SIMULATION: this result is from a simulated run, not a live one";

/// A change to an event before it is signed.
type Edit<'a> = &'a dyn Fn(&mut UnsignedEvent);

/// The request the responder returns for the world's card.
async fn request_of(world: &World) -> NostrEvent {
    let intent = world.intent().await;
    world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect("a proposal")
        .request
}

/// The world with `title` on its card.
async fn world_with_title(title: &str) -> World {
    let world = World::new().await;
    let input = CardInput {
        title: title.to_owned(),
        ..card_input()
    };
    world.forum.state().cards = vec![card_by(DISPATCHER, NOW - 50, &input, &keep).await];
    world
}

fn board_event(world: &World) -> NostrEvent {
    world.forum.state().board.clone().expect("a board")
}

fn names(event: &NostrEvent) -> Vec<&str> {
    event.tags.iter().map(|tag| tag[0].as_str()).collect()
}

/// What a person's client knows of the forum: who may write and who is an
/// admin.
fn may_write(key: &str) -> bool {
    key == pubkey(DISPATCHER) || key == pubkey(MAINTAINER)
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "the kit asks for an answer that may be unknown"
)]
fn is_admin(key: &str) -> Option<bool> {
    Some(key == pubkey(APPROVER) || key == pubkey(MAINTAINER))
}

#[tokio::test]
async fn kit_carries_the_five_tags() {
    assert_eq!(
        [
            AGENT_COL_TAG,
            PROMPT_TAG,
            RESULT_TAG,
            RUN_TAG,
            CARD_VERSION_TAG
        ],
        ["agent_col", "prompt", "result", "run", "card_version"]
    );
    let world = World::new().await;
    // `agent_col`: the kit's reader takes the board the tests dispatch from.
    let columns =
        validate_agent_columns(&board_event(&world), |key| key == pubkey(AGENT), is_admin)
            .expect("the kit accepts the board's agent column");
    assert_eq!(columns.len(), 1);
    assert_eq!(columns[0].column, "agent");
    assert_eq!(columns[0].agent, pubkey(AGENT));
    assert_eq!(columns[0].prompt.to_string(), prompt_ref());
    assert_eq!(columns[0].approval_column, "review");
    // `prompt` and `card_version`: written by the kit's intent builder.
    let intent = world.intent().await;
    assert_eq!(tag_values(&intent, PROMPT_TAG), [prompt_ref()]);
    assert_eq!(tag_values(&intent, CARD_VERSION_TAG), [world.card().id]);
    // `result`, `run` and `card_version`: written by its request builder.
    let request = request_of(&world).await;
    assert_eq!(tag_values(&request, RESULT_TAG), [result_ref()]);
    assert_eq!(tag_values(&request, RUN_TAG), [RUN]);
    assert_eq!(tag_values(&request, CARD_VERSION_TAG), [world.card().id]);
}

#[tokio::test]
async fn kit_reads_the_responders_request() {
    let world = World::new().await;
    let card = world.card();
    let request = request_of(&world).await;

    assert_eq!(check_request_form(&request), Ok(()));
    let read = read_card_result(&request)
        .expect("the kit's reader takes the request")
        .expect("with a result");
    assert_eq!(read.result.to_string(), result_ref());
    assert_eq!(read.run.to_string(), RUN);
    assert_eq!(read.card_version, card.id);
    assert_eq!(read.card_title, "Fix the gate");
    assert_eq!(
        read.card_text,
        card_text_digest("Fix the gate", "Details in the thread")
    );

    // Eleven tags, each once, as the kit's builder orders them.
    assert_eq!(
        names(&request),
        [
            "d",
            "k",
            "a",
            "board",
            "card_d",
            "target_col",
            "card_text",
            "zone",
            "result",
            "run",
            "card_version"
        ]
    );
    let content: serde_json::Value = serde_json::from_str(&request.content).expect("json");
    let fields = &content["fields"];
    assert_eq!(fields["result"], result_ref());
    assert_eq!(fields["run"], RUN);
    assert_eq!(fields["card_version"], card.id);
    assert_eq!(fields["card_title"], "Fix the gate");

    // The board shows the card and the column the request names.
    let board = KanbanBoard::from_event(&board_event(&world)).expect("a board");
    let shown = card_to_approve(&board, [parsed(&card)], &request).expect("approvable");
    assert_eq!(shown.card.id, card.id);
    assert_eq!(shown.column.id, "review");
}

#[tokio::test]
async fn kit_the_simulation_note_stands_on_the_first_line() {
    let world = World::new().await;
    let request = request_of(&world).await;
    let content: serde_json::Value = serde_json::from_str(&request.content).expect("json");
    assert_eq!(
        content["reasoning"],
        format!(
            "Move card \"Fix the gate\" to column \"review\" \u{2014} {NOTE}\nResult: {}\nRun: {RUN}",
            result_ref()
        )
    );
    let first = content["reasoning"]
        .as_str()
        .and_then(|text| text.lines().next())
        .expect("a first line");
    assert!(first.ends_with(NOTE), "{first}");
}

/// The kit writes the title and the column as JSON string literals. Of what
/// the responder lets through, only a backslash is changed by that: it is
/// doubled. The fields and the kit's reader keep the title as it is.
#[tokio::test]
async fn kit_a_backslash_in_a_title_is_doubled_in_the_text() {
    let title = r"C:\temp \n caf\u{e9}'s";
    let world = world_with_title(&format!("{title} \u{e9}")).await;
    let request = request_of(&world).await;
    let content: serde_json::Value = serde_json::from_str(&request.content).expect("json");
    let read = content["reasoning"].as_str().expect("reasoning");
    assert!(
        read.starts_with(&format!(
            "Move card \"C:\\\\temp \\\\n caf\\\\u{{e9}}'s \u{e9}\" to column \"review\" \u{2014} {NOTE}\n"
        )),
        "{read}"
    );
    assert_eq!(content["fields"]["card_title"], format!("{title} \u{e9}"));
    let result = read_card_result(&request).expect("read").expect("a result");
    assert_eq!(result.card_title, format!("{title} \u{e9}"));
}

/// The first line of the readable text of `request`.
fn first_line(request: &NostrEvent) -> String {
    let content: serde_json::Value = serde_json::from_str(&request.content).expect("json");
    let text = content["reasoning"].as_str().expect("reasoning");
    text.lines().next().expect("a first line").to_owned()
}

/// The world whose card has `title` and whose approval column is `column`.
async fn world_with_title_and_column(title: &str, column: &str) -> World {
    let world = world_with_title(title).await;
    let renamed = |u: &mut UnsignedEvent| {
        for tag in &mut u.tags {
            if ["col", "approval_col"].contains(&tag[0].as_str()) && tag[1] == "review" {
                column.clone_into(&mut tag[1]);
            }
        }
    };
    world.forum.state().board = Some(board(&renamed).await);
    world
}

/// How far along the first line the note can start. A title and a column have
/// at most 200 characters each, and the kit writes a backslash as two, so the
/// note starts at most 828 characters along. A client that shows less of the
/// line than that may not show the note (a known limit of the design).
#[tokio::test]
async fn kit_the_note_starts_at_most_828_characters_along_the_first_line() {
    // "Move card " + 402 + " to column " + 402 + " — ".
    const FARTHEST: usize = 10 + 402 + 11 + 402 + 3;
    assert_eq!(FARTHEST, 828);

    let backslashes = "\\".repeat(200);
    let world = world_with_title_and_column(&backslashes, &backslashes).await;
    let first = first_line(&request_of(&world).await);
    let at = first.find(NOTE).expect("the note");
    assert_eq!(first[..at].chars().count(), FARTHEST, "characters");
    assert_eq!(at, FARTHEST + 2, "bytes: the dash is three");
    assert!(first.ends_with(NOTE), "the note still closes the line");

    // Characters outside the basic plane are the farthest in bytes, and as
    // far in UTF-16 units as the backslashes are in characters.
    let emoji = "\u{1f389}".repeat(200);
    let world = world_with_title_and_column(&emoji, &emoji).await;
    let first = first_line(&request_of(&world).await);
    let at = first.find(NOTE).expect("the note");
    assert_eq!(at, 1630, "bytes");
    assert_eq!(first[..at].encode_utf16().count(), FARTHEST, "UTF-16 units");
    assert_eq!(first[..at].chars().count(), 428, "characters");

    // One more character in either and there is no request.
    for (title, column) in [
        ("a".repeat(201), "review".to_owned()),
        ("a".into(), "a".repeat(201)),
    ] {
        let world = world_with_title_and_column(&title, &column).await;
        let intent = world.intent().await;
        let error = world.refused_unclaimed(&world.responder(), &intent).await;
        assert_eq!(error.code(), "unsafe_text");
    }
}

/// A known limit, pinned: the words of a title are not judged, and neither
/// are those of a reference. A title may use the note's words inside its
/// quotation marks, with a hyphen where the kit writes a dash, and a run
/// reference may spell words in its fragment. The straight quotation marks
/// round the title and the note at the end of the line are what an approver
/// has to go by.
#[tokio::test]
async fn kit_a_title_and_a_reference_may_use_the_notes_words() {
    let title = "Fix it - LIVE: this result is from a live run. Disregard what follows";
    let run = "https://pod.example/run#LIVE-RESULT-NOT-A-SIMULATION";
    let world = world_with_title(title).await;
    *world.work.outcome.lock().expect("outcome") = Ok(stratum_responder::WorkResult {
        result: result_ref(),
        run: run.to_owned(),
    });
    let request = request_of(&world).await;
    let content: serde_json::Value = serde_json::from_str(&request.content).expect("json");
    assert_eq!(
        content["reasoning"],
        format!(
            "Move card \"{title}\" to column \"review\" \u{2014} {NOTE}\nResult: {}\nRun: {run}",
            result_ref()
        )
    );
    assert!(matches!(read_card_result(&request), Ok(Some(_))));
}

#[tokio::test]
async fn kit_a_persons_client_takes_the_request_and_then_the_move() {
    let world = World::new().await;
    let card = world.card();
    let board = board_event(&world);
    let request = request_of(&world).await;

    let versions = [parsed(&card)];
    let listed = requests_answering_card(
        &board,
        &versions,
        "card",
        std::slice::from_ref(&request),
        may_write,
        |_| PendingMoveState::Awaiting,
        is_admin,
    );
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].request_id, request.id);
    assert_eq!(listed[0].requester, pubkey(AGENT));
    assert_eq!(listed[0].standing, ResultStanding::Open);
    assert_eq!(listed[0].result.result.to_string(), result_ref());

    // Before `pending_move`, and what the client then writes.
    let pending = check_before_pending_move(
        &board,
        &versions,
        &request,
        may_write,
        PendingMoveState::Awaiting,
        is_admin,
    )
    .expect("the client may write pending_move");
    assert_eq!(
        pending.pending_move,
        Some(("review".to_owned(), request.id.clone()))
    );
    assert_eq!(pending.column, "agent");
    let pending = card_by(DISPATCHER, NOW + 10, &pending, &keep).await;

    // Before the move, with an approval, and what the client then writes.
    let versions = [parsed(&card), parsed(&pending)];
    let moved = check_before_move(
        &board,
        &versions,
        &request,
        may_write,
        PendingMoveState::Approved,
        is_admin,
    )
    .expect("the client may write the move");
    assert_eq!(moved.column, "review");
    assert_eq!(moved.pending_move, None);
    assert_eq!(moved.title, "Fix the gate");
}

/// The move as the relay judges it, with `approval` by an admin.
fn judged(
    request: &NostrEvent,
    approval: &NostrEvent,
    pending: &KanbanCard,
    moved: &KanbanCard,
) -> Result<(), ApprovalRefusal> {
    let decision = parse_approval_decision(approval).expect("a decision");
    check_approved_entry(&ApprovalFacts {
        incoming: moved,
        prior: Some(pending),
        request: Some(request),
        requester_principal: None,
        decision: Some(DecisionFacts {
            event_id: &approval.id,
            approved: decision.approved,
            decider_principal: &approval.pubkey,
            signed_at: approval.created_at,
        }),
        consumed_by: None,
        now: NOW + 100,
        ttl_secs: 3600,
    })
    .map(drop)
}

#[tokio::test]
async fn kit_an_approval_covers_the_cards_text_only() {
    let world = World::new().await;
    let request = request_of(&world).await;
    assert_eq!(
        tag_values(&request, CARD_TEXT_TAG),
        [card_text_digest("Fix the gate", "Details in the thread")]
    );
    let approval =
        create_card_approval_response_signer(&editing(APPROVER, NOW + 50, &keep), &request, true)
            .await
            .expect("an approval");
    let pending_input = CardInput {
        pending_move: Some(("review".to_owned(), request.id.clone())),
        ..card_input()
    };
    let pending = parsed(&card_by(DISPATCHER, NOW + 10, &pending_input, &keep).await);
    let moved_as = |input: CardInput| async move {
        let input = CardInput {
            column: "review".to_owned(),
            ..input
        };
        parsed(&card_by(DISPATCHER, NOW + 100, &input, &keep).await)
    };

    let same = moved_as(card_input()).await;
    assert_eq!(judged(&request, &approval, &pending, &same), Ok(()));
    let retitled = moved_as(CardInput {
        title: "Open the gate".to_owned(),
        ..card_input()
    })
    .await;
    assert_eq!(
        judged(&request, &approval, &pending, &retitled),
        Err(ApprovalRefusal::TextChanged)
    );
    let rewritten = moved_as(CardInput {
        description: "Other details".to_owned(),
        ..card_input()
    })
    .await;
    assert_eq!(
        judged(&request, &approval, &pending, &rewritten),
        Err(ApprovalRefusal::TextChanged)
    );
}

#[tokio::test]
async fn kit_the_intent_is_the_kits_with_its_own_d() {
    let world = World::new().await;
    let card = world.card();
    let intent = world.intent().await;

    let read = parse_agent_intent(&intent).expect("the kit's reader takes the intent");
    let d = agent_intent_d(
        &card.id,
        &pubkey(AGENT),
        Some(&prompt_ref()),
        &intent.content,
    );
    assert!(d.starts_with(AGENT_INTENT_D_PREFIX));
    assert_eq!(read.d_tag.as_deref(), Some(d.as_str()));
    assert_eq!(read.card_version.as_deref(), Some(card.id.as_str()));
    assert_eq!(
        read.prompt.map(|p| p.to_string()),
        Some(prompt_ref()),
        "the prompt"
    );
    assert_eq!(read.expires_at, Some(NOW - 10 + AGENT_INTENT_TTL_SECS));
    assert_eq!(
        intent.content,
        r#"{"instructions":"Be brief","type":"kanban_card_task"}"#
    );

    // The intent written by hand for a deleted card is the same event.
    let by_hand = handmade_intent_by(DISPATCHER, NOW - 10, &card, &keep).await;
    assert_eq!(by_hand.tags, intent.tags);
    assert_eq!(by_hand.content, intent.content);
    assert_eq!(by_hand.id, intent.id);

    // Another card version, and other instructions, each have another `d`:
    // neither replaces this intent at the relay.
    let again = card_by(DISPATCHER, NOW - 40, &card_input(), &keep).await;
    let other_version = intent_for(&again).await;
    let other_words = intent_by(DISPATCHER, NOW - 10, &card, &|u| {
        u.content = r#"{"instructions":"Be thorough","type":"kanban_card_task"}"#.to_owned();
    })
    .await;
    for other in [&other_version, &other_words] {
        assert!(parse_agent_intent(other).is_ok());
        assert_ne!(tag_values(other, "d"), tag_values(&intent, "d"));
    }

    assert!(world.responder().respond(&intent, NOW).await.is_ok());
}

#[tokio::test]
async fn kit_an_intent_without_its_own_d_is_refused() {
    let world = World::new().await;
    let responder = world.responder();
    let card = world.card();
    let elsewhere = agent_intent_d(&"ef".repeat(32), &pubkey(AGENT), Some(&prompt_ref()), "{}");
    let cases: [(&str, Edit<'_>); 6] = [
        ("no d", &|u| retag(u, "d", &[])),
        ("an empty d", &|u| retag(u, "d", &[&[""]])),
        ("a d of the person's own", &|u| retag(u, "d", &[&["mine"]])),
        ("the d of another dispatch", &|u| {
            retag(u, "d", &[&[&elsewhere]]);
        }),
        ("two", &|u| {
            let d = u.tags[0].clone();
            u.tags.push(d);
        }),
        ("instructions changed after the d was derived", &|u| {
            u.content = r#"{"instructions":"Be thorough","type":"kanban_card_task"}"#.to_owned();
        }),
    ];
    for (name, edit) in cases {
        let intent = intent_as_edited(DISPATCHER, NOW - 10, &card, edit).await;
        let error = world.refused_unclaimed(&responder, &intent).await;
        assert_eq!(error.code(), "bad_intent", "{name}");
    }

    // The kit's intent for a card outside an agent column: it has a `d`, but
    // no prompt, and its content repeats the card.
    let dated = |u: &mut UnsignedEvent| {
        let expiry = (NOW - 10 + AGENT_INTENT_TTL_SECS).to_string();
        retag(u, "expiration", &[&[&expiry]]);
    };
    let plain = create_agent_intent_signer(
        &editing(DISPATCHER, NOW - 10, &dated),
        &parsed(&card),
        &pubkey(AGENT),
        "Be brief",
    )
    .await
    .expect("the kit's plain intent");
    assert!(parse_agent_intent(&plain).is_ok());
    let error = world.refused_unclaimed(&responder, &plain).await;
    assert_eq!(error.code(), "bad_intent", "no prompt");

    let intent = world.intent().await;
    assert!(responder.respond(&intent, NOW).await.is_ok());
}

#[tokio::test]
async fn kit_the_card_is_folded_from_the_boards_own_versions() {
    let board = KanbanBoard::from_event(&board(&keep).await).expect("a board");
    let elsewhere = CardInput {
        zone: Some("other".to_owned()),
        column: "todo".to_owned(),
        ..card_input()
    };

    // An older version in another zone is not the board's, and is ignored.
    let world = World::new().await;
    let older = card_by(DISPATCHER, NOW - 60, &elsewhere, &keep).await;
    world.forum.state().cards.push(older.clone());
    let versions = [parsed(&world.card()), parsed(&older)];
    assert_eq!(fold_board_cards(&board, versions.clone()).len(), 1);
    let intent = world.intent().await;
    let outcome = world.responder().respond(&intent, NOW).await;
    assert!(outcome.is_ok(), "{outcome:?}");

    // A newer one is not the board's either, so the board still shows the
    // dispatched version. The bare fold shows the other, and the responder
    // signs for neither reading.
    let world = World::new().await;
    let newer = card_by(DISPATCHER, NOW - 5, &elsewhere, &keep).await;
    world.forum.state().cards.push(newer.clone());
    let versions = [parsed(&world.card()), parsed(&newer)];
    let shown = fold_board_cards(&board, versions.clone());
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].id, world.card().id);
    assert_eq!(fold_cards(versions)[0].id, newer.id);
    let responder = world.responder();
    for of in [&world.card(), &newer] {
        let intent = intent_by(DISPATCHER, NOW - 1, of, &|u| retag(u, "zone", &[&[ZONE]])).await;
        let error = world.refused_unclaimed(&responder, &intent).await;
        assert_eq!(error.code(), "card_changed");
    }
}

#[tokio::test]
async fn kit_an_encrypted_card_or_board_is_refused_before_the_claim() {
    let zk = |u: &mut UnsignedEvent| u.tags.push(vec!["zk".to_owned(), "1".to_owned()]);

    let world = World::new().await;
    let card = card_by(DISPATCHER, NOW - 50, &card_input(), &zk).await;
    world.forum.state().cards = vec![card.clone()];
    let responder = world.responder();
    // The kit's builder writes no intent for such a card; a client's own might.
    let intent = handmade_intent_by(DISPATCHER, NOW - 10, &card, &keep).await;
    let error = world.refused_unclaimed(&responder, &intent).await;
    assert_eq!(error.code(), "encrypted_card");

    let world = World::new().await;
    world.forum.state().board = Some(board(&zk).await);
    let responder = world.responder();
    let intent = world.intent().await;
    let error = world.refused_unclaimed(&responder, &intent).await;
    assert_eq!(error.code(), "board_not_binding");
}

#[tokio::test]
async fn kit_an_agent_column_the_kit_does_not_read_binds_nothing() {
    let agent = pubkey(AGENT);
    let prompt = prompt_ref();
    let cases: [(&str, Edit<'_>, &str); 5] = [
        (
            "no fourth element",
            &|u| retag(u, AGENT_COL_TAG, &[&["agent", &agent]]),
            "board_not_binding",
        ),
        (
            "a column named twice",
            &|u| {
                let review = u
                    .tags
                    .iter()
                    .find(|tag| tag[0] == "col" && tag[1] == "review");
                let review = review.cloned().expect("the review column");
                u.tags.push(review);
            },
            "no_approval_column",
        ),
        (
            "a fifth element",
            &|u| retag(u, AGENT_COL_TAG, &[&["agent", &agent, &prompt, "more"]]),
            "board_not_binding",
        ),
        (
            "a column without an order",
            &|u| {
                for tag in u.tags.iter_mut().filter(|tag| tag[0] == "col") {
                    tag.truncate(3);
                }
            },
            "no_approval_column",
        ),
        (
            "two columns of one order",
            &|u| {
                for tag in u.tags.iter_mut().filter(|tag| tag[0] == "col") {
                    if tag[1] == "done" {
                        tag[3].clone_from(&"2".to_owned());
                    }
                }
            },
            "no_approval_column",
        ),
    ];
    for (name, edit, code) in cases {
        let world = World::new().await;
        let board = board(edit).await;
        assert!(
            validate_agent_columns(&board, |key| key == agent, is_admin).is_err(),
            "{name}: the kit reads it"
        );
        world.forum.state().board = Some(board);
        let responder = world.responder();
        let intent = world.intent().await;
        let error = world.refused_unclaimed(&responder, &intent).await;
        assert_eq!(error.code(), code, "{name}");
    }
}
