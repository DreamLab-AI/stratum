//! `stratum-deploy`: the guided host deployment of a Stratum node.
//!
//! It runs as root on the host and drives the existing scripts
//! (`stratum-instance`, `stratum-host.sh`) one stage at a time. For each stage
//! it says what the stage does and why, shows every command, and runs them
//! only after the operator answers. It never reimplements a script, never
//! opens a port, edits a firewall or starts a tunnel, and never takes a secret
//! key. See `docs/expectations/guided-deployment.md` (rows GD10 to GD19 and
//! GD25 to GD29) and `docs/crates/stratum-deploy.md`.
//!
//! Everything the flow reads goes through [`facts::Facts`], everything it runs
//! through [`exec::Executor`], and everything it asks through
//! [`ui::Prompter`], so [`testing`] can replace all three with a fake host.

pub mod check;
pub mod claim;
pub mod error;
pub mod exchange;
pub mod exec;
pub mod facts;
pub mod images;
pub mod instance;
pub mod names;
pub mod node;
pub mod preflight;
pub mod resolved;
pub mod runner;
pub mod sanitize;
pub mod stages;
pub mod state;
pub mod testing;
pub mod ui;
