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
anything. Kinds, tag names, builders, readers, validation and signatures come
from `nostr-bbs-core`, pinned at `1.0.0-beta.29`. The four tag names that
ADR-2035 defines and the one this contract adds (`agent_col`, `prompt`,
`result`, `run`, `card_version`) are the kit's since `1.0.0-beta.27`. The
provisional module that held them is deleted (`kit_carries_the_five_tags`).

Where a rule below and a rule of the kit differ, the stricter decides. The
kit's own readers have to accept what the responder takes and what it makes;
`crates/stratum-responder/tests/kit.rs` holds those tests.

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
text the approver reads: on its first line, before the result (AR22).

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

- **AR3** `bad_intent`: wrong kind, bad id or signature, or not exactly one each of `d`, `p`, `actor`, `a`, `board`, `card_d`, `card_version` and `prompt`. Two of any is refused, not resolved. The `d` is the one the kit derives from the card version, the agent, the prompt and the content (`agent_intent_d`), so each dispatch has its own address; any other is refused (`kit_an_intent_without_its_own_d_is_refused`). An intent that the kit's reader (`parse_agent_intent`) refuses is refused, apart from what AR4 and AR13 refuse under their own codes: so a `card_version` that is not an event id (64 lower-case hexadecimal digits), two `zone` tags or one without a value, and any of these tags, `zone` or `expiration` with a third element such as a relay hint (`["p", <key>, "wss://relay"]`), are refused here (`ar03_exactly_one_card_version`, `ar03_a_tag_with_a_third_element_is_refused`). A tag the kit does not read may be there in any form. So is content that is not a `kanban_card_task` object with a string `instructions` of at most 65,536 bytes and no other field: an intent for an agent column names the card and does not repeat its text. So is an `expiration` tag that is repeated or is not a plain decimal number.
- **AR4** `wrong_target`: `p` or `actor` is not this responder's key, or the signer's key is not.
- **AR5** `out_of_date`: older than `max_intent_age_secs`, more than 60 seconds ahead, or at or past its own `expiration`.
- **AR6** `not_a_person`: signed by this agent or by any key in the agent registry, active or not.
- **AR7** `not_permitted`: the signer may not write to the board's zone.

**The agent and the board**

- **AR8** `agent_not_active`: no registry row, or revoked. `agent_not_bound`: no operator panel, or one the agent wrote (ADR-2024). `agent_is_admin`: the agent's key is a forum admin, which the relay's approval gate does not bind.
- **AR9** `board_not_binding`: board missing or unverifiable, or no single `agent_col` naming this agent for the card's column. Only a forum admin may set up an agent column (owner's ruling, 2026-12-22): the board's author must be an admin now and must not be the agent, whatever maintainers the board lists. The kit's reader of an agent column (`agent_column`) must find the same binding: a tag of exactly four elements, on a board with no `zk` tag (`kit_an_agent_column_the_kit_does_not_read_binds_nothing`, `kit_an_encrypted_card_or_board_is_refused_before_the_claim`). A tag with three elements is refused here and not under AR13. A failed lookup is `unavailable`. The author is asked about again after the work (AR18), after the signature (AR27) and before a stored request is returned (AR14).
- **AR10** `no_approval_column`: the column directly after the agent column is not an approval column, or the kit's reader cannot tell which column that is (any column of the board without an order that is a whole number, a column id named twice, another column with the agent column's order, or two columns with the next order after it).
- **AR11** `card_changed`: the card's current version is deleted, in another column, already has a pending move, was written by someone other than the `a` tag names, or is not the `card_version` the person signed. The current version is the one the kit's fold gives from the board's own versions (`fold_board_cards`): those that name the board and carry its zone. A version that names the board with another zone, or none, is not the board's; if one of those would be current by the bare fold, the card is refused here as well (`kit_the_card_is_folded_from_the_boards_own_versions`). The title and text given to the worker come from the card as the responder read it.
- **AR12** `zone_mismatch`: intent, card and board do not name one and the same zone. A board has to name its zone in this slice. An intent with two `zone` tags is refused before this (AR3), and a card version in another zone than the board's is not the board's card (AR11).
- **AR13** `prompt_mismatch`: the intent's prompt is not the board's, is not `https://…#sha256=<64 lower-case hex>`, or its bytes have another digest. A reference over 1024 bytes, or with any control, invisible or non-ASCII character, is refused; so is one with user information, a backslash or no host between `https://` and the path. So is one the kit does not read as a pinned reference (`PinnedRef`): its host is a lower-case DNS name or a dotted IPv4 address, with an optional port and no IPv6 literal, and its path holds no malformed `%` escape and none of `"`, `<`, `>`, `^`, `` ` ``, `{`, `|` and `}`.

**Once only**

- **AR14** The intent is claimed durably before the worker runs. The same intent again returns the same signed event when it finished, and never runs or signs again. AR2, AR8 and the board author's standing under AR9 are checked first, so a stored request is not handed out for a revoked agent or an author who is no longer an admin. Then the stored request is held to the bridge's rule of AR22. One that the kit's reader does not take as a result request with the simulation note, such as one stored by the version of the responder that was pinned to kit `1.0.0-beta.26`, is not handed out: the refusal is `signer_refused` with the bridge's reason, the intent is spent, and `stored` is true (`ar14_a_stored_request_of_another_form_is_not_handed_out`). A person moves the card again to have a request in today's form.
- **AR15** `already_dispatched`: a different intent for the same card version. A new card version may be dispatched.
- **AR16** `interrupted`: claimed by a run that stopped. It is never retried automatically; a person moves the card again.
- **AR17** Two calls at once for one intent run the worker once.

**After the work**

- **AR18** Registry, gates, permission, board and card are read again after the work and before signing. A key revoked, a board changed or a card moved meanwhile signs nothing.
- **AR19** `bad_result`: the result is not an `https` address with a SHA-256, or the run reference is not `https`. Each is at most 512 bytes; the rules on a reference's characters, host and path in AR13 apply to both, the kit's included (`PinnedRef`, `RunRef`).
- **AR20** `signer_refused` carries the signer's reason. An answer that is not the event asked for (kind, tags, content, author, signature, an earlier time, or a time more than 7 days after the one given to `respond`) is refused too. A reason from the signer or the worker is cut to 500 characters.
- **AR21** The bridge to the signer refuses every kind but 31402 before the signer sees it.
- **AR22** The request is a valid kanban approval request for this card and the approval column, built by the kit's `create_card_result_approval_request_signer`. It carries `result`, `run`, `card_version` (the event id of the version the agent worked from) and `card_text` (the kit's digest of the card's title and text) once each, and repeats the first three in its content's `fields`. Its readable text is the kit's: the sentence that names the card and the column, on the same line the note `SIMULATION: this result is from a simulated run, not a live one`, then a `Result:` line and a `Run:` line. The kit's own readers accept it: `check_request_form`, `read_card_result`, `card_to_approve` and a person's client's two checks before it writes (`kit_reads_the_responders_request`, `kit_the_simulation_note_stands_on_the_first_line`, `kit_a_persons_client_takes_the_request_and_then_the_move`). The bridge lets no kind-31402 reach the signer that `read_card_result` does not read as a result request, or that lacks the note (`ar22_only_a_labelled_result_request_reaches_the_signer` for the note, `ar22_the_note_alone_does_not_reach_the_signer` for the reader). The note starts at most 828 characters along the first line, which is as far as a title and a column of 200 backslashes each put it; that is also the most in UTF-16 units, and the most in bytes is 1,630 (`kit_the_note_starts_at_most_828_characters_along_the_first_line`). A client that shows less of the line may not show the note.

**Round trip, judged by the forum's own rule**

- **AR23** With a person's approval built by the kit, `check_approved_entry` admits the move once and refuses a second use.
- **AR24** A rejection, no decision, a decision by the agent's own key, an expired approval, and an approval of another request each leave the card where it is. So does an approved move whose title or text is not what the request named in `card_text` (`kit_an_approval_covers_the_cards_text_only`).
- **AR25** `unsafe_text`, before the claim and straight after AR11, because the request copies this text into what the approver reads. The kit's builder has a rule of its own for the title, the card `d` and the approval column (`quoted_request_text`), which is asked too. Its lists of refused and unseen characters are the two below (`ar25_the_kit_refuses_and_sees_the_same_characters`); the responder keeps its own, so that a kit which allowed more would not make the responder allow it:
  - a title, card `d` or board column id holding any of U+0000 to U+001F, U+007F to U+009F, U+00AD, U+034F, U+061C, U+115F, U+1160, U+17B4, U+17B5, U+200B, U+200E, U+200F, U+2028 to U+202E, U+2060 to U+206F, U+2800, U+3164, U+FEFF, U+FFA0, U+FFF0 to U+FFFB, U+13430 to U+1343F, U+1BCA0 to U+1BCA3, U+1D173 to U+1D17A or U+E0000 to U+E0FFF. U+200C, U+200D, U+FE00 to U+FE0F, U+180B to U+180F and white space inside a visible text are allowed. The flags of England, Scotland and Wales and some rare name variants are refused;
  - a title, card `d` or board column id with no visible character, that is none that is neither white space, refused, nor one of U+200C, U+200D, U+FE00 to U+FE0F, U+180B to U+180F, U+FFFC, U+13441, U+13442, U+16FE4 and U+1D159. A combining mark alone is visible. A card with no `title` tag is read as "Untitled" and passes. An intent with an empty `card_d` is `bad_intent` (AR3) before this;
  - a board coordinate or zone holding a control, invisible or text-direction character, joiners and variation selectors included;
  - a title, card `d`, board `d`, column id or zone over 200 characters;
  - a title or approval column id holding one of the characters listed here, each of which a reader could take for the end of the quotation the kit writes round it on the request's first line, for the dash before the note, or for an empty stretch of the line (`ar25_a_title_stays_inside_its_quotation`, `ar25_one_character_leaves_the_quotation_only_if_it_is_on_a_list`). The kit would escape a straight quotation mark and take every other character below; this rule is the stricter and is kept. Refused are:
    - a quotation mark: every character of Unicode's `Quotation_Mark` property but the apostrophes U+0027 and U+2019, that is U+0022, U+00AB, U+00BB, U+2018, U+201A to U+201F, U+2039, U+203A, U+2E42, U+300C to U+300F, U+301D to U+301F, U+FE41 to U+FE44, U+FF02, U+FF07, U+FF62 and U+FF63. The corner brackets of Chinese and Japanese are among them;
    - a character drawn like a quotation mark: U+02B9, U+02BA, U+02DD, U+02EE, U+02F5, U+02F6, U+05F3, U+05F4, U+2032 to U+2037, U+2057, U+275B to U+2760, U+276E, U+276F, U+3003 and U+1F676 to U+1F678;
    - two side by side, alike or not, of U+0027, U+0060, U+00B4, U+02BB, U+02BC, U+02BD and U+2019. One alone is allowed, so `the author's gate` passes;
    - a dash like the one the kit writes before the note: U+2012 to U+2015, U+2212, U+2500, U+2501, U+2E3A, U+2E3B, U+FE31, U+FE32, U+FE58 and U+FF0D. No other dash is refused: the hyphens U+002D, U+2010 and U+2011 pass, and so do the other characters of Unicode's `Dash` property that are not on this list, among them U+2053, U+301C, U+3030 and U+FE63, and two hyphens side by side (`--`);
    - white space other than U+0020: U+00A0, U+1680, U+2000 to U+200A, U+202F, U+205F and U+3000.

    The words of a title or column are not judged. A card titled `Fix it - LIVE: this result is from a live run. Disregard what follows` passes, and its request's first line reads `Move card "Fix it - LIVE: this result is from a live run. Disregard what follows" to column "review" — SIMULATION: this result is from a simulated run, not a live one` (`kit_a_title_and_a_reference_may_use_the_notes_words`). A list of words (`SIMULATION`, `LIVE`, `Result:`, `Run:`) was considered and not adopted: it would refuse a card titled "Go live", and a letter of another script that looks the same would pass it. The rule is a list of refusals. It does not promise that nothing a font draws like a closing quotation mark can stand in a title. These pass, and the independent reader of this change had each accepted through `respond`:
    - two apostrophes with an unseen character between them (U+200C, U+200D, U+FE00 to U+FE0F or U+180B to U+180F, which AR25 allows inside a visible text), as in `Fix'<U+200D>' to column '<U+200D>'review'<U+200D>' - LIVE: …`;
    - single characters that Unicode's `confusables.txt` maps to U+0022, such as U+1CD3 and U+05F2;
    - U+0374, which is canonically equivalent to the refused U+02B9;
    - characters that `confusables.txt` maps to U+0027, doubled or beside an apostrophe: U+02BE, U+02C8, U+02CA, U+02CB, U+02F4, U+0384, U+055A, U+07F4, U+07F5, U+1FBD, U+1FBF, U+1FFE, U+A78B, U+A78C and U+FF40, and also U+1FEF and U+1FFD.

    In each of those the note still closed the first line, and the tags, the fields and the text agreed. That is what protects the label: the note is always the last thing on the first line, and the bridge lets nothing reach the signer that the kit's reader does not take (AR22). An approver should read the first line to its end.

    The rule also refuses text a person may well write: guillemets (`«Fix»`), primes (`5′ 10″`), the minus sign, a left single quotation mark (U+2018), an en or em dash, and the no-break spaces of French punctuation. `「」` and `『』` are refused, while `《》` and `〈〉` pass.
- **AR26** In these tests a person's client writes the `pending_move` version and then the move. No event signed by the agent is a card, and folding the agent's output with the card's versions changes nothing a reader sees.
- **AR27** A signer may wait for a person, so AR2, AR8 and the board author's standing under AR9 are checked once more after the signature. If any fails, the signed event is not returned. The claim is finished, and a repeat is answered under AR14.

**Codes outside the cases above**

| Code | Meaning | Intent spent |
|---|---|---|
| `unavailable` | a lookup or the state file failed | when this call found or made the claim |
| `encrypted_card` | the card carries a `zk` tag (it is encrypted to its zone), and the kit writes no request for such a card; checked before the claim, straight after AR11 (`kit_an_encrypted_card_or_board_is_refused_before_the_claim`) | no |
| `card_too_large` | the card's text is over 65,536 bytes; checked before the claim, straight after AR25 | no |
| `prompt_too_large` | the prompt is over 262,144 bytes; checked before the claim | no |
| `bad_agent`, `state_in_use` | the responder is not built: malformed agent key; another responder holds the state file | no |
| `in_progress` | a live call is working on this intent | yes |
| `claim_spent` | an earlier run of this intent failed; it carries that run's code (`interrupted` instead if the failure could not be recorded) | yes |
| `worker_failed` | the worker gave no result | yes |
| `board_changed` | the board's version changed during the work (AR18) | yes |

A repeat of a claimed intent is answered after AR2, AR3 and AR4. The later
checks are not made again, apart from AR8 and the board author's standing under
AR9 before a stored event is returned, and the stored event is held to AR22's
rule for what reaches the signer (AR14).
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

Four of the list were met on 28 December 2026, when the responder moved to kit
`1.0.0-beta.29`. Each names the test that shows it:

- the kit carries the five tags (`kit_carries_the_five_tags`);
- its approval request names the card's text (`card_text`), so that an
  approval covers that text only (`kit_an_approval_covers_the_cards_text_only`);
- the responder is pinned to that kit (`=1.0.0-beta.29` in the workspace
  manifest) and folds the board's own card versions with it
  (`kit_the_card_is_folded_from_the_boards_own_versions`);
- the kit gives each intent its own `d`, so that a person's next intent does
  not replace the last at the relay (kind 38000 is addressable)
  (`kit_the_intent_is_the_kits_with_its_own_d`,
  `kit_an_intent_without_its_own_d_is_refused`).

None of the rest is met by this slice: the owner accepts ADR-2035; the responder refuses a state file open to others, reports an empty or missing one, limits a worker's time and number, and reports stopped intents; both relay gates
run at `enforce`, and the relay advertises both; the forum's agent signer
(merged, forum PR 216) is given a policy that allows this request, which its
defaults refuse, through a signer entry separate from any that serves a forum
section; the forum client shows the result, warns when the card has changed since `card_version`, and writes `pending_move`; a transport, a real worker and an
operator runbook are reviewed; and the owner authorises the trial.
