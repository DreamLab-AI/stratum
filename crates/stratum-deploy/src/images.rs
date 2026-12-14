//! S5 images: building the node project's images (and, for the full profile,
//! the runner image) on the host, through the release's own `stratum-instance`.
//!
//! The flow runs no `docker` itself. `stratum-instance <instance> node build`
//! is `docker compose -p ... -f compose.yml [-f overlays] --env-file ... build`
//! as the node account, and `tenant build` is the same for the tenant account.
//! Nothing here is built in a test: the fake host answers those argv.
//!
//! What this stage cannot do, and says so:
//!
//! * **No memory cap.** The design asked for the build to run in a
//!   memory-capped scope. The compile runs inside the node account's rootless
//!   Docker daemon (`BuildKit`), a service of that account's user manager, and
//!   not under the `docker compose build` client this flow starts. A
//!   `systemd-run --scope` around the client would cap the client only, so the
//!   flow does not pretend: preflight refuses a host below
//!   [`BUILD_MIN_MEMORY`](crate::preflight::BUILD_MIN_MEMORY) and the stage
//!   says that nothing limits the build.
//! * **No read of which images exist.** `stratum-instance` offers no read-only
//!   way to list the images a daemon holds, so the stage is offered on every
//!   run ([`Check::Unknown`](crate::stages::Check)), and a repeat is a cached
//!   rebuild.
//! * **The node account's daemon is not made here.** It is made by hand until
//!   a stage for it exists; without it `build` stops at the daemon socket.

use std::collections::BTreeSet;
use std::path::Path;

use crate::error::DeployError;
use crate::exec::{Command, Outcome};
use crate::preflight::{Profile, BUILD_MIN_MEMORY};
use crate::sanitize::last_line;
use crate::stages::{run, run_ok, wrapper, Effect, Env, Failure};

/// The node project's images, by repository name, for each profile. Read from
/// `deploy/compose.yml` and `deploy/compose.pods-only.yml`; the overlay test
/// keeps this list in step with those files.
#[must_use]
pub fn node_images(profile: Profile) -> &'static [&'static str] {
    match profile {
        Profile::PodsOnly => &[
            "stratum-gate",
            "stratum-node",
            "stratum-pod",
            "stratum-signer",
        ],
        _ => &[
            "stratum-gate",
            "stratum-node",
            "stratum-pod",
            "stratum-pod-proxy",
            "stratum-signer",
        ],
    }
}

/// The proxy's image, which the pods-only profile must not build.
const PROXY_IMAGE: &str = "stratum-pod-proxy";

/// The tenant project's image the runner runs from.
pub const TENANT_IMAGE: &str = "stratum-runner";

/// Placeholder, reasoned and never measured: how long the build takes.
pub const BUILD_ESTIMATE: &str = "30 to 90 minutes on a host with two CPUs for the node project; the full profile's runner is a second compile of the workspace inside the tenant account's daemon, which shares no build cache with the first, so allow about as long again, and the disk for both";

const DOCKERFILE: &str = "deploy/Dockerfile";
const CHECKSUM_FILES: [&str; 3] = [
    "deploy/cargo-auditable.sha256",
    "deploy/stratum-node-cli.sha256",
    "deploy/solid-pod-rs-server.sha256",
];

fn gib(bytes: u64) -> u64 {
    bytes / (1024 * 1024 * 1024)
}

/// The inputs `docker build` fetches that the Dockerfile pins: the `BuildKit`
/// frontend and each base image, by digest. Lines that name no digest are
/// left out (a stage that starts from another stage fetches nothing).
#[must_use]
pub fn pinned_inputs(dockerfile: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for line in dockerfile.lines() {
        let reference = if let Some(rest) = line.strip_prefix("# syntax=") {
            Some(("BuildKit frontend", rest.trim()))
        } else if let Some(rest) = line.strip_prefix("FROM ") {
            rest.split_whitespace()
                .next()
                .map(|image| ("base image", image))
        } else {
            None
        };
        if let Some((what, reference)) = reference {
            if reference.contains("@sha256:") && seen.insert(reference.to_owned()) {
                out.push(format!("{what}: {reference}"));
            }
        }
    }
    out
}

/// The text the operator reads before the build: what it fetches, with the
/// pins read from the release's own files, then the estimate and the honest
/// statement about limits.
pub fn briefing(env: &Env<'_, '_>) -> Vec<String> {
    let mut lines = vec![
        "the build downloads these, each pinned in the release (read from deploy/Dockerfile):"
            .to_owned(),
    ];
    match env
        .facts
        .read_trusted(&env.inst.release_dir.join(DOCKERFILE))
    {
        Ok(text) => {
            let pins = pinned_inputs(&text);
            if pins.is_empty() {
                lines.push("  (no digest-pinned input found in the Dockerfile: do not go on until you have read it)".to_owned());
            }
            // Text from a release file, marked like any text from outside the flow.
            lines.extend(pins.into_iter().map(|p| format!("  | {p}")));
        }
        Err(err) => lines.push(format!(
            "  the Dockerfile could not be read as a file root can trust ({err}); read it before you go on"
        )),
    }
    lines.push("  Rust crates, from crates.io, by cargo --locked under deploy/Cargo.lock, with these source archives checked by SHA-256:".to_owned());
    for file in CHECKSUM_FILES {
        let digest = env
            .facts
            .read_trusted(&env.inst.release_dir.join(file))
            .map_or_else(
                |_| "could not be read".to_owned(),
                |t| last_line(t.lines().next().unwrap_or("")),
            );
        lines.push(format!("    | {file}: {digest}"));
    }
    lines.push(format!(
        "estimate: {BUILD_ESTIMATE}, and about {} GiB of memory at the link step (reasoned from the design, not measured here)",
        gib(BUILD_MIN_MEMORY)
    ));
    lines.push("limit: nothing caps the build's memory. It runs inside the node account's Docker daemon, not under the command this flow starts, so a scope around the command would not limit it. Preflight refused hosts below the figure above, and that is the only guard.".to_owned());
    lines.push("the node account's own rootless Docker daemon must already be running (this flow has no stage for it yet: make it by hand, see deploy/host/README.md); without it the build stops at the daemon's socket.".to_owned());
    lines
}

/// The commands of the stage, in order.
pub fn commands(env: &Env<'_, '_>) -> Vec<Command> {
    let mut all = vec![
        wrapper(env, &["node", "config", "--images"], Effect::Reads),
        wrapper(env, &["node", "build"], Effect::Changes),
    ];
    if env.opts.profile == Profile::Full {
        all.push(wrapper(
            env,
            &["tenant", "config", "--images"],
            Effect::Reads,
        ));
        all.push(wrapper(env, &["tenant", "build"], Effect::Changes));
    }
    all
}

/// The repository name of each image in the output of `config --images`.
fn repositories(output: &str) -> BTreeSet<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let without_digest = l.split('@').next().unwrap_or(l);
            // A tag follows the last `:` only when no `/` comes after it.
            match without_digest.rsplit_once(':') {
                Some((name, tag)) if !tag.contains('/') => name.to_owned(),
                _ => without_digest.to_owned(),
            }
        })
        .collect()
}

/// Checks the images Compose resolved for the node project against the
/// profile: every image the profile needs is there, and for pods-only the
/// proxy's is not, which is what proves the overlay was applied by the real
/// Compose on a host. Other overlays the instance names (the memory sidecar,
/// the egress service) may add images, so extras are allowed; they are
/// returned, to be shown.
///
/// # Errors
/// What is missing or what must not be there, and which line of the instance
/// file decides it.
pub fn verify_node_images(profile: Profile, output: &str) -> Result<Vec<String>, String> {
    let got = repositories(output);
    let want: BTreeSet<String> = node_images(profile)
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let missing: Vec<&String> = want.difference(&got).collect();
    let proxy_present = profile == Profile::PodsOnly && got.contains(PROXY_IMAGE);
    if missing.is_empty() && !proxy_present {
        return Ok(got.difference(&want).cloned().collect());
    }
    let hint = if proxy_present {
        "the pods-only overlay was not applied or not understood: check STRATUM_NODE_OVERRIDES and the Compose version"
    } else {
        "check STRATUM_NODE_OVERRIDES in the instance file"
    };
    Err(format!(
        "the node project would build {got:?}, which does not fit the {profile:?} profile (missing {missing:?}{}); {hint}",
        if proxy_present {
            ", and the proxy's image must not be there"
        } else {
            ""
        }
    ))
}

/// The read-only check: what Compose resolves for the node project must match
/// the profile. A configuration that cannot be read yet is not an error here
/// (the stage's own run reads it again and reports it).
///
/// # Errors
/// A resolved set that is not the profile's.
pub fn check(env: &mut Env<'_, '_>) -> Result<String, DeployError> {
    let cmd = wrapper(env, &["node", "config", "--images"], Effect::Reads);
    let out = env
        .exec
        .run(&cmd)
        .map_err(|e| DeployError::failed(format!("{} could not run: {e}", cmd.display())))?;
    if !out.success() {
        return Ok(format!(
            "the node project's Compose configuration cannot be read yet ({})",
            last_line(&format!("{}\n{}", out.stdout, out.stderr))
        ));
    }
    let extra = verify_node_images(env.opts.profile, &out.stdout).map_err(DeployError::failed)?;
    let also = if extra.is_empty() {
        String::new()
    } else {
        format!(
            " (the instance's other overlays also build: {})",
            extra.join(", ")
        )
    };
    Ok(format!("the images this host holds cannot be listed through the release's scripts, so the stage is offered on every run; a repeat is a cached rebuild{also}"))
}

fn failure_of(cmd: &Command, out: &Outcome) -> Failure {
    Failure {
        what: format!("{} (exit {})", cmd.display(), out.code),
        output: format!("{}{}", out.stdout, out.stderr),
    }
}

/// Runs the stage: verify, then build, node project first.
///
/// # Errors
/// The command that failed and its output.
pub fn execute(env: &mut Env<'_, '_>) -> Result<(), Failure> {
    let config = wrapper(env, &["node", "config", "--images"], Effect::Reads);
    let out = run(env, &config)?;
    if !out.success() {
        return Err(failure_of(&config, &out));
    }
    if let Err(why) = verify_node_images(env.opts.profile, &out.stdout) {
        return Err(Failure {
            what: "the node project's images".into(),
            output: why,
        });
    }
    run_ok(env, &wrapper(env, &["node", "build"], Effect::Changes))?;
    if env.opts.profile == Profile::Full {
        let config = wrapper(env, &["tenant", "config", "--images"], Effect::Reads);
        let out = run(env, &config)?;
        if !out.success() {
            return Err(failure_of(&config, &out));
        }
        if !repositories(&out.stdout).contains(TENANT_IMAGE) {
            return Err(Failure {
                what: "the tenant project's images".into(),
                output: format!(
                    "the tenant project resolves to {:?} and does not include {TENANT_IMAGE}",
                    repositories(&out.stdout)
                ),
            });
        }
        run_ok(env, &wrapper(env, &["tenant", "build"], Effect::Changes))?;
    }
    Ok(())
}

/// The state of an archive given with `--image-archive`: its digest checked
/// in Rust, and nothing else.
///
/// # Errors
/// The first archive that is missing or whose digest differs.
pub fn verify_archives(
    facts: &dyn crate::facts::Facts,
    archives: &[crate::preflight::Artifact],
) -> Result<(), DeployError> {
    for a in archives {
        if !a.path.is_absolute() || a.path == Path::new("/") {
            return Err(DeployError::refused(
                "an image archive path must be absolute",
            ));
        }
        match facts.file_sha256(&a.path) {
            Ok(Some(sha)) if sha == a.sha256 => {}
            Ok(Some(sha)) => {
                return Err(DeployError::failed(format!(
                    "the archive {} has SHA-256 {sha}, not the {} you gave; it is not loaded and nothing was changed",
                    a.path.display(),
                    a.sha256
                )))
            }
            Ok(None) => {
                return Err(DeployError::failed(format!(
                    "the archive {} does not exist",
                    a.path.display()
                )))
            }
            Err(err) => {
                return Err(DeployError::failed(format!(
                    "the archive {} cannot be read: {err}",
                    a.path.display()
                )))
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_are_read_from_syntax_and_from_lines_that_name_a_digest() {
        let text = "# syntax=docker/dockerfile:1.29.0@sha256:aaa\nFROM rust:1.99-slim@sha256:bbb AS tools\nFROM tools AS workspace\nFROM gcr.io/x/cc:nonroot@sha256:ccc AS gate\nFROM gcr.io/x/cc:nonroot@sha256:ccc AS pod\nRUN echo FROM nothing@sha256:ddd\n";
        assert_eq!(
            pinned_inputs(text),
            [
                "BuildKit frontend: docker/dockerfile:1.29.0@sha256:aaa",
                "base image: rust:1.99-slim@sha256:bbb",
                "base image: gcr.io/x/cc:nonroot@sha256:ccc",
            ]
        );
    }

    #[test]
    fn repositories_drop_tags_and_digests() {
        let out = "stratum-node:0.1.0-alpha.25\nstratum-pod@sha256:abc\nregistry.example:5000/x/y:1\nplain\n";
        let got: Vec<String> = repositories(out).into_iter().collect();
        assert_eq!(
            got,
            [
                "plain",
                "registry.example:5000/x/y",
                "stratum-node",
                "stratum-pod"
            ]
        );
    }

    #[test]
    fn the_resolved_set_must_hold_the_profiles_images_and_for_pods_only_not_the_proxy() {
        let pods = "stratum-node:1\nstratum-signer:1\nstratum-gate:1\nstratum-pod:1\n";
        assert_eq!(verify_node_images(Profile::PodsOnly, pods), Ok(Vec::new()));
        assert!(verify_node_images(Profile::Full, pods)
            .unwrap_err()
            .contains("stratum-pod-proxy"));
        let full = format!("{pods}stratum-pod-proxy:1\n");
        assert_eq!(verify_node_images(Profile::Full, &full), Ok(Vec::new()));
        let why = verify_node_images(Profile::PodsOnly, &full).unwrap_err();
        assert!(
            why.contains("must not be there") && why.contains("overlay was not applied"),
            "{why}"
        );
        // Other overlays (memory sidecar, egress) add images; they are allowed
        // and reported, for either profile.
        let more = format!("{full}stratum-egress:1\nruvnet/ruvector-postgres:2.0.5\n");
        assert_eq!(
            verify_node_images(Profile::Full, &more),
            Ok(vec![
                "ruvnet/ruvector-postgres".to_owned(),
                "stratum-egress".to_owned()
            ])
        );
        assert!(
            verify_node_images(Profile::PodsOnly, &format!("{pods}stratum-egress:1\n")).is_ok()
        );
    }
}
