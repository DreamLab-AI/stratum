//! The pod proxy: the only path from a job container to a pod.
//!
//! **Unpublished.** This crate is internal to a Stratum node.
//!
//! A job container has no network. Its one way out is the lease socket
//! `/run/stratum/pod.sock`, which this process binds for each current lease
//! at `<lease dir>/<lease>/pod.sock` (directory mode 0750, socket mode 0660,
//! set with `chmod` after `bind`). On each request the proxy:
//!
//! 1. parses the bytes with the gate's strict HTTP/1.1 grammar
//!    (`stratum_gate::wire`), because every container is treated as hostile;
//! 2. checks the lease secret the job presents against the hash in the
//!    controller's lease view, in constant time, and only against the lease
//!    of the socket it arrived on (`stratum_work_wire::lease`);
//! 3. checks the method and path against the installation's grant, applies
//!    its per-key buckets, body budget and concurrency limit;
//! 4. asks the signer's application socket for a NIP-98 signature with the
//!    installation's key (`stratum_signer::client::AppClient`); and
//! 5. forwards the request once to the gate's proxy listener and relays the
//!    answer.
//!
//! It learns which leases exist by long-polling the controller's
//! `proxy.sock` (`GET /internal/v1/leases`), with the same newest-boot-wins
//! and 300 s lease rule as the gate's directory poll, and it relays each
//! job's result to `POST /internal/v1/results`. When the controller has not
//! answered for 310 s it refuses every lease request with 503
//! `lease_expired`.
//!
//! The wire types it speaks are in `stratum-work-wire`; the request grammar
//! and token buckets are the gate's own, reused through its `wire` module.
