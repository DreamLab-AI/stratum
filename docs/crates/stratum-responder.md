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

The crate has no tag name and no event format of its own. `AGENT_COL_TAG`,
`PROMPT_TAG`, `RESULT_TAG`, `RUN_TAG` and `CARD_VERSION_TAG` are the kit's
(`nostr-bbs-core`, pinned at `1.0.0-beta.29`), and so are the builders and
readers of the intent and of the request. The module `provisional`, which named
the five tags until the kit did, is deleted.

## The intent

A kind-38000 event with one each of `d`, `p`, `actor`, `a`, `board`, `card_d`,
`card_version` and `prompt`, and the board's `zone`. `card_version` is the event
id of the card version the person dispatched. The content is a JSON object with
`"type": "kanban_card_task"`, a string `instructions` of at most 65,536 bytes
and no other field.

The kit builds it (`create_agent_prompt_intent_signer`) and reads it
(`parse_agent_intent`). The responder reads it with the kit's reader and with
its own rules, and both have to pass. The `d` is `kanban-intent:` and a digest
of the card version, the agent, the prompt and the content (`agent_intent_d`):
each dispatch has its own, and an intent without it, or with another, is
refused. The kit's builder also writes an `expiration` seven days ahead; the
responder's own limit is `max_intent_age_secs`.

The card is found by its board and `d` tag: among the stored versions that
verify, the kit's fold of the board's own versions (`fold_board_cards`: those
that name the board and carry its zone) gives the current one. A version that
names the board with another zone, or none, is not the board's; if one of those
would be current by the bare fold, the card is refused as `card_changed`. Its column is that of the version
`card_version` names, or of the current one if that version is not there. The
worker is given the card as the responder read it.

The agent reads the board and card as any reader does, so it needs read access
to the card's zone.

## Order of checks

The first failing check wins. A card with no `title` tag is read as "Untitled",
as the kit reads it.

1. Both gates enforce (`gates_not_enforcing`).
2. The intent is well formed and verifies (`bad_intent`), as
   [above](#the-intent), with a board and card coordinate that agree and the
   `d` the kit derives. An `expiration` tag is optional: at most one, a plain
   decimal number. So is a `zone` tag here: two are refused.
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
   asked. At least one version of the card verifies and is the board's
   (`card_changed`); one `agent_col` for the card's column names this agent,
   and the kit's reader (`agent_column`) finds the same: a tag of exactly four
   elements, on a board with no `zk` tag (`board_not_binding`).
10. An approval column follows that column directly, by the board's order and
    by the kit's reader, which needs every column to have an order of its own
    and an id of its own (`no_approval_column`).
11. The current version is the one `card_version` names, is not deleted or
    already pending, is in that column, and is by the author `a` names
    (`card_changed`). It carries no `zk` tag (`encrypted_card`).
12. The title, card `d` tag, board `d` tag, column ids and zone are each at
    most 200 characters; the title, card `d` tag and column ids hold nothing on
    the list in AR25 of the [contract](../expectations/agent-responder.md) and
    have a visible character (emoji joiners pass; the flags of England,
    Scotland and Wales and some rare name variants are refused); the board coordinate and zone hold no control,
    invisible or text-direction characters; neither the title nor the
    approval column id holds a quotation mark or a character drawn like one,
    two apostrophes side by side, a dash other than a hyphen, or white space
    other than U+0020 (the exact characters are in AR25, with what the list
    does not catch and the ordinary text it refuses); and
    the kit's own rule for the title, the card `d` tag and the approval column
    (`quoted_request_text`) passes (`unsafe_text`). The card's text is at most 65,536
    bytes (`card_too_large`). Then intent, card and board name one zone; a
    board without one is refused (`zone_mismatch`).
13. The prompt is the board's and is a reference the kit reads
    (`prompt_mismatch`), its bytes number at most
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
The prompt and the result also carry `#sha256=` and 64 lower-case hex digits.

A reference also has to be one the kit reads (`PinnedRef` for a prompt and a
result, `RunRef` for a run): the host is a lower-case DNS name or a dotted IPv4
address, with an optional port that has no leading zero; there is no IPv6
literal; the path and query hold no malformed `%` escape and none of `"`, `<`,
`>`, `^`, `` ` ``, `{`, `|` and `}`; and a run reference has at most one
fragment. Neither rule is an address policy: a host that names a loopback or
private address passes both.

## Refusal codes

An `Error` holds the `refusal`, and two flags.

| Flag | `true` when |
|---|---|
| `spent` | This call found or made a claim on the intent: it will not run or be signed again |
| `stored` | This call withheld a request that is recorded: at step 18, or on a repeat whose check of the agent or the board's author failed, or whose stored request is not in the form signed today |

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
| `encrypted_card` | The card carries a `zk` tag: it is encrypted to its zone, and the kit writes no request for it |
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
| `signer_refused` | The signer refused, with its reason, or returned an event other than the one asked for, or one dated more than 7 days after `now`. Also a repeat whose stored request the bridge would not let through today |
| `unavailable` | A lookup or the state file failed |

A reason from the worker or the signer is cut to 500 characters.

## Once only

The claim is one insert, made before the worker runs. A repeat of the same
intent is answered after steps 1 to 3:

| The claim is | Answer |
|---|---|
| Finished | The stored request, after the checks of the agent (step 8) and of the board author's standing (step 9) are made again, and if the kit's reader takes it as a result request with the simulation note. One it does not take, such as one stored by a version pinned to kit `1.0.0-beta.26`, is withheld as `signer_refused` with `spent` and `stored` true. The intent's age, the board event and the card are not looked at |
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

The kit's result request (`create_card_result_approval_request_signer`) for the
card version read after the work and the approval column. The responder adds
nothing to what the kit builds and sets only its date. It has eleven tags, each
once: `d` (a case id beginning `kanban-approval:`), `k`, `a`, `board`, `card_d`,
`target_col`, `card_text`, `zone`, `result`, `run` and `card_version` (the event
id of the version worked from). `card_text` is the kit's digest of the card's
title and text: the relay's gate admits an approved move of that text only.

The content is a JSON object. Its `fields` repeat `board`, `card_d`,
`card_title`, `card_version`, `result`, `run` and `target_col`; its `risk_tier`
is the kit's. Its `reasoning` is three lines:

```text
Move card "<title>" to column "<column id>" — SIMULATION: this result is from a simulated run, not a live one
Result: <result>
Run: <run>
```

The first line is the kit's sentence and, after the dash, the responder's
note. The kit's reader (`read_card_result`) takes a request only when its text
is that sentence, an optional note on the same line, and those two last lines,
so the note is the one place for the word `SIMULATION`, and it stands before
the result. No kind-31402 reaches the signer unless the kit's reader takes it
as a result request and its first line ends with the note.

The kit writes the title and the column id as JSON string literals. Of the
characters the responder lets through, that changes one: a backslash is
doubled, so a card titled `C:\temp` reads `Move card "C:\\temp" to column …`.
Other characters stand as they are, non-ASCII ones included. A double
quotation mark would be written `\"`, but the responder refuses a title or an
approval column id that holds one (step 12). `fields.card_title` holds the
title unchanged, and so does what the kit's reader returns.

A title and an approval column id have at most 200 characters each, so the
note starts at most 828 characters along the first line (two texts of 200
backslashes), which is 830 bytes; the most in bytes is 1,630, with 200
characters of four bytes in each. A client that shows less of the line than
that may not show the note. Within the quotation marks the words are the
card author's, and a reference's words are the worker's: neither is judged.
The refusal of quotation marks at step 12 is a list of characters and not a
guarantee: a font may draw some permitted sequence like a closing quotation
mark, for instance two apostrophes with a zero-width joiner between them, or
U+05F2. What protects the label is that the note is always last on the first
line and that the bridge refuses anything the kit's reader does not take, so
an approver should read the line to its end
(AR25 and the design's
[known limits](../design/agent-responder.md#known-limits)).

The kit's own readers accept the request: `check_request_form`,
`read_card_result`, `card_to_approve`, and the two checks a person's client
makes before it writes `pending_move` and the move
(`check_before_pending_move`, `check_before_move`). The tests in
`tests/kit.rs` build through the responder and read back with each.

The responder refuses a signed answer whose kind, tags, content, author or
signature differ from what it asked, which is dated earlier, or which is dated
more than 7 days after `now`.

It asks the signer for kind 31402 only. It does not sign a decision or a card,
apply a result, or raise a `vault-` case. A person's client writes
`pending_move` and then the move
([why](../design/agent-responder.md#the-result-lives-on-the-request)).

## Tests

`cargo test --locked -j 4 -p stratum-responder`. See the
[operator page](../guides/agent-responder.md). `tests/kit.rs` holds the tests
that read the responder's intent and request with the kit's own readers; a move
of the kit's pin is checked against them first.
