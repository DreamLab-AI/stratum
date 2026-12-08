//! `stratum-skills`: the node's skill store tool.
//!
//! - `audit <root>` reads a directory of skills and writes, per skill, the
//!   commands, MCP servers, endpoints, packages, host paths and credential
//!   variables it appears to need. The output feeds a reviewed table; nothing
//!   installs from it directly.
//! - `closure <paths>` lists the Nix runtime closure an image must carry.
//! - `build` makes the content-addressed store from the reviewed catalogue.
//! - `check` decides, inside a workspace, which skills can work there.
//! - `serve` is the Tier 1 discovery MCP server (`skills_search`, `skills_load`).
//! - `add` and `remove` change the member store on a running node.
//! - `project` writes the node's MCP servers and Tier 0 skills into every harness.
//! - `bundle` stages the workhorse workspace image from Nix store closures.

mod audit;
mod blocks;
mod build;
mod bundle;
mod catalogue;
mod check;
mod closure;
mod edit;
mod layer;
mod ledger;
mod lock;
mod member;
mod profile;
mod project;
mod reach;
mod serve;
mod stdlib;

use std::fs;
use std::io;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "stratum-skills",
    about = "Audit, build, project and check a node's skill store"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Record what each skill under ROOT appears to need, as JSON.
    Audit {
        /// Directory whose subdirectories each hold a `SKILL.md`.
        root: PathBuf,
        /// Write the JSON here instead of standard output.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Print the Nix runtime closure of the given store paths (or links into
    /// the store), one entry per line with its size, then the total.
    Closure {
        /// Store paths, files inside them, or symlinks into the store.
        #[arg(required = true)]
        roots: Vec<PathBuf>,
        /// Print entry names only (for copying), no sizes or total.
        #[arg(long)]
        names_only: bool,
    },
    /// Make the content-addressed skill store from SOURCE and the catalogue.
    Build {
        /// Directory holding one subdirectory per skill.
        #[arg(long)]
        source: PathBuf,
        /// The reviewed catalogue (TOML).
        #[arg(long)]
        catalogue: PathBuf,
        /// The store directory to write (created if absent).
        #[arg(long)]
        out: PathBuf,
        /// Fail at the first skill that cannot be carried, instead of
        /// leaving it out and reporting it.
        #[arg(long)]
        strict: bool,
    },
    /// Check every skill in the store against this environment.
    Check {
        /// The skill store.
        #[arg(long, default_value = "/run/skills")]
        store: PathBuf,
        /// The sidecar relay socket directory.
        #[arg(long, default_value = "/run/sidecars")]
        sidecars: PathBuf,
        /// The MCP registry (`mcpServers` JSON).
        #[arg(long, default_value = "/etc/stratum/mcp.json")]
        mcp: PathBuf,
        /// Also write the JSON report here.
        #[arg(long)]
        json: Option<PathBuf>,
        /// Also write the Markdown report here (otherwise it is printed).
        #[arg(long)]
        markdown: Option<PathBuf>,
    },
    /// Write the MCP registry and the available Tier 0 skills into every
    /// harness under HOME.
    Project {
        /// The harness home.
        #[arg(long, default_value = "/home/stratum")]
        home: PathBuf,
        /// The MCP registry (`mcpServers` JSON).
        #[arg(long, default_value = "/etc/stratum/mcp.json")]
        mcp: PathBuf,
        /// The skill store.
        #[arg(long, default_value = "/run/skills")]
        store: PathBuf,
        /// The sidecar relay socket directory.
        #[arg(long, default_value = "/run/sidecars")]
        sidecars: PathBuf,
        /// Where the ownership ledger (what this projected, per file) is
        /// kept, beside the persistent harness configs. The older list of
        /// server names found there is migrated.
        #[arg(
            long,
            default_value = "/workspace/.stratum-auth/.stratum-projected.json"
        )]
        state: PathBuf,
        /// The workspace profile (TOML); without it only the registry is
        /// projected.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Write the machine-readable report here.
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Stage the workhorse workspace image's build context from the tools
    /// on this host's PATH.
    Bundle {
        /// The image's tool list (`deploy/workhorse/tools.toml`).
        #[arg(long)]
        tools: PathBuf,
        /// The Dockerfile template, with a `# @LAYERS@` line.
        #[arg(long)]
        template: PathBuf,
        /// The context directory to write (replaced).
        #[arg(long)]
        out: PathBuf,
        /// A binary for `/usr/local/bin` (repeat).
        #[arg(long = "binary")]
        binaries: Vec<PathBuf>,
        /// A file for `/etc/stratum` (repeat).
        #[arg(long = "etc")]
        etc: Vec<PathBuf>,
        /// Write the whole context as a tar to standard output (for
        /// `docker build -`); OUT then holds only the small generated parts.
        #[arg(long)]
        tar: bool,
    },
    /// Work with a workspace profile.
    Profile {
        #[command(subcommand)]
        cmd: ProfileCmd,
    },
    /// Serve `skills_search` / `skills_load` / `skills_list` over stdio MCP.
    Serve {
        /// The skill store.
        #[arg(long, default_value = "/run/skills")]
        store: PathBuf,
        /// The sidecar relay socket directory.
        #[arg(long, default_value = "/run/sidecars")]
        sidecars: PathBuf,
        /// The member store layered over the skill store; without it (and
        /// without `STRATUM_SKILLS_MEMBER_STORE`) only the skill store is
        /// served.
        #[arg(long)]
        member_store: Option<PathBuf>,
    },
    /// Add the skill in DIR to the member store, unreviewed, for a running
    /// `serve` to pick up within 30 seconds.
    Add {
        /// A directory holding a `SKILL.md`.
        dir: PathBuf,
        /// The skill's name; by default the directory's name.
        #[arg(long)]
        name: Option<String>,
        /// The reviewed skill store, read to refuse a name it already has.
        #[arg(long, default_value = "/run/skills")]
        store: PathBuf,
        /// The member store to write (created if absent); by default
        /// `STRATUM_SKILLS_MEMBER_STORE`.
        #[arg(long)]
        member_store: Option<PathBuf>,
    },
    /// Remove the skill NAME from the member store.
    Remove {
        /// The skill's name.
        name: String,
        /// The member store; by default `STRATUM_SKILLS_MEMBER_STORE`.
        #[arg(long)]
        member_store: Option<PathBuf>,
    },
}

/// The environment variable naming the member store, for `serve`, `add` and
/// `remove` when `--member-store` is not given.
const MEMBER_STORE_ENV: &str = "STRATUM_SKILLS_MEMBER_STORE";

/// The member store: the flag, else the environment variable when it is set
/// and not empty.
fn member_store(flag: Option<PathBuf>) -> Option<PathBuf> {
    flag.or_else(|| {
        std::env::var_os(MEMBER_STORE_ENV)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
}

/// The member store, for a command that cannot run without one.
fn required_member_store(flag: Option<PathBuf>) -> Result<PathBuf> {
    member_store(flag)
        .with_context(|| format!("no member store: give --member-store or set {MEMBER_STORE_ENV}"))
}

/// What `stratum-skills profile` can do.
#[derive(Debug, Subcommand)]
enum ProfileCmd {
    /// Validate a profile offline (schema, names, clashes) and print its
    /// sha256. Exits non-zero on any error.
    Check {
        /// The profile (TOML).
        #[arg(long)]
        profile: PathBuf,
        /// The MCP registry, to include its server names in the clash check.
        #[arg(long)]
        mcp: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Audit { root, out } => run_audit(&root, out),
        Cmd::Closure { roots, names_only } => run_closure(
            &roots,
            if names_only {
                ClosureView::NamesOnly
            } else {
                ClosureView::Sized
            },
        ),
        Cmd::Build {
            source,
            catalogue,
            out,
            strict,
        } => run_build(
            &source,
            &catalogue,
            &out,
            if strict {
                build::Broken::Stop
            } else {
                build::Broken::Skip
            },
        ),
        Cmd::Check {
            store,
            sidecars,
            mcp,
            json,
            markdown,
        } => run_check(&store, &sidecars, &mcp, json, markdown),
        Cmd::Serve {
            store,
            sidecars,
            member_store: flag,
        } => serve::serve(&store, member_store(flag).as_deref(), &sidecars),
        Cmd::Add {
            dir,
            name,
            store,
            member_store: flag,
        } => run_add(
            &member::Stores {
                reviewed: &store,
                member: &required_member_store(flag)?,
            },
            &dir,
            name.as_deref(),
        ),
        Cmd::Remove {
            name,
            member_store: flag,
        } => run_remove(&required_member_store(flag)?, &name),
        Cmd::Profile {
            cmd: ProfileCmd::Check { profile, mcp },
        } => run_profile_check(&profile, mcp.as_deref()),
        Cmd::Project {
            home,
            mcp,
            store,
            sidecars,
            state,
            profile,
            report,
        } => run_project(
            &project::Paths {
                home: &home,
                registry: &mcp,
                profile: profile.as_deref(),
                store: &store,
                ledger: &state,
                report: report.as_deref(),
            },
            &sidecars,
        ),
        Cmd::Bundle {
            tools,
            template,
            out,
            binaries,
            etc,
            tar,
        } => run_bundle(&bundle::Inputs {
            tools: &tools,
            out: &out,
            binaries: &binaries,
            etc: &etc,
            template: &template,
            tar_stdout: tar,
        }),
    }
}

fn run_bundle(inputs: &bundle::Inputs<'_>) -> Result<()> {
    let report = bundle::bundle(inputs)?;
    // With --tar, standard output carries the tar.
    if inputs.tar_stdout {
        io::stderr().lock().write_all(report.as_bytes())?;
    } else {
        io::stdout().lock().write_all(report.as_bytes())?;
    }
    Ok(())
}

fn run_remove(member: &Path, name: &str) -> Result<()> {
    member::remove(member, name)?;
    writeln!(
        io::stdout().lock(),
        "removed {name} from {}",
        member.display()
    )?;
    Ok(())
}

fn run_audit(root: &Path, out: Option<PathBuf>) -> Result<()> {
    let skills = audit::audit_root(root)?;
    let json = serde_json::to_string_pretty(&skills)?;
    match out {
        Some(path) => {
            fs::write(&path, json).with_context(|| format!("write {}", path.display()))?;
        }
        None => writeln!(io::stdout().lock(), "{json}")?,
    }
    Ok(())
}

/// How `closure` prints its entries.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClosureView {
    Sized,
    NamesOnly,
}

fn run_closure(roots: &[PathBuf], view: ClosureView) -> Result<()> {
    let names_only = view == ClosureView::NamesOnly;
    let sizes = closure::closure(roots)?;
    let mut out = io::stdout().lock();
    let mut total = 0u64;
    for (name, size) in &sizes {
        total += size;
        if names_only {
            writeln!(out, "{name}")?;
        } else {
            writeln!(out, "{size:>14} {name}")?;
        }
    }
    if !names_only {
        writeln!(out, "{total:>14} total ({} store paths)", sizes.len())?;
    }
    Ok(())
}

/// Exits 0 when the store was written, whether or not skills were left out:
/// each one is named on standard error and counted in the summary line.
/// `--strict` turns the first of them into a failure.
fn run_build(source: &Path, catalogue: &Path, out: &Path, broken: build::Broken) -> Result<()> {
    let entries = catalogue::load(catalogue)?;
    let report = build::build(source, &entries, out, broken)?;
    {
        let mut stderr = io::stderr().lock();
        for (name, why) in &report.failed {
            writeln!(stderr, "skipped {name}: {why}")?;
        }
    }
    let rewrites: usize = report.carried.iter().map(|c| c.2).sum();
    let mut stdout = io::stdout().lock();
    for (name, digest, n) in &report.carried {
        writeln!(
            stdout,
            "carried {name} sha256:{} ({n} rewrites)",
            &digest[..12]
        )?;
    }
    writeln!(
        stdout,
        "{} carried, {} not carried, {} skipped as broken, {rewrites} references rewritten; index at {}",
        report.carried.len(),
        report.skipped.len(),
        report.failed.len(),
        out.join("index.json").display()
    )?;
    Ok(())
}

fn run_add(stores: &member::Stores<'_>, dir: &Path, name: Option<&str>) -> Result<()> {
    use time::format_description::well_known::Rfc3339;
    let now = time::OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .context("truncate the time to seconds")?
        .format(&Rfc3339)
        .context("format the time")?;
    let added = member::add(stores, dir, name, &now)?;
    let line = match &added {
        member::Added::New { digest } => format!("added sha256:{}", &digest[..12]),
        member::Added::Unchanged { digest } => {
            format!("unchanged sha256:{} (already in the store)", &digest[..12])
        }
        member::Added::Replaced { digest, previous } => {
            format!("replaced {previous} with sha256:{}", &digest[..12])
        }
    };
    writeln!(
        io::stdout().lock(),
        "{line} in {} as a member-made, unreviewed skill",
        stores.member.display()
    )?;
    Ok(())
}

fn run_check(
    store: &Path,
    sidecars: &Path,
    mcp: &Path,
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
) -> Result<()> {
    let report = check::check(store, sidecars, mcp)?;
    if let Some(path) = json {
        fs::write(&path, serde_json::to_string_pretty(&report)?)
            .with_context(|| format!("write {}", path.display()))?;
    }
    let md = check::markdown(&report);
    match markdown {
        Some(path) => {
            fs::write(&path, &md).with_context(|| format!("write {}", path.display()))?;
            let ok = report.skills.iter().filter(|s| s.available).count();
            writeln!(
                io::stdout().lock(),
                "{ok} of {} skills available; report at {}",
                report.skills.len(),
                path.display()
            )?;
        }
        None => write!(io::stdout().lock(), "{md}")?,
    }
    Ok(())
}

fn run_project(paths: &project::Paths<'_>, sidecars: &Path) -> Result<()> {
    let index = catalogue::Index::read(paths.store)?;
    let available: Vec<String> = index
        .skills
        .iter()
        .filter(|s| s.tier0)
        .filter(|s| {
            s.commands.iter().all(|c| check::probe_command(c).ok)
                && s.sidecars
                    .iter()
                    .all(|x| check::probe_sidecar(sidecars, x).ok)
                && s.credentials
                    .iter()
                    .all(|v| std::env::var(v).is_ok_and(|x| !x.is_empty()))
        })
        .map(|s| s.name.clone())
        .collect();
    let reach = |r: &profile::Requirement| reach::probe(sidecars, r);
    let out = project::project(&project::Inputs {
        paths,
        available: &available,
        reach: &reach,
    })?;
    let mut stdout = io::stdout().lock();
    let omitted = out
        .report
        .features
        .iter()
        .filter(|f| f.status == project::Status::Omitted)
        .count();
    writeln!(
        stdout,
        "projected {} MCP servers; tier 0 linked: {}; unavailable: {}; retired copies: {}; features omitted: {omitted}",
        out.servers,
        if out.linked.is_empty() {
            "none".to_owned()
        } else {
            out.linked.join(", ")
        },
        if out.unavailable_tier0.is_empty() {
            "none".to_owned()
        } else {
            out.unavailable_tier0.join(", ")
        },
        out.retired.len()
    )?;
    for line in out.advisories() {
        writeln!(stdout, "{line}")?;
    }
    // A clash writes nothing for its slot but does not stop the rest; the
    // run still fails so that the attach log shows it.
    if !out.report.clashes.is_empty() {
        let mut stderr = io::stderr().lock();
        for c in &out.report.clashes {
            writeln!(stderr, "clash: {c}")?;
        }
        anyhow::bail!(
            "{} unresolved clash(es); nothing was written for them",
            out.report.clashes.len()
        );
    }
    Ok(())
}

fn run_profile_check(path: &Path, registry: Option<&Path>) -> Result<()> {
    writeln!(
        io::stdout().lock(),
        "{}",
        profile::check_file(path, registry)?
    )?;
    Ok(())
}
