//! Step 5, slice 5a controller tests: the restore hold. A node restored
//! from a backup stays held, with no relay connection, no inbound wrap and
//! no federated answer, until the administrator's signed release. Each test
//! is named after the contract row (FR) it evidences
//! (`docs/expectations/step-5.md`).
//!
//! | Module | Covers |
//! |---|---|
//! | `common` | the Step 2 harness (`tests/step2/common.rs`), included as is |
//! | `peer` | the Step 4e peer signer, included as is |
//! | `backups` | FR25 to FR32: the backups the node holds, listed and deleted |
//! | `hold` | FR2, FR4 and the apply rule: the wrap path, the release route, the hold across a restart |
//! | `receipts` | DR4 to DR15 of the delivery receipts (D07, `docs/expectations/federation-receipts.md`) |
//! | `relay` | FR1 and FR3 against a counting listener; FR6 on two nodes, an in-process relay, a backup and a restore |

#[path = "../step2/common.rs"]
#[expect(
    dead_code,
    reason = "the Step 2 harness is shared whole; Step 5a uses part of it"
)]
mod common;
#[path = "../step4e/peer.rs"]
#[expect(
    dead_code,
    reason = "the Step 4e peer is shared whole; Step 5a uses part of it"
)]
mod peer;

mod backups;
mod hold;
mod receipts;
mod relay;
