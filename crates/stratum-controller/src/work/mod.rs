//! Isolated work (Step 3b-2): the per-owner locks, the worker wake-ups and
//! the three workers.
//!
//! # Lock order
//!
//! Locks are taken in this order and never the reverse:
//!
//! 1. **The owner lock**, [`OwnerLocks`] (`tokio::sync::Mutex`, one per
//!    owner). A path holds **at most one owner's lock at a time**: a path
//!    that concerns several owners (an application disable) takes them one
//!    after another, releasing each before the next.
//! 2. **The writer lock**, `Pods::writer` (`tokio::sync::Mutex<()>`): key
//!    creation and destruction, backup, archive, provisioning.
//! 3. **The slot lock**, `App::slot_lock` (`tokio::sync::Mutex<()>`, Step
//!    3b-3): one lock for every workspace slot. It is never held across a
//!    wipe; see [`slots`].
//! 4. **`Core`** (`std::sync::Mutex`, through `App::core`). **Never held
//!    across an `.await`**: every store call runs in `spawn_blocking` or in
//!    a short synchronous section. `clippy::await_holding_lock` (denied by
//!    `-D warnings`) catches a `Core` guard held across an `.await`; never
//!    silence it.
//! 5. **The directory reservation** (`Directory::reserve`), taken inside
//!    `Core` before a store transaction and published before `Core` is
//!    released.
//! 6. The `SignerBridge`'s internal mutex (taken inside its methods).
//!
//! Two consequences every caller must respect:
//!
//! - Never hold an owner lock while waiting on something that itself needs
//!   that owner's lock (for example, a worker pass that would lock the same
//!   owner). Hand the work to the worker with [`WorkHandles::wake`]
//!   instead and return.
//! - A launch re-checks the lease, the installation state and the owner's
//!   suspension **under the owner lock**, immediately before it opens a
//!   signing window and again before it records `started`
//!   (`Store::lease_launchable`); a stale completion does nothing.
//!
//! The order is the common brief's. It puts the owner lock *before* the
//! writer lock because a window opened under the owner lock may reconcile
//! with the signer, which waits for the writer lock
//! (`keysync::reconcile_now` with `WriterLock::Wait`).
//!
//! # What lives where
//!
//! | Module | Owner | Holds |
//! |---|---|---|
//! | [`owners`] | wave 0 | [`OwnerLocks`], [`OwnerWork`](owners::OwnerWork): rule 1 and rule 3 of "What stopped means" |
//! | [`wake`] | wave 0 | [`WorkHandles`], [`wake::WakeCause`], the `App` accessors (`owners`, `work`, `proxy_view`, `runner`) and the configuration accessors |
//! | [`scheduler`] | engineer E | `scheduler::run`: periods, eligible jobs, the launch |
//! | [`launch`] | engineer E | claim → runner create → limits → window → `started` |
//! | [`reconcile`] | engineer E | `reconcile::run`: the 30 s container reconcile and restart recovery |
//! | [`results`] | engineer E | result idempotency behind `POST /internal/v1/results` |
//! | [`runner`] | engineer E | the runner's node DID check and container bookkeeping |
//! | [`enforce`] | engineer F | `enforce::run`: signer disable/destroy and stops, by cause |
//! | [`parts`] | engineer F | the `authorisation`, `keys` and `work` parts |
//! | [`slots`] | Step 3b-3 | [`slots::SlotView`], the slot lock, the wiping set and the slot reconcile |
//!
//! The async runner handle is [`crate::runner_client::RunnerHandle`]
//! (`App::runner`).

pub(crate) mod enforce;
pub(crate) mod launch;
pub(crate) mod owners;
pub(crate) mod parts;
pub(crate) mod reconcile;
pub(crate) mod results;
pub(crate) mod runner;
pub(crate) mod scheduler;
pub(crate) mod slots;
pub(crate) mod wake;

pub(crate) use owners::OwnerLocks;
pub(crate) use wake::WorkHandles;
