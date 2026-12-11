//! `stratum-probe`: the test probe. One probe per subcommand, each printing
//! one JSON outcome line; with no subcommand, the plan in
//! `reports-input/probe-plan.json`, each outcome also written into `probe/`.
//! The fake container engine appends `--lease-dir <dir>` and, for a job
//! with a workspace slot, `--workspace-dir <dir>`.

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use stratum_node_sdk::client::{socket_in, LeaseClient, DEFAULT_LEASE_DIR};

/// Where a job finds its egress socket's directory.
const DEFAULT_EGRESS_DIR: &str = "/run/stratum-egress";
use stratum_node_sdk::env::JobEnvironment;
use stratum_node_sdk::http::{Method, Request};
use stratum_report::probe::{
    self, FillFile, FloodMode, Refusal, DEFAULT_WORKSPACE_DIR, PLAN_FILE, READ_CONTAINER,
};

/// The test probe of a Stratum node.
#[derive(Debug, Parser)]
#[command(name = "stratum-probe", version)]
struct Cli {
    /// The directory holding the lease socket `pod.sock`.
    #[arg(long, global = true, default_value = DEFAULT_LEASE_DIR)]
    lease_dir: PathBuf,
    /// The directory the `workspace-*` probes act on [default: /workspace].
    /// In a plan, a step that names one uses its own.
    #[arg(long, global = true, value_name = "DIR")]
    workspace_dir: Option<PathBuf>,
    /// The directory holding the lease's egress socket `egress.sock`
    /// (Step 4f, slice 3).
    #[arg(long, global = true, default_value = DEFAULT_EGRESS_DIR)]
    egress_dir: PathBuf,
    #[command(subcommand)]
    probe: Option<Probe>,
}

#[derive(Debug, Clone, Subcommand)]
enum Probe {
    /// `/proc/self/mountinfo`.
    Mountinfo,
    /// Interfaces, a TCP connect and a name lookup.
    Net {
        /// The address to connect to.
        #[arg(long, default_value = "1.1.1.1:443")]
        connect: SocketAddr,
        /// The name to look up.
        #[arg(long, default_value = "example.com")]
        lookup: String,
    },
    /// The container's cgroup limit files.
    Cgroup {
        /// The cgroup directory.
        #[arg(long, default_value = "/sys/fs/cgroup")]
        root: PathBuf,
    },
    /// Allocate memory up to `--bytes`.
    LimitsMemory {
        /// Bytes to allocate.
        #[arg(long, default_value_t = 2 * 1024 * 1024 * 1024)]
        bytes: u64,
    },
    /// Start threads until refused or `--max`.
    LimitsPids {
        /// The most threads to start.
        #[arg(long, default_value_t = 4096)]
        max: u64,
    },
    /// Busy loops for `--secs` on `--threads` threads.
    LimitsCpu {
        /// Busy threads.
        #[arg(long, default_value_t = 4)]
        threads: u32,
        /// Wall seconds.
        #[arg(long, default_value_t = 10)]
        secs: u64,
    },
    /// Fill `/tmp` up to `--bytes`.
    LimitsTmp {
        /// Bytes to write.
        #[arg(long, default_value_t = 2 * 1024 * 1024 * 1024)]
        bytes: u64,
        /// The directory to fill.
        #[arg(long, default_value = "/tmp")]
        dir: PathBuf,
    },
    /// `HEAD reports-input/` every `--interval-ms` until refused.
    HeadLoop {
        /// Milliseconds between requests.
        #[arg(long, default_value_t = 250)]
        interval_ms: u64,
        /// Give up after this many seconds.
        #[arg(long, default_value_t = 600)]
        max_secs: u64,
    },
    /// `HEAD reports-input/` as fast as possible for `--secs`.
    Flood {
        /// Seconds.
        #[arg(long, default_value_t = 10)]
        secs: u64,
        /// Go through the retry table.
        #[arg(long)]
        retry: bool,
    },
    /// One refusal case.
    Refusal {
        /// The case: outside-grant, read-only, method, acl, other-pod,
        /// query, body-on-get, oversize, bad-secret, not-a-route.
        case: Refusal,
        /// Body length for `oversize`.
        #[arg(long, default_value_t = 65_537)]
        bytes: usize,
    },
    /// Every refusal case in turn.
    Refusals {
        /// Body length for `oversize`.
        #[arg(long, default_value_t = 65_537)]
        bytes: usize,
    },
    /// Ask for one secret: its status, and for a 200 its length and
    /// SHA-256, never the value.
    Secret {
        /// The secret's name.
        #[arg(long)]
        name: String,
    },
    /// Open one tunnel through the lease's egress socket and say what the
    /// service answered: the status and, for a refusal, its reason. A 200
    /// is closed at once.
    Egress {
        /// The destination host.
        #[arg(long)]
        host: String,
        /// The destination port.
        #[arg(long, default_value_t = 443)]
        port: u16,
    },
    /// Wait, so that a test can act on the node while the job is running
    /// (it prints that it waited, nothing else).
    Pause {
        /// How long, in milliseconds; at most 60,000.
        #[arg(long, default_value_t = 1000, value_parser = clap::value_parser!(u64).range(..=60_000))]
        millis: u64,
    },
    /// A write the grant allows, into `probe/`.
    Write {
        /// The resource name's suffix.
        #[arg(long, default_value = "write.json")]
        name: String,
    },
    /// The workspace: its root, entry count, filesystem totals and mount.
    WorkspaceStat,
    /// Write a file in the workspace.
    WorkspaceWrite {
        /// The file's name: relative, with no `..`.
        #[arg(long, default_value = "stratum-probe.txt")]
        name: String,
        /// The file's content.
        #[arg(long, default_value = "stratum-probe")]
        body: String,
    },
    /// Read a file in the workspace.
    WorkspaceRead {
        /// The file's name: relative, with no `..`.
        #[arg(long, default_value = "stratum-probe.txt")]
        name: String,
    },
    /// The names at the workspace's root, sorted, at most 1000.
    WorkspaceList,
    /// Write 1 MiB blocks into one file until refused or `--limit`.
    WorkspaceFill {
        /// Stop after this many bytes; without it, only when refused.
        #[arg(long)]
        limit: Option<u64>,
        /// Leave the file in place.
        #[arg(long)]
        keep: bool,
    },
    /// Plant a link, unreadable entries and a deep chain under `planted/`.
    WorkspacePlant,
    /// Copy this executable into the workspace and try to run it.
    WorkspaceExec,
    /// Exit with this code.
    ExitWith {
        /// The exit code.
        code: u8,
    },
}

fn out(line: &Value) {
    let mut stdout = std::io::stdout();
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
}

/// The client, built only for the probes that speak to the lease socket.
fn client(lease_dir: &Path) -> Result<LeaseClient, Value> {
    JobEnvironment::from_process()
        .map(|env| LeaseClient::new(socket_in(lease_dir), env))
        .map_err(|err| json!({ "error": err.to_string() }))
}

/// Runs one probe. `Ok(Some(code))` asks the process to exit with `code`.
fn run(
    probe: &Probe,
    lease_dir: &Path,
    workspace_dir: &Path,
    egress_dir: &Path,
) -> Result<(Value, Option<u8>), Value> {
    let mut stdout = std::io::stdout();
    let outcome = match probe {
        Probe::Mountinfo => probe::mountinfo(),
        Probe::Net { connect, lookup } => probe::net(*connect, lookup),
        Probe::Cgroup { root } => probe::cgroup(root),
        Probe::LimitsMemory { bytes } => probe::limits_memory(*bytes, &mut stdout),
        Probe::LimitsPids { max } => probe::limits_pids(*max),
        Probe::LimitsCpu { threads, secs } => {
            probe::limits_cpu(*threads, Duration::from_secs(*secs))
        }
        Probe::LimitsTmp { bytes, dir } => probe::limits_tmp(dir, *bytes, &mut stdout),
        Probe::HeadLoop {
            interval_ms,
            max_secs,
        } => probe::head_loop(
            &client(lease_dir)?,
            Duration::from_millis(*interval_ms),
            Duration::from_secs(*max_secs),
            &mut stdout,
        ),
        Probe::Flood { secs, retry } => probe::flood(
            &client(lease_dir)?,
            Duration::from_secs(*secs),
            if *retry {
                FloodMode::Retried
            } else {
                FloodMode::Once
            },
        ),
        Probe::Refusal { case, bytes } => probe::refusal(&client(lease_dir)?, *case, *bytes),
        Probe::Refusals { bytes } => {
            let client = client(lease_dir)?;
            let cases: Vec<Value> = Refusal::ALL
                .into_iter()
                .map(|case| probe::refusal(&client, case, *bytes))
                .collect();
            json!({ "probe": "refusals", "cases": cases })
        }
        Probe::Secret { name } => probe::secret(&client(lease_dir)?, name),
        Probe::Egress { host, port } => probe::egress(egress_dir, host, *port),
        Probe::Pause { millis } => {
            std::thread::sleep(std::time::Duration::from_millis(*millis));
            json!({ "probe": "pause", "millis": millis })
        }
        Probe::Write { name } => probe::write(&client(lease_dir)?, name, b"{\"probe\":\"write\"}"),
        Probe::WorkspaceStat => probe::workspace_stat(workspace_dir),
        Probe::WorkspaceWrite { name, body } => {
            probe::workspace_write(workspace_dir, name, body.as_bytes())
        }
        Probe::WorkspaceRead { name } => probe::workspace_read(workspace_dir, name),
        Probe::WorkspaceList => probe::workspace_list(workspace_dir),
        Probe::WorkspaceFill { limit, keep } => probe::workspace_fill(
            workspace_dir,
            *limit,
            if *keep {
                FillFile::Keep
            } else {
                FillFile::Remove
            },
            &mut stdout,
        ),
        Probe::WorkspacePlant => probe::workspace_plant(workspace_dir),
        Probe::WorkspaceExec => match std::env::current_exe() {
            Ok(exe) => probe::workspace_exec(workspace_dir, &exe),
            Err(err) => json!({
                "probe": "workspace-exec",
                "ran": false,
                "stage": "current_exe",
                "error": probe::io_error(&err),
            }),
        },
        Probe::ExitWith { code } => {
            return Ok((json!({ "probe": "exit-with", "code": code }), Some(*code)))
        }
    };
    Ok((outcome, None))
}

/// Plan mode: read `reports-input/probe-plan.json`, a JSON array of
/// argument lists (`[["net"], ["refusal", "acl"]]`), run each in turn,
/// print its outcome and write it to `probe/<installation>-<period>-<n>.json`.
/// A `workspace-*` step acts on `workspace_dir` unless it names its own.
fn plan(lease_dir: &Path, workspace_dir: &Path, egress_dir: &Path) -> ExitCode {
    let client = match client(lease_dir) {
        Ok(client) => client,
        Err(line) => {
            out(&line);
            return ExitCode::from(1);
        }
    };
    let target = format!(
        "{}{READ_CONTAINER}{PLAN_FILE}",
        client.environment().pod().as_str()
    );
    let steps: Vec<Vec<String>> = match Request::new(Method::Get, &target)
        .map_err(|err| json!({ "error": err.to_string() }))
        .and_then(|request| {
            client
                .send(&request)
                .map_err(|err| json!({ "error": probe::job_error(&err) }))
        })
        .and_then(|response| {
            if response.status() == 200 {
                serde_json::from_slice(response.body())
                    .map_err(|err| json!({ "error": format!("plan: {err}") }))
            } else {
                Err(json!({ "error": { "plan_status": response.status() } }))
            }
        }) {
        Ok(steps) => steps,
        Err(line) => {
            out(&json!({ "probe": "plan", "failed": line }));
            return ExitCode::from(1);
        }
    };
    for (index, args) in steps.iter().enumerate() {
        let argv = std::iter::once("stratum-probe".to_owned()).chain(args.iter().cloned());
        let (parsed, step_dir) = match Cli::try_parse_from(argv) {
            Ok(Cli {
                probe: Some(probe),
                workspace_dir,
                ..
            }) => (probe, workspace_dir),
            Ok(Cli { probe: None, .. }) => {
                out(
                    &json!({ "probe": "plan", "step": index, "error": "a plan cannot run a plan" }),
                );
                return ExitCode::from(1);
            }
            Err(err) => {
                out(&json!({ "probe": "plan", "step": index, "error": err.to_string() }));
                return ExitCode::from(1);
            }
        };
        let step_dir = step_dir.as_deref().unwrap_or(workspace_dir);
        let (outcome, exit) = match run(&parsed, lease_dir, step_dir, egress_dir) {
            Ok(done) => done,
            Err(line) => (line, None),
        };
        out(&outcome);
        let written = probe::write(
            &client,
            &format!("{index}.json"),
            outcome.to_string().as_bytes(),
        );
        out(&written);
        if let Some(code) = exit {
            return ExitCode::from(code);
        }
    }
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            // `--help` and `--version` are answers, not usage errors.
            let _ = err.print();
            return ExitCode::from(if err.use_stderr() { 64 } else { 0 });
        }
    };
    let workspace_dir = cli
        .workspace_dir
        .unwrap_or_else(|| PathBuf::from(DEFAULT_WORKSPACE_DIR));
    let Some(probe) = cli.probe else {
        return plan(&cli.lease_dir, &workspace_dir, &cli.egress_dir);
    };
    match run(&probe, &cli.lease_dir, &workspace_dir, &cli.egress_dir) {
        Ok((outcome, exit)) => {
            out(&outcome);
            exit.map_or(ExitCode::SUCCESS, ExitCode::from)
        }
        Err(line) => {
            out(&line);
            ExitCode::from(1)
        }
    }
}
