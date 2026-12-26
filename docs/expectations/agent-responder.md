# Contract: the kanban agent responder

Acceptance contract for `crates/stratum-responder`, the Stratum half of forum
ADR-2035 (a kanban agent column dispatches a card; the result returns as a
governed case). Cases are AR1 onwards. The first slice is a library for
simulation only: nothing in a node starts it, and it opens no network
connection, reads no real key and publishes nothing.

## Who decides what

| Step | Signed by | Kind | Owner of the format |
|---|---|---|---|
| Card enters an agent column | a person | 38000 | `nostr-bbs-core` |
| Result asks to leave the column | the agent | 31402 | `nostr-bbs-core` |
| Approve or reject the move | a person (forum admin) | 31403 | `nostr-bbs-core` |
| Card names the request (`pending_move`), then enters the approval column | a person's client | 30302, twice | relay gate, `check_approved_entry` |

The responder never signs a 31403, never signs a card, and never applies
anything. Kinds, builders, validation and signatures come
from `nostr-bbs-core`. Four tag names that ADR-2035 defines and the kit does
not yet have, and the one this contract adds (`agent_col`, `prompt`, `result`,
`run`, `card_version`), live in one module marked provisional, to be deleted
when the kit has them.

**The agent does not write the card.** Nothing a reader sees on the card may
change before a person decides, and a card version signed by the agent would be
such a change. A decision also binds the 31402 alone, so a result held on the
card would not be part of what was approved. So the result lives on the 31402,
and the agent needs no right to write cards. The
owner approved this on 22 December 2026 as an amendment to ADR-2035 decision 3,
in which the agent had republished the card. A person's approval still comes
before anything is applied. The rest of ADR-2035 is still proposed.

**The VisionClaw receipt is a second case, not this one.** A kanban case id
begins `kanban-approval:` and a vault case id is `vault-<digest>`; the forum
refuses either in the other's place. So approving a card move does not
authorise a vault change. A result that is a vault proposal names its own
`vault-` case, which a person decides separately and `vault apply` applies
(VisionClaw ADR-2234). This slice does not raise or apply a vault case.

## Interface

`Responder::new(config, …)` fails with `disabled` unless `enabled = true`, which
is not the default. `mode` has one accepted value, `simulation`; `live` is
refused as `live_not_available`. A simulated request says `SIMULATION` in the
text the approver reads.

`respond(intent, now)` returns a `Proposal { request }`: the signed 31402. It
does not publish it.

It depends on four traits, each with a synthetic implementation in the tests:

- `ForumView`: the agent's registry row, whether a key is an admin, whether a key may write to a zone, the
  current board event, every stored version of a card, and which relay gates
  enforce. A lookup that fails is an error (`unavailable`), never an empty answer.
- `PromptSource`: the bytes at a prompt address.
- `Worker`: runs the task and returns a result reference and a run reference.
- `ProposalSigner`: the public key, and one signature or a typed refusal. The
  forum's agent signer (forum ADR-2053) can sit behind it.

## Cases

Each refusal has a stable code. The first failing check wins. A refusal before
the claim leaves the intent usable; no refusal returns a signed event.

**Activation**

- **AR1** Default configuration is disabled; `live` is refused; an unknown configuration field is an error.
- **AR2** `gates_not_enforcing` unless panel binding and the kanban approval gate are both known to enforce (ADR-2035 decision 5). Unknown counts as not enforcing.

**The intent**

- **AR3** `bad_intent`: wrong kind, bad id or signature, or not exactly one each of `p`, `actor`, `a`, `board`, `card_d`, `card_version` and `prompt`. Two of any is refused, not resolved. So is content that is not a `kanban_card_task` object with a string `instructions` of at most 65,536 bytes and no other field: an intent for an agent column names the card and does not repeat its text. So is an `expiration` tag that is repeated or is not a plain decimal number.
- **AR4** `wrong_target`: `p` or `actor` is not this responder's key, or the signer's key is not.
- **AR5** `out_of_date`: older than `max_intent_age_secs`, more than 60 seconds ahead, or at or past its own `expiration`.
- **AR6** `not_a_person`: signed by this agent or by any key in the agent registry, active or not.
- **AR7** `not_permitted`: the signer may not write to the board's zone.

**The agent and the board**

- **AR8** `agent_not_active`: no registry row, or revoked. `agent_not_bound`: no operator panel, or one the agent wrote (ADR-2024). `agent_is_admin`: the agent's key is a forum admin, which the relay's approval gate does not bind.
- **AR9** `board_not_binding`: board missing or unverifiable, or no single `agent_col` naming this agent for the card's column. Only a forum admin may set up an agent column (owner's ruling, 2026-12-22): the board's author must be an admin now and must not be the agent, whatever maintainers the board lists. A failed lookup is `unavailable`. The author is asked about again after the work (AR18), after the signature (AR27) and before a stored request is returned (AR14).
- **AR10** `no_approval_column`: the column directly after the agent column is not an approval column.
- **AR11** `card_changed`: the card's current version is deleted, in another column, already has a pending move, was written by someone other than the `a` tag names, or is not the `card_version` the person signed. The title and text given to the worker come from the card as the responder read it.
- **AR12** `zone_mismatch`: intent, card and board do not name one and the same zone. A board has to name its zone in this slice.
- **AR13** `prompt_mismatch`: the intent's prompt is not the board's, is not `https://…#sha256=<64 hex>`, or its bytes have another digest. A reference over 1024 bytes, or with any control, invisible or non-ASCII character, is refused; so is one with user information, a backslash or no host between `https://` and the path.

**Once only**

- **AR14** The intent is claimed durably before the worker runs. The same intent again returns the same signed event when it finished, and never runs or signs again. AR2, AR8 and the board author's standing under AR9 are checked first, so a stored request is not handed out for a revoked agent or an author who is no longer an admin.
- **AR15** `already_dispatched`: a different intent for the same card version. A new card version may be dispatched.
- **AR16** `interrupted`: claimed by a run that stopped. It is never retried automatically; a person moves the card again.
- **AR17** Two calls at once for one intent run the worker once.

**After the work**

- **AR18** Registry, gates, permission, board and card are read again after the work and before signing. A key revoked, a board changed or a card moved meanwhile signs nothing.
- **AR19** `bad_result`: the result is not an `https` address with a SHA-256, or the run reference is not `https`. Each is at most 512 bytes; the rules on a reference's characters and host in AR13 apply to both.
- **AR20** `signer_refused` carries the signer's reason. An answer that is not the event asked for (kind, tags, content, author, signature, an earlier time, or a time more than 7 days after the one given to `respond`) is refused too. A reason from the signer or the worker is cut to 500 characters.
- **AR21** The bridge to the signer refuses every kind but 31402 before the signer sees it.
- **AR22** The request is a valid kanban approval request for this card and the approval column. It carries `result`, `run` and `card_version` (the event id of the version the agent worked from) once each, and its readable text names the result.

**Round trip, judged by the forum's own rule**

- **AR23** With a person's approval built by the kit, `check_approved_entry` admits the move once and refuses a second use.
- **AR24** A rejection, no decision, a decision by the agent's own key, an expired approval, and an approval of another request each leave the card where it is.
- **AR25** `unsafe_text`, before the claim and straight after AR11, because the request copies this text into what the approver reads:
  - a title, card `d` or board column id holding any of U+0000 to U+001F, U+007F to U+009F, U+00AD, U+034F, U+061C, U+115F, U+1160, U+17B4, U+17B5, U+200B, U+200E, U+200F, U+2028 to U+202E, U+2060 to U+206F, U+2800, U+3164, U+FEFF, U+FFA0, U+FFF0 to U+FFFB, U+13430 to U+1343F, U+1BCA0 to U+1BCA3, U+1D173 to U+1D17A or U+E0000 to U+E0FFF. U+200C, U+200D, U+FE00 to U+FE0F, U+180B to U+180F and white space inside a visible text are allowed. The flags of England, Scotland and Wales and some rare name variants are refused;
  - a title, card `d` or board column id with no visible character, that is none that is neither white space, refused, nor one of U+200C, U+200D, U+FE00 to U+FE0F, U+180B to U+180F, U+FFFC, U+13441, U+13442, U+16FE4 and U+1D159. A combining mark alone is visible. A card with no `title` tag is read as "Untitled" and passes. An intent with an empty `card_d` is `bad_intent` (AR3) before this;
  - a board coordinate or zone holding a control, invisible or text-direction character, joiners and variation selectors included;
  - a title, card `d`, board `d`, column id or zone over 200 characters;
  - a title or approval column id holding a double quotation mark, straight or curly.
- **AR26** In these tests a person's client writes the `pending_move` version and then the move. No event signed by the agent is a card, and folding the agent's output with the card's versions changes nothing a reader sees.
- **AR27** A signer may wait for a person, so AR2, AR8 and the board author's standing under AR9 are checked once more after the signature. If any fails, the signed event is not returned. The claim is finished, and a repeat is answered under AR14.

**Codes outside the cases above**

| Code | Meaning | Intent spent |
|---|---|---|
| `unavailable` | a lookup or the state file failed | when this call found or made the claim |
| `card_too_large` | the card's text is over 65,536 bytes; checked before the claim, straight after AR25 | no |
| `prompt_too_large` | the prompt is over 262,144 bytes; checked before the claim | no |
| `bad_agent`, `state_in_use` | the responder is not built: malformed agent key; another responder holds the state file | no |
| `in_progress` | a live call is working on this intent | yes |
| `claim_spent` | an earlier run of this intent failed; it carries that run's code (`interrupted` instead if the failure could not be recorded) | yes |
| `worker_failed` | the worker gave no result | yes |
| `board_changed` | the board's version changed during the work (AR18) | yes |

A repeat of a claimed intent is answered after AR2, AR3 and AR4. The later
checks are not made again, apart from AR8 and the board author's standing under
AR9 before a stored event is returned.
A refusal made before the state file is read, or because it cannot be read,
reports the intent as not spent even if an earlier call claimed it. When a
request is stored and only a lookup failed afterwards (AR14, AR27), the error
is retryable: a repeat can still return the stored request.
The responder asks for the time given to `respond`, which is before the work; a
signer may date the request later (AR20).

## Before any live trial

The agent reads the board and card as any reader does, so it needs read access
to the card's zone. The intent reaches it as the event's `p`, on an
authenticated connection.

The prompt fetcher must have its own host rules: the address it is given comes
from a board, and the responder checks only its form and the digest of the
bytes.

None of these is met by this slice: the owner accepts ADR-2035; the responder refuses a state file open to others, reports an empty or missing one, limits a worker's time and number, and reports stopped intents; both relay gates
run at `enforce`, and the relay advertises both; the kit carries the five tags,
its approval request names the card's text (`card_text`) so that an approval covers that text only, the responder is pinned to that
kit and folds the board's own card versions with it, and the kit gives each intent its own `d` (kind 38000 is addressable, so without one a
person's next intent replaces the last at the relay); the forum's agent signer
(merged, forum PR 216) is given a policy that allows this request, which its
defaults refuse, through a signer entry separate from any that serves a forum
section; the forum client shows the result, warns when the card has changed since `card_version`, and writes `pending_move`; a transport, a real worker and an
operator runbook are reviewed; and the owner authorises the trial.
