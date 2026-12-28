# Kanban agent responder

For operators. The responder answers a kanban card dispatched to an agent
([D33](../design/agent-responder.md), [crate page](../crates/stratum-responder.md)).
It is a library for simulation only. No node starts it, and there is nothing to
install, configure or stop on a host.

## Simulation

In a checkout that contains `crates/stratum-responder`:

```sh
cargo test --locked -j 4 -p stratum-responder
```

On 28 December 2026, with a separate `CARGO_TARGET_DIR` and the forum kit
pinned at `1.0.0-beta.29`, this command exited 0: 110 tests passed, none failed
and none was ignored, across the library's unit tests and `after_work`,
`agent_board`, `intent`, `kit`, `once` and `round_trip`. There are no
documentation tests. (On 22 December 2026, at kit `1.0.0-beta.26`, it was 87.)

`kit` is the suite to read first after the kit's pin moves: it hands the
responder the kit's own intent, and reads the responder's request back with the
kit's own readers.

The tests use synthetic keys and stand-ins for the forum, the prompt source, the
worker and the signer. They reach no forum, relay or signer. A pass says nothing
about a live forum.

## Who may set up an agent column

Only a forum admin (owner's ruling, 2026-12-22). A dispatch from a board whose
author is not an admin now is refused with `board_not_binding`.

## Live trial: not available

There is no live mode: `live` is refused as `live_not_available`, and there is
no transport, real worker or program that runs the library. This page gives no
command that starts a trial. The lists below are what a trial would need before
anyone writes one.

### Preconditions

The agent needs read access to the card's zone, because it reads the board and
card as any reader does. The intent reaches it as the event's `p`, on an
authenticated connection. The rest of the contract's list is below. The four
ticked boxes were met on 28 December 2026, each shown by the test it names in
`crates/stratum-responder/tests/kit.rs`. None of the others is met.

- [ ] The owner has accepted forum ADR-2035.
- [ ] The prompt fetcher has its own host rules.
- [ ] The responder refuses a state file open to others, reports an empty or
      missing one, limits a worker's time and number, and reports stopped intents.
- [ ] Both relay gates (panel binding and kanban approval) run at `enforce`, and
      the relay advertises both.
- [x] The forum kit carries the `agent_col`, `prompt`, `result`, `run` and
      `card_version` tags (`kit_carries_the_five_tags`).
- [x] The kit's approval request names the card's text (`card_text`), so that an
      approval covers that text only
      (`kit_an_approval_covers_the_cards_text_only`).
- [x] The responder is pinned to that kit (`=1.0.0-beta.29`) and folds the
      board's own card versions with it
      (`kit_the_card_is_folded_from_the_boards_own_versions`).
- [x] The kit gives each intent its own `d`
      (`kit_the_intent_is_the_kits_with_its_own_d`,
      `kit_an_intent_without_its_own_d_is_refused`).
- [ ] The forum's agent signer (forum ADR-2053, merged in forum PR 216) has a
      policy that allows this request. Its defaults refuse it.
- [ ] The responder uses a signer entry separate from any that serves a forum
      section.
- [ ] The forum client shows the result, warns when the card has changed since
      `card_version`, and writes `pending_move`.
- [ ] A transport, a real worker and an operator runbook have been reviewed.
- [ ] The owner has authorised the trial.

### Stop conditions

Stop the trial and do not resume it without the owner if any of these happens:

- A relay gate reads other than `enforce`, or cannot be read.
- An event signed by the agent's key matches no intent from a person, or is a
  card.
- One intent runs the worker twice, or one approval admits two moves.
- A card enters an approval column without an admin's approval of that request.
- A card-move approval is followed by a change to a vault page that has no
  decision of its own.
- The signer's owner is asked to sign anything but a kind-31402.
- Cases are raised faster than they are read.

### Rollback

Each step stops new work. None removes events already published or undoes an
approved move.

1. Stop whatever runs the library.
2. Revoke the responder's client at the agent signer.
3. Revoke the agent's registry row. The responder then refuses with
   `agent_not_active`, and does not hand out a stored request either.
4. Remove the `agent_col` tag from the trial boards. New intents are refused
   with `board_not_binding`; a finished intent still returns its stored
   request.
5. Reject the open cases. A rejected card stays in the agent column; have a
   person move it on or back.

Keep the responder's [state file](../crates/stratum-responder.md#state-file)
and the signer's log for the record. The state file is what prevents a second
run: if it is lost, emptied or replaced, an intent that is still in date can run again. Do not delete a claim to make an intent run
again; move the card instead.
