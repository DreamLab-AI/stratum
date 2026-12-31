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
//! - `add` and `remove` change the member store on a running node; `add`
//!   exits 3 when that store is full.
//! - `project` writes the node's MCP servers and Tier 0 skills into every harness.
//! - `bundle` stages the workhorse workspace image from Nix store closures.
//! - `tool-filter` starts a stdio MCP server and passes a harness only the
//!   tools a profile grants.

mod audit;
mod bindings;
mod blocks;
mod build;
mod bundle;
mod catalogue;
mod check;
mod closure;
mod edit;
mod filter;
mod hub;
mod layer;
mod ledger;
mod lock;
mod member;
mod profile;
mod project;
mod reach;
mod serve;
mod stdlib;
mod text;

use std::fs;
use std::io;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    version,
    name = "stratum-skills",
    about = "Audit, build, project and check a node's skill store"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, clap::Args)]
struct BuildArgs {
    /// Directory holding one subdirectory per skill. Needed with
    /// `--catalogue`; a store made only from modules has neither.
    #[arg(long, required_unless_present = "module", requires = "catalogue")]
    source: Option<PathBuf>,
    /// A skill module to add: a directory with its own catalogue.toml and
    /// one complete directory per skill. Repeat it for several modules.
    #[arg(long, value_name = "DIR")]
    module: Vec<PathBuf>,
    /// Reviewed replacements with their own catalogue.toml and complete skill directories.
    #[arg(long)]
    overlay: Option<PathBuf>,
    /// Member-private directory containing the reviewed application catalogue, profile and skills.
    #[arg(long, requires = "base_profile")]
    bindings: Option<PathBuf>,
    /// Existing profile to combine with the bound applications in OUT/profile.toml.
    #[arg(long, requires = "bindings")]
    base_profile: Option<PathBuf>,
    /// The reviewed catalogue (TOML). Needed with `--source`.
    #[arg(long, required_unless_present = "module", requires = "source")]
    catalogue: Option<PathBuf>,
    /// The store directory to write (created if absent).
    #[arg(long)]
    out: PathBuf,
    /// Fail at the first skill that cannot be carried, instead of
    /// leaving it out and reporting it.
    #[arg(long)]
    strict: bool,
}

#[derive(Debug, clap::Args)]
struct Sockets {
    /// The sidecar relay socket directory.
    #[arg(long, default_value = "/run/sidecars")]
    sidecars: PathBuf,
    /// Private pod sockets. Defaults to /run/member-apps for bound stores, otherwise --sidecars.
    #[arg(long)]
    member_apps: Option<PathBuf>,
}

impl Sockets {
    fn apps(&self, store: &Path) -> &Path {
        self.member_apps.as_deref().unwrap_or_else(|| {
            if store.join("profile.toml").is_file() {
                Path::new("/run/member-apps")
            } else {
                &self.sidecars
            }
        })
    }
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
    Build(BuildArgs),
    /// Check every skill in the store against this environment.
    Check {
        /// Profile with resident routes and workspace command requirements. Defaults to the bound store or /etc/stratum/profile.toml.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// The skill store.
        #[arg(long, default_value = "/run/skills")]
        store: PathBuf,
        #[command(flatten)]
        sockets: Sockets,
        /// The MCP registry (`mcpServers` JSON).
        #[arg(long, default_value = "/etc/stratum/mcp.json")]
        mcp: PathBuf,
        /// Also write the JSON report here.
        #[arg(long)]
        json: Option<PathBuf>,
        /// Also write the Markdown report here (otherwise it is printed).
        #[arg(long)]
        markdown: Option<PathBuf>,
        /// The member store, whose skills are checked too and marked as
        /// member-made; by default `STRATUM_SKILLS_MEMBER_STORE`, and
        /// without either only the skill store is checked.
        #[arg(long)]
        member_store: Option<PathBuf>,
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
        #[command(flatten)]
        sockets: Sockets,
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
        /// The member store; by default `STRATUM_SKILLS_MEMBER_STORE`. Its
        /// skills are linked into a harness only when the profile says
        /// `[skills] member = "link"`.
        #[arg(long)]
        member_store: Option<PathBuf>,
    },
    /// Stage the workhorse context from local Nix tools or a pinned toolchain image.
    Bundle {
        /// The image's tool list (`deploy/workhorse/tools.toml`).
        #[arg(
            long,
            required_unless_present = "toolchain_image",
            conflicts_with = "toolchain_image"
        )]
        tools: Option<PathBuf>,
        /// Registry/repository@sha256:digest of a trusted workhorse toolchain.
        #[arg(long)]
        toolchain_image: Option<String>,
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
        /// Keep the torch and CUDA Python packages that each layer's
        /// `prune_env` would drop (about 6 GB), for an image meant for a node
        /// whose runner gives workspaces a GPU (`--workspace-gpu`). Off by
        /// default: the image is pruned.
        #[arg(long, conflicts_with = "toolchain_image")]
        keep_gpu_packages: bool,
    },
    /// Work with a workspace profile.
    Profile {
        #[command(subcommand)]
        cmd: ProfileCmd,
    },
    /// Serve `skills_search` / `skills_load` / `skills_list` over stdio MCP.
    Serve {
        /// Registry of configured MCP servers. Defaults to /etc/stratum/mcp.json when present.
        #[arg(long)]
        mcp: Option<PathBuf>,
        /// Profile with resident routes and workspace command requirements. Defaults to the bound store or /etc/stratum/profile.toml.
        #[arg(long)]
        profile: Option<PathBuf>,
        /// The skill store.
        #[arg(long, default_value = "/run/skills")]
        store: PathBuf,
        #[command(flatten)]
        sockets: Sockets,
        /// The member store layered over the skill store; without it (and
        /// without `STRATUM_SKILLS_MEMBER_STORE`) only the skill store is
        /// served.
        #[arg(long)]
        member_store: Option<PathBuf>,
    },
    /// Add the skill in DIR to the member store, unreviewed, for a running
    /// `serve` to pick up within 30 seconds.
    Add(AddArgs),
    /// Remove the skill NAME from the member store.
    Remove {
        /// The skill's name.
        name: String,
        /// The member store; by default `STRATUM_SKILLS_MEMBER_STORE`.
        #[arg(long)]
        member_store: Option<PathBuf>,
    },
    /// Start a stdio MCP server and pass only the tools of the granted
    /// groups; exits with the server's status.
    ToolFilter(filter::Args),
}

/// What `stratum-skills add` takes.
#[derive(Debug, clap::Args)]
struct AddArgs {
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
    /// The most bytes of skill trees the member store may hold after
    /// this; by default `STRATUM_SKILLS_MEMBER_MAX_BYTES`, else
    /// 268435456 (256 MiB). Over it, nothing is added and the exit
    /// status is 3.
    #[arg(long)]
    member_max_bytes: Option<u64>,
    /// The most skills the member store may hold after this; by default
    /// `STRATUM_SKILLS_MEMBER_MAX_SKILLS`, else 256. Over it, nothing is
    /// added and the exit status is 3.
    #[arg(long)]
    member_max_skills: Option<u64>,
}

/// The environment variable naming the member store, for `serve`, `check`,
/// `project`, `add` and `remove` when `--member-store` is not given.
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

/// One limit on the member store: the flag, else the environment variable
/// `var` when it is set and not empty, else `default`.
///
/// # Errors
///
/// When the variable holds something that is not a whole number. It is never
/// read as the default: a limit somebody set and mistyped would otherwise
/// silently become a different one.
fn member_limit(flag: Option<u64>, var: &str, default: u64) -> Result<u64> {
    if let Some(n) = flag {
        return Ok(n);
    }
    let Some(value) = std::env::var_os(var).filter(|v| !v.is_empty()) else {
        return Ok(default);
    };
    let text = value.to_string_lossy();
    text.trim()
        .parse()
        .ok()
        .with_context(|| format!("{var} is {text:?}, which is not a whole number"))
}

/// The limits `add` holds the member store to, from its two flags, the
/// environment and the defaults.
fn member_limits(max_bytes: Option<u64>, max_skills: Option<u64>) -> Result<member::Limits> {
    Ok(member::Limits {
        max_bytes: member_limit(max_bytes, member::MAX_BYTES_ENV, member::DEFAULT_MAX_BYTES)?,
        max_skills: member_limit(
            max_skills,
            member::MAX_SKILLS_ENV,
            member::DEFAULT_MAX_SKILLS,
        )?,
    })
}

/// Exit status when `add` refuses because the member store is full. Every
/// other failure is 1, and a bad command line is clap's 2.
const EXIT_STORE_FULL: u8 = 3;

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

fn main() -> ExitCode {
    match run(Cli::parse().cmd) {
        Ok(code) => code,
        Err(e) => {
            // The text a `main` that returns the error would print, except
            // that a cause can quote a file and is escaped.
            let shown = text::escaped(&format!("{e:?}"));
            writeln!(io::stderr().lock(), "Error: {shown}").ok();
            if e.downcast_ref::<member::StoreFull>().is_some() {
                ExitCode::from(EXIT_STORE_FULL)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

fn run(cmd: Cmd) -> Result<ExitCode> {
    let done = match cmd {
        // The one command whose exit status is another program's.
        Cmd::ToolFilter(args) => return filter::run(&args),
        Cmd::Audit { root, out } => run_audit(&root, out),
        Cmd::Closure { roots, names_only } => run_closure(
            &roots,
            if names_only {
                ClosureView::NamesOnly
            } else {
                ClosureView::Sized
            },
        ),
        Cmd::Build(args) => run_build(&args),
        Cmd::Check {
            profile,
            store,
            sockets,
            mcp,
            json,
            markdown,
            member_store: flag,
        } => run_check(
            &check::Stores {
                reviewed: &store,
                member: member_store(flag).as_deref(),
            },
            &sockets.sidecars,
            sockets.apps(&store),
            &mcp,
            profile.as_deref(),
            json,
            markdown,
        ),
        Cmd::Serve {
            mcp,
            profile,
            store,
            sockets,
            member_store: flag,
        } => serve::serve(
            &store,
            member_store(flag).as_deref(),
            &sockets.sidecars,
            sockets.apps(&store),
            profile.as_deref(),
            mcp.as_deref(),
        ),
        Cmd::Add(args) => run_add(args),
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
            sockets,
            state,
            profile,
            report,
            member_store: flag,
        } => run_project(
            &project::Paths {
                home: &home,
                registry: &mcp,
                profile: profile.as_deref(),
                store: &store,
                member_store: member_store(flag).as_deref(),
                ledger: &state,
                report: report.as_deref(),
            },
            &sockets.sidecars,
            sockets.apps(&store),
        ),
        Cmd::Bundle {
            tools,
            toolchain_image,
            template,
            out,
            binaries,
            etc,
            tar,
            keep_gpu_packages,
        } => run_bundle(&bundle::Inputs {
            store: Path::new(closure::STORE),
            tools: tools.as_deref(),
            toolchain_image: toolchain_image.as_deref(),
            out: &out,
            binaries: &binaries,
            etc: &etc,
            template: &template,
            tar_stdout: tar,
            keep_gpu_packages,
        }),
    };
    done.map(|()| ExitCode::SUCCESS)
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
    let json = text::json_escaped(&serde_json::to_string_pretty(&skills)?);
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
fn run_build(args: &BuildArgs) -> Result<()> {
    // With modules alone there is no base catalogue, so nothing is read
    // from the source directory and its path is never used.
    let source = args.source.as_deref().unwrap_or_else(|| Path::new(""));
    let overlay = args.overlay.as_deref();
    let bound = args.bindings.as_deref().zip(args.base_profile.as_deref());
    let out = &args.out;
    let broken = if args.strict {
        build::Broken::Stop
    } else {
        build::Broken::Skip
    };
    let entries = match &args.catalogue {
        Some(catalogue) => catalogue::load(catalogue)?,
        None => Vec::new(),
    };
    let bindings = bound
        .map(|(dir, base)| bindings::Bindings::load(dir, base, &entries))
        .transpose()?;
    if bindings.is_some() {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(out)?;
    }
    let layers = build::Layers {
        overlay,
        modules: &args.module,
    };
    let report = build::build_layers(source, &entries, out, broken, layers, bindings.as_ref())?;
    if let Some(b) = bindings {
        fs::write(out.join("profile.toml"), b.profile)?;
    }
    {
        let mut stderr = io::stderr().lock();
        for (name, why) in &report.failed {
            writeln!(stderr, "skipped {name}: {why}")?;
        }
        for (name, target) in &report.unfilled {
            writeln!(
                stderr,
                "merged {name}: into {target}, an overlay slot that nothing fills, so the store has neither"
            )?;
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

fn run_add(args: AddArgs) -> Result<()> {
    use time::format_description::well_known::Rfc3339;
    let member = required_member_store(args.member_store)?;
    let stores = member::Stores {
        reviewed: &args.store,
        member: &member,
    };
    let limits = member_limits(args.member_max_bytes, args.member_max_skills)?;
    let now = time::OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .context("truncate the time to seconds")?
        .format(&Rfc3339)
        .context("format the time")?;
    let added = member::add(&stores, &args.dir, args.name.as_deref(), &now, limits)?;
    let line = match &added {
        member::Added::New { digest } => format!("added sha256:{}", &digest[..12]),
        member::Added::Unchanged { digest } => {
            format!("unchanged sha256:{} (already in the store)", &digest[..12])
        }
        member::Added::Replaced { digest, previous } => {
            // The member's own index says what the previous digest was.
            let previous = text::escaped_line(previous);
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
    stores: &check::Stores<'_>,
    sidecars: &Path,
    apps: &Path,
    mcp: &Path,
    profile: Option<&Path>,
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
) -> Result<()> {
    let report = check::check(stores, sidecars, apps, mcp, profile)?;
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

fn run_project(paths: &project::Paths<'_>, sidecars: &Path, apps: &Path) -> Result<()> {
    let applications = reach::Applications::default();
    let usable = |s: &catalogue::IndexEntry| {
        s.mcp.iter().all(|m| {
            let (server, tool) = profile::dependency(m);
            profile::pod_server(server)
                .is_none_or(|id| applications.require(apps, id, tool).is_ok())
        }) && s.commands.iter().all(|c| check::probe_command(c).ok)
            && s.sidecars
                .iter()
                .all(|x| check::probe_sidecar(sidecars, x).ok)
            && s.credentials
                .iter()
                .all(|v| std::env::var(v).is_ok_and(|x| !x.is_empty()))
    };
    let snapshot = hub::Snapshot::default();
    let reach = |r: &profile::Requirement| {
        if let profile::Requirement::Capability(id) = r {
            applications.require(apps, id, None)
        } else {
            reach::probe_with_hub(&snapshot, sidecars, r)
        }
    };
    let out = project::project(&project::Inputs {
        paths,
        usable: &usable,
        reach: &reach,
        runnable: &project::runnable,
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
            text::escaped_line(&out.linked.join(", "))
        },
        if out.unavailable_tier0.is_empty() {
            "none".to_owned()
        } else {
            text::escaped_line(&out.unavailable_tier0.join(", "))
        },
        out.retired.len()
    )?;
    if let Some(member) = &out.report.member_skills {
        writeln!(
            stdout,
            "member-made, unreviewed skills linked: {}; unavailable: {}",
            if member.linked.is_empty() {
                "none".to_owned()
            } else {
                member.linked.join(", ")
            },
            if member.unavailable.is_empty() {
                "none".to_owned()
            } else {
                member.unavailable.join(", ")
            },
        )?;
    }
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
