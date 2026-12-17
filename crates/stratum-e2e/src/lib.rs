//! End-to-end tests for Stratum Steps 2, 3a, 3b-1, 3b-2 and 3b-3.
//!
//! This crate holds no library code. Its one test target, `e2e`
//! (`tests/e2e/`), builds the real binaries with cargo and runs them
//! together, per test, on loopback ports the test picks and in temporary
//! directories:
//!
//! - the upstream `solid-pod-rs-server`, named by the environment variable
//!   `STRATUM_TEST_POD_SERVER` and started through the real
//!   `stratum-pod-launch`;
//! - `stratumd serve` with the pod flags;
//! - `stratum-gate`;
//! - the `stratum` client, for the administrator and for every tenant.
//!
//! The suite fails, and does not skip, when `STRATUM_TEST_POD_SERVER` is
//! unset. Each scenario is mapped to the expectations in
//! `docs/expectations/step-2.md`, `docs/expectations/step-3a.md` and
//! `docs/expectations/step-3b.md`; the mappings are in
//! `docs/evidence/step-2/e2e-build.md`, `docs/evidence/step-3/e2e-build.md`
//! and the Step 3b build reports under `docs/evidence/step-3/`. A Step 3a
//! or 3b scenario's name starts with the expectation IDs it covers, such as
//! `e3a_7_…`.
