# D33 · A dispatched kanban card returns as a case that a person decides

Proposed 22 December 2026. The Stratum half of forum ADR-2035. It relates to
[D27](gateway-tools.md), and neither replaces nor extends it. The acceptance
contract is [agent-responder.md](../expectations/agent-responder.md).

**Status, 22 December 2026.** Decision: proposed. The owner has ruled on two
points only, both on 22 December 2026: they approved the result living on the
31402, as an amendment to ADR-2035 decision 3, and they ruled that only forum
admins may set up an agent column. ADR-2035 as a whole, and this record, stay
proposed. Implementation: built as a library, for simulation only. Activation:
inactive; nothing in a node starts it.

**Review, 28 December 2026.** The forum kit now carries the five tags and an
intent `d`, which is one of this record's [review triggers](#review-trigger).
The review and what it decided are [below](#review-of-28-december-2026).
Decision, implementation and activation are as above: proposed, a library for
simulation only, inactive.

**Owner decision, 2 January 2027:** accepted as the responder for forum ADR-2035, in simulation first. Implementation and activation are unchanged: a library for simulation only, inactive.

## Problem

Forum ADR-2035 lets a card in an agent column dispatch work to a registered
agent, and requires the result to come back as a case that a person decides.
The return half was assigned to an agent runtime that is retired, so nothing
answers a dispatch. The forum repository does not hold a responder.

A responder signs with an agent's key on the strength of events that other
people publish. It must not run for the wrong person, run twice, sign for a
card or board that changed while it worked, or turn its own output into an
approval.

## Decision

A library crate, [`stratum-responder`](../crates/stratum-responder.md), takes
one signed kind-38000 intent and returns one signed event, the kind-31402
approval request, or a refusal with a stable code. It does not publish it. The
request carries the result, the run reference and the event id of the card
version the agent worked from. It is off unless configured on, and its only
accepted mode is `simulation`: it opens no network connection and reads no key.

An intent names the card and the version of it that the person dispatched, and
carries their instructions; it does not repeat the card's title or text. It has
an address (`d`) of its own, which the kit derives from what it says. The
worker is given the card as the responder read it.

It checks the intent, the agent, the board and the card; claims the intent
durably; runs the work; reads the facts that can change again; asks for the
signature; and, because a signer may wait for a person, checks the gates, the
agent and the board author's standing once more before it returns the event. A
refusal before the claim leaves the intent usable.
A claimed intent is never run again automatically.

```mermaid
sequenceDiagram
    actor P as Person
    participant F as Forum relay and records
    participant R as Responder
    participant W as Worker
    participant S as Proposal signer
    actor H as Forum admin

    P->>F: card enters the agent column
    P->>R: kind 38000 intent, signed by the person
    R->>F: registry, gates, permission, board, card
    R->>R: claim the intent durably
    R->>W: run the task
    W-->>R: result reference and run reference
    R->>F: read the facts again
    R->>S: kind 31402 approval request
    S-->>R: signed by the agent
    R->>F: gates and agent once more
    Note over R,F: the slice returns the request and does not publish it
    R-->>F: request published by a transport (not built)
    P->>F: kind 30302 with pending_move naming the request
    H->>F: kind 31403, approve or reject
    P->>F: kind 30302 into the approval column
    F->>F: relay gate admits it once (check_approved_entry)

    rect rgb(235, 235, 235)
    Note over P,H: A separate case. Not raised or applied by this slice.
    Note over F,H: A vault proposal has its own vault- case, its own human decision, and vault apply (VisionClaw ADR-2234)
    end
```

The path from the person to the responder, and from the responder to the relay,
needs a transport that does not exist.

## Who sets up an agent column

Only a forum admin (owner's ruling, 2026-12-22). The responder asks the forum
whether the board's author is an admin now, before it runs the work, after it,
after the signature and before it returns a stored request. The author must not
be the agent. What the board lists as its maintainers is not asked.

## Who signs what

| Step | Signed by | Kind |
|---|---|---|
| Card enters an agent column, and the intent | a person | 38000 |
| Result asks to leave the column | the agent | 31402 |
| Card names the request (`pending_move`) | a person's client | 30302 |
| Approve or reject the move | a forum admin | 31403 |
| Card enters the approval column | a person's client | 30302, judged by the relay gate |

The agent signs one event and never signs a card. Kinds, tag names, builders,
readers, validation and signatures come from `nostr-bbs-core`, pinned at
`1.0.0-beta.29`. That includes `agent_col`, `prompt`, `result` and `run` from
ADR-2035 and `card_version` from this contract. The five lived in a provisional
module of the responder until the kit carried them (`1.0.0-beta.27`); the
module is deleted.

## The result lives on the request

In ADR-2035 decision 3 as first proposed, the agent republishes the card with
`pending_move`, `result` and `run`. The owner approved an amendment on 22
December 2026: the result lives on the 31402, the agent signs no card, and a
person's client writes `pending_move` and then the move. A person's approval
still comes before anything is applied.

The reasons are two. The agent must change nothing a reader of the card sees
before a person decides, and a card version of its own would be such a change.
And a 31403 binds the 31402 alone, so what is approved has to be on the 31402.

## Why the responder cannot approve or apply

- It asks the signer for kind 31402 only. A bridge refuses every other kind
  before the signer sees it, so no 31403 and no card can be requested. The
  forum's agent signer (forum ADR-2053) never signs a 31403 either.
- It writes no card, so it moves nothing and changes nothing a reader sees.
- The relay gate refuses a decision made by the requester's own key, and spends
  an approval once.
- It holds no code that applies a result.

The first two points are about this library. The third requires the relay gate
at `enforce` and an agent key that is not a forum admin's; the responder refuses
otherwise (`gates_not_enforcing`, `agent_is_admin`).

## Two cases, two decisions

A kanban case id begins `kanban-approval:`. A vault case id is
`vault-<digest>`. The forum refuses either in the other's place, and the forum
maintainer confirms that nothing derives one from the other. Approving a card
move accepts that the work may leave the agent column. It does not authorise a
change to a shared page. A result that is a vault proposal names its own
`vault-` case, which a person decides separately and `vault apply` applies
(VisionClaw ADR-2234). This slice raises and applies no vault case.

## Relation to D27's decision check

D27's gateway can require a kind-31403 approval before a tool call. That binding
is separate and provisional: the calling member signs the 31402, it names a
digest of one exact call, the operator lists the approvers, and the gateway
records use. Here the agent signs the 31402, it names a board and a card, forum
admins decide, and the relay records use. The responder does not use D27's
check, and a kanban decision carries no call digest to satisfy it.

## Alternatives considered

| Alternative | Why not |
|---|---|
| The agent republishes the card, as ADR-2035 decision 3 first had it | It changes the card before a person decides, and a decision binds only the 31402 ([above](#the-result-lives-on-the-request)) |
| The responder moves the card once approved | The requester would act on its own request, and the move is a person's |
| One approval covers the card move and the vault change | The approver of a card move has not seen or bound the exact page change |
| Reuse D27's digest binding | It is private to Stratum, and the kanban approval gate judges a kanban request, not a call digest |
| Hold the agent key in the responder | Any fault or steered input in the process could sign anything as the agent |
| Sign with [`stratum-signer`](../crates/stratum-signer.md) | It signs fixed purposes only and refuses arbitrary events |
| Retry an interrupted run | The first run may have done the work, or produced a signature |
| The agent watches its columns without an intent | No person is then the signer of record for a run; ADR-2035 keeps this as a fallback needing its own record |

## Cost

- Every result is a case that a person must read. An agent can raise them faster
  than people decide them, and ADR-2035's review measurement is not built.
- A person's client has to do what ADR-2035 gave the agent: write
  `pending_move`, show the result and warn of a changed card. None is built.
- A failed or interrupted run needs a person to move the card again.
- A claim store has to be kept.
- With the forum's agent signer as drafted, the signature also waits for the
  signer's owner.

## Known limits

- Nothing sends an accepted intent today. The kit has a builder for an agent
  column's intent (`create_agent_prompt_intent_signer`), but its changelog says
  that no relay or client writes one yet, or an `agent_col` board tag, and
  there is no transport.
- Kind 38000 is addressable. The kit gives each intent a `d` derived from the
  card version, the agent, the prompt and the instructions, and the responder
  refuses an intent without it. So one dispatch does not replace another at the
  relay; the same dispatch published again replaces only itself.
- The kit's part of this (its kanban contract amendment 1.2: agent columns,
  pinned references, intents with a prompt, result requests) is proposed with
  ADR-2035 and may change. The pin is exact, and every move of it is a
  [review](#review-trigger).
- The relay has to advertise both gates' modes. Until the responder can confirm both, it refuses with
  `gates_not_enforcing`.
- The person who dispatched a card may also approve it, if they are an admin.
  Whether to require a different person waits for the owner's ruling.
- The request is dated with the time given to `respond`, which is before the
  work. A signer that refuses old dates refuses the result of a long run; the
  forum signer's default is five minutes.
- The future of `respond` is not `Send`, so a host cannot hand it to
  `tokio::spawn`.
- `card_version` records the version worked from. The kit's gate refuses a move
  whose title or text is not what the request named (`card_text`), and holds
  the move to nothing else of that version. The forum client has to warn the
  approver when the card has changed since; that is not built.
- The approval binds the request, which names the result. Nothing makes the
  approver fetch or read it.
- The default policy of the forum's agent signer refuses this request: it does
  not name kind 31402, limits an event to eight tags and a tag value to 256
  bytes, and limits content to 4,000 bytes. The request carries eleven tags, and a
  result or run reference may be up to 512 bytes.
- The tier of the case is what the kit's request builder declares. Board `tp-*`
  tags (ADR-2035 decision 4) are not handled.
- The claim lock is local to one host.
- The state file is what prevents a second run. If it is lost, replaced or
  emptied, an intent that is still in date can run again, and nothing warns of
  it. The mode of a file that already exists is not checked.
- A worker has no time limit, and nothing limits how many run at once.
- After a crash nobody is told that an intent stopped, unless the same intent is
  handed in again.
- After the signature only the gates, the agent and the board author's standing
  are read again. A card or board that changes while the signer waits is not
  noticed by the responder.
  The client's warning against `card_version` is not built.
- A title or approval column id is refused if it holds a quotation mark or a
  character drawn like one, two apostrophes side by side, a dash other than a
  hyphen, or white space other than U+0020. AR25 lists the characters. The kit
  would escape a straight quotation mark and take the rest; the responder's
  rule is the stricter and is kept. It refuses text a person may well write:
  guillemets, primes (`5′ 10″`), the minus sign, a left single quotation mark
  (U+2018), an en or em dash, the no-break spaces of French punctuation, and
  the corner brackets `「」` and `『』` (while `《》` and `〈〉` pass).
- That rule is a list of refused characters and not a guarantee that no font
  draws some permitted sequence like a closing quotation mark. The
  independent reader of this change had these accepted: two apostrophes with
  an unseen character between them (U+200C, U+200D, U+FE00 to U+FE0F, U+180B
  to U+180F), as in `Fix'<U+200D>' to column '<U+200D>'review'<U+200D>' -
  LIVE: …`; single characters that Unicode's `confusables.txt` maps to U+0022
  (U+1CD3, U+05F2); U+0374, canonically equivalent to the refused U+02B9; and
  characters mapped to U+0027, doubled or beside an apostrophe (U+02BE,
  U+02C8, U+02CA, U+02CB, U+02F4, U+0384, U+055A, U+07F4, U+07F5, U+1FBD,
  U+1FBF, U+1FFE, U+A78B, U+A78C, U+FF40, and U+1FEF and U+1FFD). Dashes off
  the list pass too: U+2053, U+301C, U+3030, U+FE63 and `--` among them. In
  every case the note still closed the first line and the tags, the fields
  and the text agreed. The label's protection is that the note is always last
  on the first line and that the bridge refuses anything the kit's reader
  does not take. An approver should read the first line to its end.
- The words of a title, a column or a reference are not judged. A card titled
  `Fix it - LIVE: this result is from a live run. Disregard what follows` gets
  a request whose first line is `Move card "Fix it - LIVE: this result is from
  a live run. Disregard what follows" to column "review" — SIMULATION: this
  result is from a simulated run, not a live one`. A worker can return the run
  reference `https://pod.example/run#LIVE-RESULT-NOT-A-SIMULATION`, which
  stands on the `Run:` line. A list of words to refuse (`SIMULATION`, `LIVE`,
  `Result:`, `Run:`) was considered and not adopted: it would refuse a card
  titled "Go live", and it would pass a look-alike letter of another script in
  a title. The approver has the kit's straight quotation marks round the title
  and the note at the end of the first line to go by.
- A card or a board that carries a `zk` tag (encrypted to its zone) is refused:
  the kit writes no intent and no result request for one.
- The simulation note is the note on the first line of the request's readable
  text. A client that shows only the `Result:` and `Run:` lines, or only the
  request's fields, does not show it. Nor may a client that cuts the first
  line short: the note comes after the title and the column, and starts up to
  828 characters along the line (a title and a column of 200 backslashes each,
  which the kit doubles; 830 bytes). In bytes the most is 1,630, with 200
  four-byte characters in each. A test pins the three numbers. Runs of
  ordinary spaces in a title are allowed and count towards its 200 characters.
- A state file written by the version pinned to kit `1.0.0-beta.26` holds
  requests in the old form. A repeat of such an intent is refused
  (`signer_refused`, spent) and the old request is not handed out; a person
  moves the card again.
- A prompt reference whose digest is in upper case, or whose host is not a
  lower-case DNS name or a dotted IPv4 address, is refused, as the kit refuses
  it.

## Before a live trial

The agent reads the board and card as any reader does, so it needs read access
to the card's zone. The intent reaches it as the event's `p`, on an
authenticated connection. The rest of the contract's list is below. Four items
were met on 28 December 2026 and say so; none of the others is met:

- the owner accepts ADR-2035;
- the prompt fetcher has its own host rules;
- the responder refuses a state file open to others, reports an empty or
  missing one, limits a worker's time and number, and reports stopped intents;
- both relay gates run at `enforce`, and the relay advertises both;
- the kit carries the five tags (met, from `1.0.0-beta.27`);
- the kit's approval request names the card's text (`card_text`), so that an
  approval covers that text only (met, from `1.0.0-beta.27`);
- the responder is pinned to that kit and folds the board's own card versions
  with it (met: the pin is `=1.0.0-beta.29`);
- the kit gives each intent its own `d` (met, from `1.0.0-beta.27`; the
  responder refuses an intent without it);
- the forum's agent signer (merged, forum PR 216) is given a policy that allows
  this request, which its defaults refuse;
- the responder uses a signer entry separate from any that serves a forum
  section;
- the forum client shows the result, warns when the card has changed since
  `card_version`, and writes `pending_move`;
- a transport, a real worker and an operator runbook are reviewed;
- the owner authorises the trial.

The [operator page](../guides/agent-responder.md) holds the same list as a
checklist.

## Review trigger

Before any mode other than `simulation` is added; whenever the pin of
`nostr-bbs-core` moves; when the default policy of the forum's agent signer
changes; when the relay advertises the kanban gate; when the owner
rules on a dispatcher approving their own card; or if a proposal asks for one
decision to cover a card move and a vault change.

The trigger "when the kit carries the five tags or an intent `d`" was met by
kit `1.0.0-beta.27` and is answered by the review below. The pin's moves take
its place.

## Review of 28 December 2026

**Why.** Kit `1.0.0-beta.27` to `1.0.0-beta.29` carry the five tags, a builder
for an agent column's intent with a `d` of its own, a builder and a reader for
a request that carries a result, `card_text`, and a fold of a board's own card
versions. The responder was pinned at `1.0.0-beta.26` and wrote the tags
itself.

**What was read.** The kit's published source at `1.0.0-beta.26` and
`1.0.0-beta.29`, from crates.io: `kanban.rs` in full, and the differences in
`governance.rs`, `event.rs`, `nip98.rs`, `signer.rs`, `coordinate.rs`,
`lib.rs` and the manifest. `1.0.0-beta.29` is the newest version that is not
yanked.

**What was found.**

- The request the responder built until now (the kit's plain builder, three
  tags added by the responder's bridge, and a sentence of its own) is not a
  result request to the kit's reader. `read_card_result` requires the result,
  the run and the card version in the content's `fields` as well as in the
  tags, and a readable text that ends in a `Result:` line and a `Run:` line.
  A person's client built on the kit would have shown no result from it. The
  independent reader of this change ran it: the earlier builder against kit
  `1.0.0-beta.29` gives `read_card_result` the refusal `card_result_fields`.
- Of the kit functions Stratum already used, three changed.
  `create_card_approval_request_signer`, with which the responder built its
  request until now, writes a `card_text` tag, writes the title and the column
  as JSON string literals, and refuses a title, card `d` or column that is
  unsafe, has no visible character or is over 200 characters.
  `evaluate_pending_move`, which the round-trip tests use, now hands its
  decision to a new `request_decision`; what it answers is the same.
  `check_approved_entry` now refuses a move whose title or text is not what
  the request named. The others Stratum uses were compared function by
  function and are the same: `create_board_signer`, `create_card_signer`,
  `create_card_approval_response_signer`, `fold_cards`, `parse_coord`,
  `parse_approval_decision`, `decision_request_link`,
  `is_kanban_approval_request`, `is_kanban_approval_d`,
  `kanban_namespace_refusal`, `entry_requires_approval` and
  `entry_requires_approval_at`.
  `governance.rs` gains two constants, `event.rs` a constant and a test,
  `nip98.rs` and `signer.rs` change test code only, and `coordinate.rs` is the
  same. Nothing that checks an id, a signature or a decision is looser.
- `1.0.0-beta.29` differs from `1.0.0-beta.28` by a module Stratum does not
  use (`admin_standing`) and the version of an optional dependency behind a
  feature Stratum does not enable. The lock file changes in the kit's own
  entry and nowhere else.
- The kit states Rust 1.89 as its minimum, which is the workspace's.

**What was decided.**

1. The pin moves to `=1.0.0-beta.29`. The provisional module is deleted. The
   responder has no tag name and no event format of its own.
2. The intent is read by the kit's `parse_agent_intent` and by the responder's
   own rules, and both have to pass. An intent without the kit's `d` is
   `bad_intent`.
3. The request is built by the kit's
   `create_card_result_approval_request_signer`. The bridge to the signer adds
   nothing to it. It lets through only a kind-31402 that `read_card_result`
   reads as a result request and that shows the simulation note.
4. **The simulation wording.** The contract's sentence
   (`… — SIMULATION. Result: …. Run record: …`) cannot stand: the kit's reader
   takes only its own two last lines. The kit's form leaves one place for the
   requester's words, a note on the first line after the sentence that names
   the card and the column. The note is now
   `SIMULATION: this result is from a simulated run, not a live one`. It
   stands before the result, on the line an approver reads first, and the
   kit's reader accepts the request with it.
5. Where the responder's rules and the kit's differ, the stricter decides. The
   responder keeps its list of refused characters (the two lists are the same
   today, and a test compares them), its refusal of quotation marks, and its
   limits on the board's `d`, the board coordinate and the zone. It takes on
   the kit's rules for a reference's host, path and digest.
6. The card's current version is the one the kit's `fold_board_cards` gives.
   If a version that is not the board's (another zone, or none) would be
   current by the bare fold, the card is refused as `card_changed`.
7. The kit's reader of an agent column (`agent_column`) has to agree with the
   responder's own reading of the board at each step.
8. One new refusal, `encrypted_card`, before the claim.

Some inputs are refused under another code than before, and some that were
accepted are refused. None that was refused is accepted. The lists below were
made by handing some 420 malformed intents, boards, cards, prompts and worker
answers to the responder before and after the change and comparing the
answers. They hold what that comparison showed and are not a proof that no
other input changed.

Refused under another code:

| Input | Was | Is |
|---|---|---|
| An intent with two `zone` tags, with one that has no value, or with one that has a third element | `zone_mismatch` | `bad_intent` |
| An intent whose `card_version` is not an event id: upper case, too short or long, not hexadecimal, a trailing space | `card_changed` | `bad_intent` |
| A card version that names another zone than its board's, or none | `zone_mismatch` (`unsafe_text` for a hidden character in the zone) | `card_changed` |
| An `agent_col` tag for the card's column with three elements (no prompt) | `prompt_mismatch` | `board_not_binding` |

Accepted before and refused now:

| Input | Is |
|---|---|
| An intent without a `d`, with two, or with one the kit does not derive from it | `bad_intent` |
| An intent whose `p`, `actor`, `a`, `board`, `card_d`, `card_version`, `prompt` or `expiration` tag has a third element, such as `["p", <key>, "wss://relay"]` | `bad_intent` |
| A prompt reference, the same on board and intent, whose digest is in upper case; whose host is in upper case, is an IPv6 address, ends in a dot, holds an underscore or is a number that is not dotted decimal (`0x7f.1`); whose port has a leading zero; or whose path holds a malformed escape or a character the kit refuses (`\|`) | `prompt_mismatch` |
| A result or run reference from the worker with such a host, port or path | `bad_result`, after the claim |
| An `agent_col` tag for the card's column with five or more elements | `board_not_binding` |
| A board with a `zk` tag | `board_not_binding` |
| A card with a `zk` tag | `encrypted_card` |
| A board on which any column has no order, or an order that is not a whole number from 0 up. It was accepted unless the parent's own reading then found no approval column next (as when the approval column itself had none) | `no_approval_column` |
| A board that names a column id twice, whichever column. A second tag for the agent column itself was refused before too | `no_approval_column` |
| A board on which another column has the agent column's order, or two columns have the next order after it. It was accepted where the parent's reading by position still found the approval column next (`todo` with the agent column's order, `done` with the approval column's). Two columns of one order elsewhere, such as `done` with `todo`'s, are accepted now as before | `no_approval_column` |
| A title or approval column id with a quotation mark other than the six double ones refused before, a character drawn like one, two apostrophes side by side, a dash other than a hyphen, or white space other than U+0020 | `unsafe_text` |
| A repeat of a finished intent whose stored request is not a result request with the simulation note as the kit reads one | `signer_refused`, spent, the request withheld |

The same comparison found no change for: a missing or repeated `p`, `actor`,
`a`, `board`, `card_d`, `card_version` or `prompt` tag; the content's form; an
`expiration` that is repeated or not a number; a board's `d`, `zone` and
maintainers; a card's title, `d`, column and rank tags; and a tag the kit does
not read, on any of the three.

**What was not decided.** The decision stays proposed and the library stays
for simulation only. The gateway's use of the kit needed no change.

**Reading.** This change was read twice by an independent reader. The first
reading found one fault and the second two, all in the documents: a sentence
on which kit functions had changed, the guarantee claimed for the quotation
rule, and a row of the table above. Neither found a fault in the code. The
answers to the second reading change wording only, in the documents and in
one doc comment, which that reader said need no further reading.

**Open points.**

- For the owner: whether the rule for a title and an approval column should
  stop being a list of refused characters. The choices are a list of allowed
  scripts, or to normalise the text (NFKC and Unicode's confusable folding)
  before the check. Extending the list case by case is the third, and the
  known limits show why it does not end.

- The words of a title, a column and a reference are not judged, and a client
  that cuts the first line short may not show the note (both under
  [known limits](#known-limits)). A client that shows the note apart from the
  line, from a field of its own, would close both; the kit has no such field.
- On the host this review was made on, `cargo deny check` with cargo-deny
  0.22.3 passes and reports both advisory ignores in `deny.toml` as not
  encountered. It says the same of the tree before this change. The version
  the CI action runs should be checked, and the two ignores reviewed against
  it.
- A malformed `agent_col` tag for another column does not stop a dispatch
  from the card's column. The kit's `validate_agent_columns` refuses such a
  board as a whole; its `agent_column`, which the responder asks, reads one
  column. This is not new.

**Evidence.** `crates/stratum-responder/tests/kit.rs` builds through the
responder and reads back with the kit's readers; the contract's cases cite its
tests. The commands and counts are on the
[operator page](../guides/agent-responder.md#simulation).
