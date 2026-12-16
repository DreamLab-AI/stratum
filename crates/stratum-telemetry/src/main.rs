//! `stratum-telemetry`: federated hardware telemetry, carried only while
//! someone is watching.
//!
//! Runs on each federated Stratum host as a long-lived service, replacing the
//! `stratum-telemetry-sync` timer. It watches the telemetry directory that
//! workspaces mount read-only at `/run/telemetry`: an on-screen
//! `systemscape --federation` reads the frame files there, and that read is
//! the only demand signal. While someone watches, the daemon asks each peer
//! for telemetry with a small want message; a peer sends frames only while a
//! recent want stands, plus the recorded slots the watcher is missing. With
//! nobody watching on either side, the only traffic is reading the local
//! node's message list once a minute.
//!
//! Recording (`systemscape --probe --record`, on by default) runs all the
//! time so that a viewer can catch up on what happened while nobody watched;
//! it writes to local disk only. `--no-record` stops the probe whenever no
//! frames are needed, at the price of no catch-up.

mod activity;
mod bridge;
mod demand;
mod files;
mod node;
mod probe;
mod wire;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime};

use std::io::Write;

use anyhow::{bail, Context, Result};
use clap::Parser;
use stratum_node_core::DidNostr;

use crate::bridge::{Bridge, Peer, Tick};

/// One pass of the loop: drain demand, keep the probe right, step the bridge.
const TICK: Duration = Duration::from_secs(1);

/// Federated hardware telemetry over Stratum federation, only while watched.
#[derive(Parser, Debug)]
#[command(name = "stratum-telemetry", version)]
struct Args {
    /// The `stratum` CLI.
    #[arg(long, env = "STRATUM_BIN")]
    stratum_bin: PathBuf,
    /// The operator's key file, for the CLI's signed administrator requests.
    #[arg(long, env = "OPERATOR_KEY")]
    key_file: PathBuf,
    /// The `systemscape` binary that probes this host.
    #[arg(long, env = "SYSTEMSCAPE_BIN")]
    systemscape_bin: PathBuf,
    /// This host's name in peers' views (1-16 of A-Z a-z 0-9 . _ -).
    #[arg(long, env = "LOCAL_NAME")]
    name: String,
    /// Directory of frame and history files, mounted into workspaces.
    #[arg(
        long,
        env = "TELEMETRY_DIR",
        default_value = "/var/lib/stratum-telemetry"
    )]
    dir: PathBuf,
    /// Private state: the probe's own slot recording.
    #[arg(
        long,
        env = "TELEMETRY_STATE_DIR",
        default_value = "/var/lib/stratum-telemetry-state"
    )]
    state_dir: PathBuf,
    /// A peer as `NAME=DID`. Repeat the flag, or comma-separate in `TELEMETRY_PEERS`.
    #[arg(
        long = "peer",
        env = "TELEMETRY_PEERS",
        value_delimiter = ',',
        required = true
    )]
    peers: Vec<String>,
    /// Do not record this host's slots; peers then get no catch-up history.
    #[arg(long)]
    no_record: bool,
    /// Share aggregate activity on request from Systemscape metrics on 127.0.0.1.
    #[arg(long, env = "TELEMETRY_ACTIVITY_PORT")]
    activity_port: Option<u16>,
}

fn main() -> ExitCode {
    // journald stamps each line, so the subscriber does not.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .without_time()
        .with_target(false)
        .init();
    match run(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(std::io::stderr().lock(), "stratum-telemetry: error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// The name rule `systemscape --federation` applies to file stems.
fn check_name(name: &str) -> Result<()> {
    let ok = (1..=16).contains(&name.len())
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !ok {
        bail!("host name {name:?} must be 1-16 of A-Z a-z 0-9 . _ - and not start with a dot");
    }
    Ok(())
}

fn parse_peers(local: &str, specs: &[String]) -> Result<Vec<Peer>> {
    let mut peers: Vec<Peer> = Vec::new();
    for spec in specs.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let (name, did) = spec
            .split_once('=')
            .with_context(|| format!("peer {spec:?} is not NAME=DID"))?;
        check_name(name)?;
        let did: DidNostr = did
            .parse()
            .map_err(|e| anyhow::anyhow!("peer {name}: bad DID: {e}"))?;
        if name == local || peers.iter().any(|p| p.name == name || p.did == did) {
            bail!("peer {name} repeats a name or DID");
        }
        peers.push(Peer {
            name: name.to_owned(),
            did,
        });
    }
    if peers.is_empty() {
        bail!("no peers configured");
    }
    Ok(peers)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn run(args: Args) -> Result<()> {
    check_name(&args.name)?;
    let peers = parse_peers(&args.name, &args.peers)?;
    fs::create_dir_all(&args.dir).with_context(|| format!("create {}", args.dir.display()))?;
    fs::set_permissions(&args.dir, fs::Permissions::from_mode(0o755))?;
    fs::create_dir_all(&args.state_dir)
        .with_context(|| format!("create {}", args.state_dir.display()))?;
    fs::set_permissions(&args.state_dir, fs::Permissions::from_mode(0o700))?;

    files::write_atomic(&args.dir, ".activity", b"", None)?;
    let mut demand = demand::Demand::watch(&args.dir)?;
    let recording = if args.no_record {
        probe::Recording::Off
    } else {
        probe::Recording::On
    };
    let mut probe = probe::Probe::new(args.systemscape_bin, args.state_dir, recording);
    let mut node = node::Cli {
        bin: args.stratum_bin,
        key_file: args.key_file,
    };
    let names: Vec<&str> = peers.iter().map(|p| p.name.as_str()).collect();
    tracing::info!(
        "stratum-telemetry {} as {} for peers {}; recording {}",
        env!("CARGO_PKG_VERSION"),
        args.name,
        names.join(", "),
        if args.no_record { "off" } else { "on" }
    );
    let mut bridge = Bridge::new(args.name, args.dir, probe.record_path(), peers);
    bridge.activity.port = args.activity_port;
    let mut demand_error = false;
    loop {
        let seen = match demand.seen() {
            Ok(seen) => {
                demand_error = false;
                seen
            }
            Err(e) => {
                if !demand_error {
                    tracing::warn!("{e:#}");
                    demand_error = true;
                }
                false
            }
        };
        let now = Instant::now();
        let unix = unix_now();
        if demand.activity {
            bridge.request_activity(now);
        }
        let changed = if bridge.needs_probe(now, unix) {
            probe.ensure_running(now)
        } else {
            probe.stop()
        };
        if let Some(line) = changed {
            tracing::info!("{line}");
        }
        let latest = probe.latest();
        let tick = Tick {
            now,
            unix,
            demand_seen: seen,
            latest: latest.as_ref(),
        };
        for line in bridge.step(&tick, &mut node) {
            tracing::info!("{line}");
        }
        std::thread::sleep(TICK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEER_A: &str =
        "did:nostr:c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
    const NODE: &str = "did:nostr:f9308a019258c31049344f85f89d5229b531c845836f99b08601f113bce036f9";

    #[test]
    fn peers_parse_and_bad_ones_are_refused() {
        let specs = vec![format!("peer-a={PEER_A}"), format!(" vps2={NODE} ")];
        let peers = parse_peers("ws-node", &specs).unwrap();
        assert_eq!(peers.len(), 2);
        assert_eq!(peers[1].name, "vps2");
        for bad in [
            vec![format!("peer-a:{PEER_A}")],
            vec![format!("ws-node={PEER_A}")],
            vec![format!("peer-a={PEER_A}"), format!("peer-b={PEER_A}")],
            vec![format!(".peer-a={PEER_A}")],
            vec!["peer-a=did:nostr:00".to_owned()],
            vec![String::new()],
        ] {
            assert!(parse_peers("ws-node", &bad).is_err(), "{bad:?}");
        }
        assert!(check_name("a-name.that_is16").is_ok());
        assert!(check_name("seventeen-chars-x").is_err());
    }
}
