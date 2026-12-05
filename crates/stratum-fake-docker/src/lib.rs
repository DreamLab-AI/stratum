//! A fake of the Docker Engine API subset the runner uses, for tests only.
//!
//! **Unpublished, test support.** It is never put in an image or in the
//! deployment workspace.
//!
//! The fake listens on a Unix socket and answers the requests the runner's
//! real `bollard` backend makes, so the runner's request building (bind
//! `Mounts` and never `Binds`, no `StorageOpt`, logging `none`, network
//! `none`) is recorded and compared with the expected profile without a
//! container daemon. A started "container" is the job image's binary run as
//! a host process in its own process group, so it outlives a killed runner.
//! The fake writes each container's cgroup limit files under its
//! `--cgroup-root` from the create request, or withholds them in its
//! ignore-limits mode. Behaviour switches (create delay, create timeout,
//! ignored limits, a daemon restart that exits everything with 137) are set
//! through a control route under `/_fake/v1/` on the same socket. Any API
//! call outside the pinned subset is answered 501, so an unexpected call
//! fails loudly.
