//! End-to-end tests for Stratum Steps 2 and 3a.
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
//! `docs/expectations/step-2.md` and `docs/expectations/step-3a.md`; the
//! mappings are in `docs/evidence/step-2/e2e-build.md` and
//! `docs/evidence/step-3/e2e-build.md`. A Step 3a scenario's name starts
//! with the expectation IDs it covers, such as `e3a_7_…`.
