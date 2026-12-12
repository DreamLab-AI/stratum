//! Step 4e controller tests: memory access from a federated node. A real
//! `stratumd` on its own runtime with pods, the in-process
//! `stratum-signer`, the stand-in pod server and the controller's
//! `ManualClock`. Each test is named after the contract row (MG) it
//! evidences.
//!
//! | Module | Covers |
//! |---|---|
//! | `common` | the Step 2 harness (`tests/step2/common.rs`), included as is |
//! | `support` | a node with memory grants, peers and grant bodies |
//! | `peer` | a peer node's signer, a stand-in grant socket, signed requests |
//! | `grants` | the grant routes: MG1 to MG7, MG9 |
//! | `answer` | the granting node's answer: MG11 to MG24; MG9 after a restart without grant sockets; the prune of executed requests; refusals before a grant, aggregated per peer |
//! | `remote` | the asking node: MG29, MG30, the prune of remote requests, and a round trip between two nodes |
//! | `admin_message` | the Step 4a administrator message, held to the escaped content measure |
//! | `inbox` | inbound wraps from senders the node does not trust: one audit record per sender a minute, and wraps dated ahead refused unread |

#[path = "../step2/common.rs"]
#[expect(
    dead_code,
    reason = "the Step 2 harness is shared whole; Step 4e uses part of it"
)]
mod common;

mod admin_message;
mod answer;
mod grants;
mod inbox;
mod peer;
mod remote;
mod support;
