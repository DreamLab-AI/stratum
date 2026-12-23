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
carries their instructions; it does not repeat the card's title or text. The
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

The agent signs one event and never signs a card. Kinds, builders, validation
and signatures come from `nostr-bbs-core`. Five tags that the kit does not have
live in one provisional module: `agent_col`, `prompt`, `result` and `run` from
ADR-2035, and `card_version` from this contract. They go away
when the kit carries them.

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

- Nothing can send an accepted intent today: the kit has no builder for an
  agent column's intent, the forum's client writes no `agent_col` board tag, and
  there is no transport.
- Kind 38000 is addressable and the kit's intent has no `d` tag of its own, so a
  person's next intent replaces the last at the relay.
- The relay has to advertise both gates' modes. Until the responder can confirm both, it refuses with
  `gates_not_enforcing`.
- The person who dispatched a card may also approve it, if they are an admin.
  Whether to require a different person waits for the owner's ruling.
- The request is dated with the time given to `respond`, which is before the
  work. A signer that refuses old dates refuses the result of a long run; the
  forum signer's default is five minutes.
- The future of `respond` is not `Send`, so a host cannot hand it to
  `tokio::spawn`.
- `card_version` records the version worked from. The forum client has to warn
  the approver when the card has changed since; that is not built.
- The approval binds the request, which names the result. Nothing makes the
  approver fetch or read it.
- The default policy of the forum's agent signer refuses this request: it does
  not name kind 31402, limits an event to eight tags and a tag value to 256
  bytes, and limits content to 4,000 bytes. The request carries ten tags, and a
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
- A title or approval column id with a double quotation mark is refused.
- The five tags are provisional and may change when the kit takes them.

## Before a live trial

The agent reads the board and card as any reader does, so it needs read access
to the card's zone. The intent reaches it as the event's `p`, on an
authenticated connection. The rest of the contract's list is below, and none of
it is met:

- the owner accepts ADR-2035;
- the prompt fetcher has its own host rules;
- the responder refuses a state file open to others, reports an empty or
  missing one, limits a worker's time and number, and reports stopped intents;
- both relay gates run at `enforce`, and the relay advertises both;
- the kit carries the five tags;
- the kit's approval request names the card's text (`card_text`), so that an
  approval covers that text only;
- the responder is pinned to that kit and folds the board's own card versions
  with it;
- the kit gives each intent its own `d`;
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

Before any mode other than `simulation` is added; when the kit carries the five
tags or an intent `d`; when the default policy of the forum's agent signer
changes; when the relay advertises the kanban gate; when the owner
rules on a dispatcher approving their own card; or if a proposal asks for one
decision to cover a card move and a vault change.
