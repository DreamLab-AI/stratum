# Federation expectations: delivery receipts

Source decision: D07 in [ADR](../design/ADR.md) ("distinguish transport acceptance from durable delivery"). Transport: the Step 4a federation worker, unchanged. The memory exchange that shares it has its own contract, [Step 4e](step-4e.md).

## Status of this contract

Revision 1 (2 January 2027), written before the build. It is the contract for one new message kind on the wire between nodes, one new outbox state and store schema 12. It reaches a node with the next release that contains it.

**store** is `cargo test -p stratum-store`. **node** is `cargo test -p stratum-controller --test step5a receipts::`: a real node with an in-process signer, and a peer node's real signer that seals what it sends. **relay** is the same suite with two nodes and an in-process relay over TLS.

## What a sender can tell

| Outbox state | Means |
|---|---|
| `queued` | On this node, waiting for the relay or for a retry. |
| `published` | The peer's relay accepted it. Nothing is known of the peer. |
| `committed` | The peer's node said, under its own key, that it wrote the message to its inbox. |
| `failed` | Cancelled: the peer was withdrawn before delivery. |

`published` is a final state as well as a step on the way: a message to a peer that sends no receipt stays `published`, without an error and without a retry, until the prune removes it after seven days. `committed` says the peer's node holds the message. It does not say that a person read it.

## The wire

A receipt is a rumor of kind **24512** (`FEDERATION_RECEIPT_KIND` in `stratum-node-core`), sealed and gift-wrapped as every federation message is (NIP-59), from the node that committed the message to the node that sent it.

| Field | Value |
|---|---|
| `kind` | `24512` |
| `tags` | `["p", <the sender's node key, hex>]` and exactly one `["e", <the message's rumor ID, 64 lower-case hex>]` |
| `content` | The fixed word `committed` (the signer wraps no empty content). A receiver does not read it. |
| `created_at` | When the receipt was made |

It carries nothing else: no content of the message, no member, no reason. The number is provisional, as 24510 and 24511 are: it is in the ephemeral range and never seen unwrapped on a relay.

## The rules

**Permission.** The kind is allowed per peer like any other. A receipt crosses only when the receiving node lists 24512 for the sender and allows it outbound, and the sending node lists 24512 for the receiver and allows it inbound. Kind 14 stays the only default, so upgrading a node changes nothing it sends until its administrator adds the kind (`stratum federation peer add … --kind 14 --kind 24512`; `--kind` replaces the list).

**Sending.** The inbox row and the mark that a receipt is due are written in one transaction, so a stop between the commit and the receipt loses nothing. The worker then has the signer wrap the receipt, and puts it in the outbox and clears the mark in one transaction. One commit gives one receipt: a duplicate of the message gives none. A refused message gives none. While federation egress is off or the node is held after a restore, the mark waits. A withdrawal of the peer clears its marks.

**Which messages.** Every kind but the two memory kinds, whose answer is their receipt, and the receipt itself, which is never receipted.

**Accepting.** The sender of a receipt is the key that signed its seal. A receipt moves a message to `committed` only if that sender is a trusted peer allowed inbound and allowed kind 24512, the `e` tag names a message in this node's outbox, that message was sent **to that peer**, its kind is one that is receipted, and it is `queued` or `published`. `queued` counts because the receipt can overtake the relay's own answer. The change and its `federation.message_committed` audit record are one transaction. Any other receipt changes nothing in the store. A receipt is not kept in the inbox.

**An administrator cannot send one.** `POST /api/v1/federation/messages` refuses kind 24512 (400): a receipt is the node's statement about its own commit.

## Nodes and clients of different versions

| Sender | Receiver | Result |
|---|---|---|
| With receipts | Before receipts | The message is committed there and stays `published` here. |
| Before receipts | With receipts, kind not listed for that peer | No receipt is sent. |
| Before receipts | With receipts, kind listed for that peer | A receipt is sent. The older node refuses a kind it does not list, counted in its `federation.message_rejected` record; if its administrator listed 24512, it stores an inbox row whose content is the word `committed`. Either way its message stays `published`. |

A `stratum` client or telemetry daemon from before receipts does not know the state `committed` and cannot read a message list that contains one. Upgrade them before adding the kind to a peer.

## Store schema 12

Forward only, in the transaction that opens the file. `federation_outbox` is rebuilt to admit `committed`, every row kept as it was, and `federation_inbox` gains `receipt` (`none`, `due` or `sent`), `none` for every row already there: a message committed before the upgrade is not receipted. Opening a schema 12 file again changes nothing. A build that knows schema 11 refuses a schema 12 file; the way back is a restore of a schema 11 backup.

## Cases

| # | Expectation | How |
|---|---|---|
| DR1 | A populated schema 11 file opens at schema 12 with every row of every table unchanged, one `store.migrated` record more, and the audit chain valid. | store |
| DR2 | Opening it again migrates nothing and writes nothing. | store |
| DR3 | A migration that fails part-way leaves the schema 11 file as it was. | store |
| DR4 | Two nodes that both list the kind: the sender's message goes to `committed`, with one `federation.message_committed` record. | relay |
| DR5 | New sender, older receiver: the message stays `published`, with no error, no retry and no further attempt. | node |
| DR6 | Older sender, new receiver: with the kind not listed, nothing is sent; with it listed, one receipt is sent, and the lack of any reaction changes nothing. | node |
| DR7 | A receipt from a peer other than the one the message was sent to changes nothing. | store, node |
| DR8 | A receipt for an unknown message, with no `e` tag, with two, or with one that is not a rumor ID changes nothing. | store, node |
| DR9 | A receipt delivered twice, in one wrap or in two, gives one state change and one audit record. | store, node |
| DR10 | A receipt that arrives after the message was cancelled or pruned changes nothing; one that arrives before the relay's own answer counts, and the relay's answer is still recorded. | store |
| DR11 | A receipt from a withdrawn peer, or one not allowed inbound or not allowed the kind, is refused and counted like any refused message. | store |
| DR12 | A duplicate of a message, a refused message, a memory kind and a receipt give no receipt. | store, node |
| DR13 | A receipt due when the node stops is sent after it starts; one due while egress is off or the node is held waits. | store, node |
| DR14 | A receipt's rumor holds the two tags and the fixed word, and nothing of the message. | node |
| DR15 | The administrator's send route refuses kind 24512. | node |
| DR16 | The prune removes a `committed` message after the retention, as it does a `published` one. | store |
