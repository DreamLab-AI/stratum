//! The round trip, judged by the forum's own rule: AR23, AR24 and AR26.

mod support;

use nostr_bbs_core::event::NostrEvent;
use nostr_bbs_core::{
    check_approved_entry, create_card_approval_response_signer, entry_requires_approval,
    evaluate_pending_move, fold_cards, parse_approval_decision, ApprovalFacts, ApprovalRefusal,
    ApprovedEntry, CardInput, DecisionFacts, KanbanBoard, KanbanCard, PendingMoveState,
    KIND_KANBAN_CARD,
};
use support::*;

const TTL: u64 = 7 * 24 * 60 * 60;

#[derive(PartialEq)]
enum Vote {
    Approve,
    Reject,
}

struct Trip {
    board: KanbanBoard,
    request: NostrEvent,
    /// The version a person's client writes with `pending_move`.
    pending: KanbanCard,
    /// The move that same client then asks for.
    moved: KanbanCard,
}

/// Dispatch, then what a person's client writes, both with the kit's builder.
async fn trip(world: &World) -> Trip {
    let intent = world.intent().await;
    let request = world
        .responder()
        .respond(&intent, NOW)
        .await
        .expect("a proposal")
        .request;
    let board = world.forum.state().board.clone().expect("board");
    let board = KanbanBoard::from_event(&board).expect("board");
    let pending_input = CardInput {
        pending_move: Some(("review".to_owned(), request.id.clone())),
        ..card_input()
    };
    let pending = card_by(DISPATCHER, NOW + 10, &pending_input, &keep).await;
    let move_input = CardInput {
        column: "review".to_owned(),
        ..card_input()
    };
    let moved = card_by(DISPATCHER, NOW + 100, &move_input, &keep).await;
    Trip {
        board,
        request,
        pending: parsed(&pending),
        moved: parsed(&moved),
    }
}

async fn decide(by: u8, request: &NostrEvent, answer: Vote) -> NostrEvent {
    let approve = answer == Vote::Approve;
    create_card_approval_response_signer(&editing(by, NOW + 50, &keep), request, approve)
        .await
        .expect("a decision")
}

/// The move as the relay judges it: decisions by admins that cite this
/// request, and what has already spent it.
fn judge(
    trip: &Trip,
    decisions: &[NostrEvent],
    admins: &[String],
    consumed_by: Option<&str>,
    now: u64,
) -> Result<ApprovedEntry, ApprovalRefusal> {
    let decision = decisions
        .iter()
        .filter(|d| admins.contains(&d.pubkey))
        .filter_map(|d| parse_approval_decision(d).map(|p| (d, p)))
        .find(|(_, p)| p.request_id == trip.request.id);
    check_approved_entry(&ApprovalFacts {
        incoming: &trip.moved,
        prior: Some(&trip.pending),
        request: Some(&trip.request),
        requester_principal: None,
        decision: decision.as_ref().map(|(event, parsed)| DecisionFacts {
            event_id: &event.id,
            approved: parsed.approved,
            decider_principal: &event.pubkey,
            signed_at: event.created_at,
        }),
        consumed_by,
        now,
        ttl_secs: TTL,
    })
}

#[tokio::test]
async fn ar23_an_approved_move_is_admitted_once() {
    let world = World::new().await;
    let trip = trip(&world).await;
    assert!(
        entry_requires_approval(Some(&trip.board), Some(&trip.pending), &trip.moved),
        "the move is gated"
    );
    let approval = decide(APPROVER, &trip.request, Vote::Approve).await;
    let admins = [pubkey(APPROVER)];
    assert_eq!(
        evaluate_pending_move(
            &trip.pending,
            Some(&trip.request),
            std::slice::from_ref(&approval),
            |k| k == pubkey(APPROVER)
        ),
        Some(PendingMoveState::Approved)
    );
    let entry = judge(
        &trip,
        std::slice::from_ref(&approval),
        &admins,
        None,
        NOW + 100,
    )
    .expect("admitted");
    assert_eq!(entry.request_id, trip.request.id);
    assert_eq!(entry.decision_id, approval.id);
    assert_eq!(entry.target_col, "review");

    // A second use: another card version claims the spent approval.
    let again = judge(
        &trip,
        std::slice::from_ref(&approval),
        &admins,
        Some(&"ee".repeat(32)),
        NOW + 200,
    );
    assert_eq!(again, Err(ApprovalRefusal::Consumed));
}

#[tokio::test]
async fn ar24_without_a_good_approval_the_card_stays() {
    let world = World::new().await;
    let trip = trip(&world).await;
    let admins = [pubkey(APPROVER), pubkey(AGENT)];
    let judged = |decisions: &[NostrEvent], now| judge(&trip, decisions, &admins, None, now);

    let rejection = decide(APPROVER, &trip.request, Vote::Reject).await;
    assert_eq!(
        judged(&[rejection], NOW + 100),
        Err(ApprovalRefusal::Denied)
    );
    assert_eq!(judged(&[], NOW + 100), Err(ApprovalRefusal::Undecided));
    let own = decide(AGENT, &trip.request, Vote::Approve).await;
    assert_eq!(judged(&[own], NOW + 100), Err(ApprovalRefusal::SelfReview));
    let approval = decide(APPROVER, &trip.request, Vote::Approve).await;
    assert_eq!(
        judged(std::slice::from_ref(&approval), NOW + 51 + TTL),
        Err(ApprovalRefusal::Expired)
    );

    // An approval of another request: a second dispatch of another state file.
    let intent = world.intent().await;
    let other = world
        .open(&world.dir.path().join("other.sqlite"))
        .respond(&intent, NOW)
        .await
        .expect("another proposal")
        .request;
    assert_ne!(other.id, trip.request.id);
    let elsewhere = decide(APPROVER, &other, Vote::Approve).await;
    assert_eq!(
        judged(&[elsewhere], NOW + 100),
        Err(ApprovalRefusal::Undecided)
    );
}

#[tokio::test]
async fn ar26_the_agent_writes_no_card() {
    let world = World::new().await;
    let trip = trip(&world).await;
    assert_ne!(trip.request.kind, KIND_KANBAN_CARD);
    assert_eq!(
        world.signing.asked.lock().expect("asked").as_slice(),
        [trip.request.kind],
        "all the agent was asked to sign"
    );
    let versions = [world.card()];
    let before = fold_cards(versions.iter().filter_map(KanbanCard::from_event));
    let after = fold_cards(
        versions
            .iter()
            .chain([&trip.request])
            .filter_map(KanbanCard::from_event),
    );
    assert_eq!(before, after);
    assert_eq!(KanbanCard::from_event(&trip.request), None);
}
