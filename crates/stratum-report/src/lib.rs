//! The report application and the test probe.
//!
//! **Unpublished.** This crate is internal to a Stratum node; it is built
//! into the `report` and `probe` job images.
//!
//! - **`stratum-report`** reads the listing of `reports-input/` in the
//!   owner's pod through the lease socket and writes
//!   `reports/<installation>-<period>.json` with `If-None-Match: *`. The
//!   body names the installation, the period, the period's start and end,
//!   and the SHA-256 and length of the listing it read. On 412 it reads the
//!   existing resource: if its installation and period match, the result is
//!   `existing`, otherwise `conflict`. It never overwrites a resource. A
//!   pause file in `reports-input/` makes it wait between its read and its
//!   write, so a withdrawal can land mid-flight.
//! - **`stratum-probe`** runs one probe per subcommand (mount table,
//!   network, each limit, a `HEAD` loop, a request flood, a chosen exit
//!   code), so the isolation and enforcement checks have a job to observe.
//!
//! Both use `stratum-node-sdk` for the environment, the lease socket and the
//! retry table.
