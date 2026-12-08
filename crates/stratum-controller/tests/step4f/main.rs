//! Step 4f, slice 1, controller tests: calendar schedules and fair limits
//! (`docs/expectations/step-4f.md`, prefix SJ). A real `stratumd` on its
//! own runtime with pods and work, the in-process `stratum-signer`, the
//! stand-in pod server, `stratum-work-wire`'s `ScriptedRunner` on
//! `runner.sock` and `ScriptedProxy` on `proxy.sock`, and the controller's
//! `ManualClock`. Each test names the expectation it evidences.
//!
//! | Module | Holds |
//! |---|---|
//! | `common` | the Step 2 harness (`tests/step2/common.rs`), included as is |
//! | `support` | the Step 3b-2 harness (`tests/step3b2/support/mod.rs`), included as is: `WorkNode` and the doubles |
//! | `helpers` | applications, installs, the schedule route and the clock's marks |
//! | `routes` | installing and changing a schedule through the tenant routes (SJ6 to SJ10, SJ25, SJ28) |
//! | `scheduler` | the scheduler worker against the manual clock (SJ12 to SJ24) and backup and restore (SJ30) |

#[path = "../step2/common.rs"]
#[expect(
    dead_code,
    reason = "the Step 2 harness is shared whole; each Step 4f module uses part of it"
)]
mod common;

#[path = "../step3b2/support/mod.rs"]
#[expect(
    dead_code,
    reason = "the Step 3b-2 harness is shared whole; each Step 4f module uses part of it"
)]
mod support;

mod helpers;
mod routes;
mod scheduler;
