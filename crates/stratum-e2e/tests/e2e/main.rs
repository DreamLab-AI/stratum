//! End-to-end scenarios for Steps 2 and 3a against the real binaries.
//!
//! Every test starts its own node: `stratumd serve` with the pod flags, the
//! upstream pod server through `stratum-pod-launch`, and `stratum-gate`, on
//! loopback ports and in temporary directories of its own. The
//! administrator and every tenant act through the real `stratum` client.
//! Every child is killed when its test ends, whatever the outcome. A
//! scenario that must show what reached the pod server puts a recording
//! proxy between the gate and the pod server and, where the controller's
//! calls matter too, a second one between the controller and the pod
//! server; otherwise both talk to the pod server directly.
//!
//! The target fails, and does not skip, when `STRATUM_TEST_POD_SERVER` does
//! not name the pod server binary.

mod support;

mod admission;
mod backup;
mod compose;
mod egress;
mod export;
mod isolation;
mod launcher;
mod lifecycle;
mod listen_bind;
mod nonce;
mod profile;
mod quota;
mod refusals;
mod removal;
mod repair;
mod restart;
mod restore3a;
mod secrets;
mod step3b1;
mod step3b2_enforce;
mod step3b2_restore;
mod step3b2_work;
mod step3b3_restore;
mod step3b3_workspace;
mod suspension;
mod vault;
