//! Step 3b-3 controller tests: workspace slots. A real `stratumd` on its
//! own runtime with pods and work, the in-process `stratum-signer`, the
//! stand-in pod server, `stratum-work-wire`'s `ScriptedRunner` on
//! `runner.sock` (with its slot list and scripted reserve and wipe
//! answers) and `ScriptedProxy` on `proxy.sock`, and the controller's
//! `ManualClock`. Each test names the expectation it evidences.
//!
//! | Module | Holds |
//! |---|---|
//! | `common` | the Step 2 harness (`tests/step2/common.rs`), included as is |
//! | `support` | the Step 3b-2 harness (`tests/step3b2/support/mod.rs`), included as is: `WorkNode` and the doubles |
//! | `slots` | the slot reconcile, consent, the scheduler and launch (E3b.28) |
//! | `api` | the administrator's slot routes, invitations and redemption (E3b.29) |
//! | `review` | the correctness review's findings F1 to F7, one test each |

#[path = "../step2/common.rs"]
#[expect(
    dead_code,
    reason = "the Step 2 harness is shared whole; each Step 3b-3 module uses part of it"
)]
mod common;

#[path = "../step3b2/support/mod.rs"]
#[expect(
    dead_code,
    reason = "the Step 3b-2 harness is shared whole; each Step 3b-3 module uses part of it"
)]
mod support;

mod api;
mod review;
mod sessions;
mod slots;
mod voice;
