//! The job side of a Stratum lease.
//!
//! **Unpublished.** This crate is internal to a Stratum node.
//!
//! A job runs in a container with no network. This library gives it what
//! the node hands it and the one channel it has:
//!
//! - **The environment.** `STRATUM_LEASE_SECRET`, `STRATUM_LEASE_DEADLINE`
//!   (Unix seconds), `STRATUM_POD` (the pod's root path, never a URL),
//!   `STRATUM_INSTALLATION`, `STRATUM_PERIOD`, and for a scheduled
//!   installation `STRATUM_PERIOD_START` and `STRATUM_PERIOD_END`.
//! - **The lease socket client.** Blocking HTTP/1.1 over
//!   `/run/stratum/pod.sock` (or the directory a test passes with
//!   `--lease-dir`), presenting the lease secret on every request. One
//!   request is one signature: a retry is a new request.
//! - **The retry table.** Pressure and outage answers (`gate_unavailable`,
//!   `busy`, `lease_starting`, `lease_expired`, `pod_unavailable`,
//!   `pod_auth_refused`, 502, 504, 429) are retried after 2, 4, 8, 16, 30,
//!   30 … seconds, or after `Retry-After` if longer, and no retry starts
//!   later than 60 s before the lease deadline. Refusals (`lease_revoked`,
//!   `app_forbidden`, `outside_grant`, 401, an empty 403) end the job.
//! - **The result report.** `POST /_lease/v1/result` with the outcome, the
//!   resource, its SHA-256 and its length.
//!
//! It links neither the signer, the store nor `age`, so a job library cannot
//! reach custody code, and it holds no async runtime.
