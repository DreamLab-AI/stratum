# stratum-responder

The Stratum half of forum ADR-2035: a library that takes a person's kind-38000
intent for a kanban card and returns the agent's signed approval request. The
decision is [D33](../design/agent-responder.md) (proposed). Not published
(`publish = false`).

**For simulation only.** Nothing in a node starts it. It opens no network
connection, reads no key and publishes nothing. Everything from outside comes
through four traits, none of which is implemented outside its tests.

The [contract](../expectations/agent-responder.md) numbers the cases AR1
onwards.

## Interface

- `Responder::new(config, state, forum, prompts, worker, signer)` builds the
  responder over the state file at the path `state`, or returns an
  `ActivationError`.
- `respond(&intent, now)` returns a `Proposal { request }`, the signed
  kind-31402, or an `Error { refusal, spent, stored }`. `now` is in Unix seconds and
  dates the request. The caller publishes the event.

The future of `respond` is not `Send`, because the kit's `Signer` futures are
not. Drive it on the task that made it (`block_on`, a `LocalSet` or `join!`),
not with `tokio::spawn`.

### Configuration

`Config` is deserialised by the caller. An unknown field, or a `mode` other than
the two below, is an error.

| Field | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Nothing is built unless `true` |
| `mode` | `"simulation"` | `"live"` is named only so that it is refused as `live_not_available` |
| `agent` | empty | The agent's public key, 64 lower-case hex digits |
| `max_intent_age_secs` | `3600` | The oldest intent acted on |

`new` checks `enabled`, then `mode`, then `agent`, and only then touches the
state file.

| `ActivationError` code | When |
|---|---|
| `disabled` | `enabled` is not `true` |
| `live_not_available` | `mode` is `live` |
| `bad_agent` | `agent` is not a public key |
| `state_in_use` | Another responder holds the state file |
| `unavailable` | The state file or its lock cannot be opened or set up |

### Traits and types

| Trait | Methods |
|---|---|
| `ForumView` | `gates`, `agent` (the registry row), `is_admin`, `may_write`, `board` (the current event at a coordinate), `card_versions` (every stored version of a card, from all authors) |
| `PromptSource` | `fetch`, the bytes at a prompt address |
| `Worker` | `run`, given a `Task`; called at most once for an intent |
| `ProposalSigner` | `public_key`, and `sign`, which signs or gives a `SignRefusal` |

A failed lookup is a `LookupError`, never an empty answer. `Gates` holds
`panel_binding` and `kanban_approval`, each `Enforcing`, `NotEnforcing` or
`Unknown`. An `AgentRow` holds `active` and `panel_address`. A `Task` carries the
intent id, board, card `d` tag, title, description, the signed instructions and
the prompt's bytes. A `WorkResult` holds `result` and `run`; a worker that
cannot finish returns `WorkFailed`.

The module `provisional` names the five tags the kit does not have:
`AGENT_COL_TAG`, `PROMPT_TAG`, `RESULT_TAG`, `RUN_TAG` and `CARD_VERSION_TAG`.

## The intent

A kind-38000 event with one each of `p`, `actor`, `a`, `board`, `card_d`,
`card_version` and `prompt`, and the board's `zone`. `card_version` is the event
id of the card version the person dispatched. The content is a JSON object with
`"type": "kanban_card_task"`, a string `instructions` of at most 65,536 bytes
and no other field. The kit has no builder for it.

The card is found by its board and `d` tag: among the stored versions that
verify, the kit's fold gives the current one. Its column is that of the version
`card_version` names, or of the current one if that version is not there. The
worker is given the card as the responder read it.

The agent reads the board and card as any reader does, so it needs read access
to the card's zone.

## Order of checks

The first failing check wins. A card with no `title` tag is read as "Untitled",
as the kit reads it.

1. Both gates enforce (`gates_not_enforcing`).
2. The intent is well formed and verifies (`bad_intent`), as
   [above](#the-intent), with a board and card coordinate that agree. An
   `expiration` tag is optional: at most one, a plain decimal number.
3. `p`, `actor` and the signer's key are this agent (`wrong_target`).
4. The state file is asked about this intent. A claimed one is answered here
   ([Once only](#once-only)).
5. The intent is in date and has not reached its `expiration` (`out_of_date`).
6. Its signer is not this agent and has no registry row (`not_a_person`).
7. The signer may write to the board's zone (`not_permitted`). A board that is
   missing or does not verify is left to step 9.
8. The agent is active, bound and not an admin (`agent_not_active`,
   `agent_not_bound`, `agent_is_admin`).
9. The board exists and verifies, and its author is a forum admin now and is
   not the agent (`board_not_binding`): only a forum admin may set up an agent
   column (owner's ruling, 2026-12-22). The maintainers a board lists are not
   asked. At least one version of the card verifies (`card_changed`); one
   `agent_col` for the card's column names this agent (`board_not_binding`).
10. An approval column follows that column directly (`no_approval_column`).
11. The current version is the one `card_version` names, is not deleted or
    already pending, is in that column, and is by the author `a` names
    (`card_changed`).
12. The title, card `d` tag, board `d` tag, column ids and zone are each at
    most 200 characters; the title, card `d` tag and column ids hold nothing on
    the list in AR25 of the [contract](../expectations/agent-responder.md) and
    have a visible character (emoji joiners pass; the flags of England,
    Scotland and Wales and some rare name variants are refused); the board coordinate and zone hold no control,
    invisible or text-direction characters; and neither the title nor the
    approval column id holds a double quotation mark, straight or curly (`unsafe_text`). The card's text is at most 65,536
    bytes (`card_too_large`). Then intent, card and board name one zone; a
    board without one is refused (`zone_mismatch`).
13. The prompt is the board's (`prompt_mismatch`), its bytes number at most
    262,144 (`prompt_too_large`) and they have the digest it names
    (`prompt_mismatch`).
14. The intent and the card version are claimed (`already_dispatched`).
15. The worker runs (`worker_failed`) and its references are acceptable
    (`bad_result`).
16. Steps 1, 3 and 6 to 13 run again, without fetching the prompt. A board that
    is another version is `board_changed`.
17. The request is signed (`signer_refused`) and recorded.
18. Steps 1, 8 and the question about the board's author in step 9 run once
    more, because a signer may wait for a person. If any fails, the recorded request is not returned.

A reference is an `https` URL with a host, visible ASCII, with no user
information and no backslash. A prompt reference is at most 1,024 bytes; a
result or run reference at most 512.
The prompt and the result also carry `#sha256=` and 64 hex digits, lower case in
a result.

## Refusal codes

An `Error` holds the `refusal`, and two flags.

| Flag | `true` when |
|---|---|
| `spent` | This call found or made a claim on the intent: it will not run or be signed again |
| `stored` | This call withheld a request that is recorded: at step 18, or on a repeat whose check of the agent or the board's author failed |

`is_retryable` is `true` for `unavailable` when `spent` is `false` or `stored`
is `true`: a repeat may succeed once the lookup works. A lookup that fails
during the work is not retryable, because that claim is recorded as failed. A
refusal made at steps 1 to 3, or because the state file cannot be read, reports
`spent` as `false` even if an earlier call claimed the intent.

| Code | When |
|---|---|
| `gates_not_enforcing` | A gate is not known to enforce |
| `bad_intent` | Step 2 |
| `wrong_target` | Step 3 |
| `out_of_date` | Older than `max_intent_age_secs`, more than 60 seconds ahead, or at or past its `expiration` |
| `not_a_person` | Signed by this agent or any registered key, active or not |
| `not_permitted` | The signer may not write to the board's zone |
| `agent_not_active` | No registry row, or revoked |
| `agent_not_bound` | No panel by a key other than the agent's |
| `agent_is_admin` | The agent's key is a forum admin |
| `board_not_binding` | Board missing or unverifiable, written by the agent or by someone who is not a forum admin, or no single `agent_col` naming this agent for the column |
| `no_approval_column` | The next column is not an approval column |
| `card_changed` | No verified version, or the current one is deleted, moved, already pending, by another author than `a` names, or not the dispatched version |
| `unsafe_text` | Step 12 |
| `card_too_large` | Step 12 |
| `prompt_too_large` | Step 13 |
| `zone_mismatch` | Step 12 |
| `prompt_mismatch` | Step 13 |
| `already_dispatched` | Another intent has this card version |
| `in_progress` | A live call is working on this intent |
| `interrupted` | The claim was left by a run that stopped |
| `claim_spent` | An earlier run failed; the refusal carries its code. If the failure could not be recorded, a repeat gets `interrupted` |
| `worker_failed` | The worker gave no result, with its reason |
| `board_changed` | The board changed during the work |
| `bad_result` | A result or run reference is not acceptable |
| `signer_refused` | The signer refused, with its reason, or returned an event other than the one asked for, or one dated more than 7 days after `now` |
| `unavailable` | A lookup or the state file failed |

A reason from the worker or the signer is cut to 500 characters.

## Once only

The claim is one insert, made before the worker runs. A repeat of the same
intent is answered after steps 1 to 3:

| The claim is | Answer |
|---|---|
| Finished | The stored request, after the checks of the agent (step 8) and of the board author's standing (step 9) are made again. The intent's age, the board event and the card are not looked at |
| Live: a call in this responder is working on it | `in_progress` |
| Stopped: running in the file, with no call working on it (the process ended, the call panicked or its future was dropped) | `interrupted` |
| Failed | `claim_spent` |

Nothing retries a claimed intent. A person moves the card again, which makes a
new card version.

**The state file is what prevents a second run.** If it is lost, emptied, or
replaced by a new or older copy, an intent that is still in date can run and be
signed again, and nothing warns of it. The mode of a file that already exists is
not checked. Further limits are in the
[design](../design/agent-responder.md).

After the signature only the gates, the agent and the board author's standing are
read again. A card or board
that changes while the signer waits is not noticed by the responder. The
client's warning against `card_version` is not built.

## State file

One SQLite file, created with mode 0600 if absent; its directory must exist.
It is opened with a write-ahead log and `synchronous = FULL`. One table,
`dispatch`:

| Column | Holds |
|---|---|
| `intent` | The intent's event id; primary key |
| `board`, `card_d`, `card_version` | The card version dispatched; unique together |
| `claimed_at` | The `now` of the claiming call |
| `failed` | The refusal code of a failed run |
| `request` | The signed request of a finished run, as JSON |

A row with neither `failed` nor `request` is running: live or stopped, as above.
The code deletes no row.

One responder per file: it takes an exclusive lock on `<file>.lock`, named after
the file's resolved path, and holds it while it lives. A second responder, in
this process or another, gets `state_in_use`. The lock is local to one host.

## The request

A kanban approval request built by the kit for the card and the approval column,
with `result`, `run` and `card_version` (the event id of the version worked
from) added. The `reasoning` in its content is the kit's sentence followed by
the responder's note:

```text
Move card "<title>" to column "<column id>" — SIMULATION. Result: <result>. Run record: <run>
```

The responder refuses a signed answer whose kind, tags, content, author or
signature differ from what it asked, which is dated earlier, or which is dated
more than 7 days after `now`.

It asks the signer for kind 31402 only. It does not sign a decision or a card,
apply a result, or raise a `vault-` case. A person's client writes
`pending_move` and then the move
([why](../design/agent-responder.md#the-result-lives-on-the-request)).

## Tests

`cargo test --locked -j 4 -p stratum-responder`. See the
[operator page](../guides/agent-responder.md).
