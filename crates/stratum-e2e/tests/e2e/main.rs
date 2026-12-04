//! End-to-end scenarios for Step 2 against the real binaries.
//!
//! Every test starts its own node: `stratumd serve` with the pod flags, the
//! upstream pod server through `stratum-pod-launch`, and `stratum-gate`, on
//! loopback ports and in temporary directories of its own. The
//! administrator and every tenant act through the real `stratum` client.
//! Every child is killed when its test ends, whatever the outcome.
//!
//! The target fails, and does not skip, when `STRATUM_TEST_POD_SERVER` does
//! not name the pod server binary.

mod support;

mod admission;
mod backup;
mod export;
mod isolation;
mod launcher;
mod lifecycle;
mod nonce;
mod refusals;
mod repair;
mod restart;
