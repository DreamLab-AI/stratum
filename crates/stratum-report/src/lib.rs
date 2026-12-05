//! The report application and the test probe.
//!
//! **Unpublished.** This crate is internal to a Stratum node; it is built
//! into the `report` and `probe` job images.
//!
//! - **`stratum-report`** ([`report`]) reads the listing of
//!   `reports-input/` in the owner's pod through the lease socket and writes
//!   `reports/<installation>-<period>.json` with `If-None-Match: *`. The
//!   body names the installation, the period, the period's start and end,
//!   and the SHA-256 and length of the listing it read. On 412 it reads the
//!   existing resource: if its installation and period match, the result is
//!   `existing`, otherwise `conflict`. It never overwrites a resource. A
//!   pause file in `reports-input/` (`stratum-report.pause`) makes it wait
//!   between its read and its write, so a withdrawal can land mid-flight.
//! - **`stratum-probe`** ([`probe`]) runs one probe per subcommand (mount
//!   table, network, the cgroup files, each limit, a `HEAD` loop, a request
//!   flood, a refusal per case, a chosen exit code), so the isolation and
//!   enforcement checks have a job to observe. Its `workspace-*` probes
//!   act on the job's workspace slot: what it is (`workspace-stat`), a
//!   file written and read back, the names at its root, a fill until the
//!   filesystem refuses, entries planted for a wipe to remove, and an
//!   attempt to run an executable from it. With no subcommand it runs
//!   the plan in `reports-input/probe-plan.json` and writes each outcome
//!   into `probe/`.
//!
//! Both binaries take `--workspace-dir <dir>` (default `/workspace`), which
//! the fake container engine appends for a job with a slot; the report
//! accepts it and does not use it.
//!
//! Both use `stratum-node-sdk` for the environment, the lease socket and the
//! retry table. Their manifests are `manifests/report.json` and
//! `manifests/probe.json` in this crate.

pub mod probe;
pub mod report;
