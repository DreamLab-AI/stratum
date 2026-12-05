//! Step 3b-2 controller tests: isolated work. A real `stratumd` on its own
//! runtime with pods and work, the in-process `stratum-signer` serving its
//! two sockets, the stand-in pod server, `stratum-work-wire`'s
//! `ScriptedRunner` on `runner.sock` and `ScriptedProxy` on `proxy.sock`,
//! and the controller's `ManualClock`. Each test names the expectation it
//! evidences.
//!
//! | Module | Owner |
//! |---|---|
//! | `common` | the Step 2 harness (`tests/step2/common.rs`), included as is |
//! | `support` | wave 0: [`support::WorkNode`] and the doubles |
//! | `wiring` | wave 0: sockets, flags, restore, and one proof per double |
//! | `api` | engineer D |
//! | `work` | engineer E |
//! | `enforce` | engineer F |
//! | `integration` | the integration engineer |

#[path = "../step2/common.rs"]
#[expect(
    dead_code,
    reason = "the Step 2 harness is shared whole; each Step 3b-2 module uses part of it"
)]
mod common;

mod api;
mod enforce;
mod integration;
mod support;
mod wiring;
mod work;
