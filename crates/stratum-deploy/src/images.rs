//! S5 images: building the node project's images (and, for the full profile,
//! the runner image) on the host, or loading verified archives into the node
//! account's daemon, through the release's own `stratum-instance`.
//!
//! The flow runs no `docker` itself. `stratum-instance <instance> node build`
//! is `docker compose -p ... -f compose.yml [-f overlays] --env-file ... build`
//! as the node account, and `tenant build` is the same for the tenant account.
//! An archive is loaded by `stratum-instance <instance> host node-daemon
//! load-image --image-sha256 <digest> [--expect-image <repo:tag>]... <file>`,
//! which opens the file once, copies it into a root-private file, checks the
//! digest of that copy, and pipes the copy to `docker load` as the node account.
//! It is the only judge of the digest (this crate's own check of an archive is
//! a quick refusal, made before anything runs, and decides nothing), and it
//! reports any tag the load moved and fails one outside the images the node
//! project resolves to. The copy needs the archive's size free beside the
//! state file.
//! Nothing here is built or loaded in a test: the fake host answers those argv.
//!
//! What this stage cannot do, and says so:
//!
//! * **No memory cap.** The design asked for the build to run in a
//!   memory-capped scope. The compile runs inside the node account's rootless
//!   Docker daemon (`BuildKit`), a service of that account's user manager, and
//!   not under the `docker compose build` client this flow starts. A
//!   `systemd-run --scope` around the client would cap the client only, so the
//!   flow does not pretend: preflight refuses a host below
//!   [`BUILD_MIN_MEMORY`] and the stage
//!   says that nothing limits the build.
//! * **No read of which images exist.** `stratum-instance` offers no read-only
//!   way to list the images a daemon holds, so the stage is offered on every
//!   run ([`Check::Unknown`](crate::stages::Check)), and a repeat is a cached
//!   rebuild.
//! * **The node account's daemon is made by stage S3**, before this one; without
//!   it `build` and `load-image` stop at the daemon socket.
//! * **Archives go to the node account's daemon only.** The runner image of the
//!   full profile belongs to the tenant account's daemon, which no archive path
//!   of this flow loads, so the full profile refuses `--images archive`.

use std::collections::BTreeSet;
use std::path::Path;

use crate::error::DeployError;
use crate::exec::{Command, Outcome};
use crate::facts::{parse_compose_version, version_at_least};
use crate::preflight::{
    ImageSource, Profile, BUILD_MIN_MEMORY, FEDERATION_OVERLAY, PODS_ONLY_OVERLAY,
};
use crate::sanitize::last_line;
use crate::stages::{node_daemon_command, run, run_ok, wrapper, Effect, Env, Failure};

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

/// The first Docker Compose release that reads the `!override` tag the
/// pods-only overlay uses (2, 24, 4), from Docker's documentation; not run on
/// a host. Checked as the node account, in S5.
pub const OVERLAY_MIN_COMPOSE: (u32, u32, u32) = (2, 24, 4);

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

/// The inputs `docker build` fetches from outside the release: the `BuildKit`
/// frontend and each base image, each marked pinned (by digest) or not. A
/// stage that starts from an earlier stage fetches nothing and is left out;
/// `FROM --platform=... image` is read as `FROM image`.
#[must_use]
pub fn pinned_inputs(dockerfile: &str) -> Vec<String> {
    let mut stages = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for line in dockerfile.lines() {
        let found = if let Some(rest) = line.strip_prefix("# syntax=") {
            Some(("BuildKit frontend", rest.trim().to_owned()))
        } else if let Some(rest) = line.strip_prefix("FROM ") {
            let mut words = rest.split_whitespace().peekable();
            while words.peek().is_some_and(|w| w.starts_with("--")) {
                words.next();
            }
            let image = words.next().map(str::to_owned);
            if words.next().is_some_and(|w| w.eq_ignore_ascii_case("AS")) {
                if let Some(name) = words.next() {
                    stages.insert(name.to_owned());
                }
            }
            image
                .filter(|i| !stages.contains(i) && i != "scratch")
                .map(|i| ("base image", i))
        } else {
            None
        };
        if let Some((what, reference)) = found {
            if seen.insert(reference.clone()) {
                let state = if reference.contains("@sha256:") {
                    "pinned"
                } else {
                    "NOT pinned by digest"
                };
                out.push(format!("{what}: {reference} ({state})"));
            }
        }
    }
    out
}

/// The text the operator reads before the build: what it fetches, with the
/// pins read from the release's own files, then the estimate and the honest
/// statement about limits.
pub fn briefing(env: &Env<'_, '_>) -> Vec<String> {
    if env.opts.images == ImageSource::Archive {
        let mut lines = vec!["loads these archives into the node account's rootless daemon, one `docker load` each, run as that account on a pipe (the account is never given a path). The script opens each file once, refuses unless its directory and every one above it belong to root and are closed to others, and compares the digest below with the bytes it pipes:".to_owned()];
        lines.extend(
            env.opts
                .archives
                .iter()
                .map(|a| format!("  | {} (SHA-256 you gave: {})", a.path.display(), a.sha256)),
        );
        lines.push("limit: the release publishes no list of archive digests, so each digest is the one you gave. The flow cannot list the images a daemon holds, so it cannot tell you the archives held the images the project needs; S6 (not built) is where a missing image would show.".to_owned());
        return lines;
    }
    let mut lines = vec![
        "the build downloads these (read from deploy/Dockerfile; each is marked pinned or not):"
            .to_owned(),
    ];
    match env
        .facts
        .read_trusted(&env.inst.release_dir.join(DOCKERFILE))
    {
        Ok(text) => {
            let pins = pinned_inputs(&text);
            if pins.is_empty() {
                lines.push("  (no input found in the Dockerfile: do not go on until you have read it)".to_owned());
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
    lines.push("the node account's own rootless Docker daemon is made by stage S3 before this one; without it the build stops at the daemon's socket.".to_owned());
    lines
}

/// The commands of the stage, in order.
pub fn commands(env: &Env<'_, '_>) -> Vec<Command> {
    if env.opts.images == ImageSource::Archive {
        let mut all = vec![wrapper(env, &["node", "config", "--images"], Effect::Reads)];
        all.extend(env.opts.archives.iter().map(|a| load_command(env, a, &[])));
        return all;
    }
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

/// The command that loads one archive into the node account's daemon.
///
/// `expected` is each `repository:tag` the node project resolves to: the script
/// fails a load that adds or moves any other tag. The preview of the stage has not
/// asked Compose yet and shows none.
fn load_command(
    env: &Env<'_, '_>,
    archive: &crate::preflight::Artifact,
    expected: &[String],
) -> Command {
    let path = archive.path.to_string_lossy();
    let mut args: Vec<&str> = vec!["--image-sha256", &archive.sha256];
    for tag in expected {
        args.extend(["--expect-image", tag]);
    }
    args.push(&path);
    node_daemon_command(env, "load-image", &args, Effect::Changes)
}

/// The `repository:tag` of each image in the output of `config --images`; an
/// image named by digest alone has no tag to expect and is left out.
fn tags(output: &str) -> Vec<String> {
    let mut all: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter_map(|l| {
            let name = l.split('@').next().unwrap_or(l);
            let (repo, tag) = name.rsplit_once(':')?;
            let plain = |s: &str| {
                !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._/-:".contains(c))
            };
            (!tag.contains('/') && plain(repo) && plain(tag)).then(|| name.to_owned())
        })
        .collect();
    all.sort();
    all.dedup();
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
/// proxy's is not. This is a first look only: it cannot show that Compose
/// applied the whole overlay (the proxy leaves through a `profiles` key every
/// Compose reads), which is what [`crate::resolved::verify_pods_only`] is for.
/// Other overlays the instance names (the memory sidecar, for one) may add
/// images, so extras are allowed; they are returned, to be shown.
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
        "the pods-only overlay was not applied: check STRATUM_NODE_OVERRIDES"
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

/// What the read-only look at the node project found.
enum Inspected {
    /// A command did not answer (no node account yet, no daemon to ask): not
    /// an error of the plan, and the stage's own run reads it again.
    Unreadable(Failure),
    /// The project fits the profile; the images other overlays also build,
    /// and the warnings the resolved configuration earned (none that stop
    /// the build).
    Fits(Vec<String>, Vec<String>),
}

fn failure_of(cmd: &Command, out: &Outcome) -> Failure {
    Failure {
        what: format!("{} (exit {})", cmd.display(), out.code),
        output: format!("{}{}", out.stdout, out.stderr),
    }
}

/// Reads the node project as the node account and checks it against the
/// profile. All of it goes through the release's wrapper, so the Compose that
/// answers is the one the build will use, with the account's own plugin
/// directories, not root's.
///
/// For pods-only that is three reads: the Compose version (the overlay's tags
/// need [`OVERLAY_MIN_COMPOSE`]), the resolved images, and the resolved
/// configuration as JSON, which must hold none of the work plane.
///
/// # Errors
/// The first check that failed, or a command that could not be run at all.
fn inspect(env: &mut Env<'_, '_>) -> Result<Inspected, Failure> {
    let pods_only = env.opts.profile == Profile::PodsOnly;
    let federation = crate::preflight::names_overlay(
        &env.inst.node_overrides,
        &env.inst.release_dir,
        FEDERATION_OVERLAY,
    );
    if pods_only || federation {
        let overlay = if pods_only {
            PODS_ONLY_OVERLAY
        } else {
            FEDERATION_OVERLAY
        };
        let cmd = wrapper(env, &["node", "version", "--short"], Effect::Reads);
        let out = run(env, &cmd)?;
        if !out.success() {
            return Ok(Inspected::Unreadable(failure_of(&cmd, &out)));
        }
        let (major, minor, patch) = OVERLAY_MIN_COMPOSE;
        match parse_compose_version(&out.stdout) {
            Some(v) if version_at_least(&v, major, minor, patch) => {}
            other => {
                return Err(Failure {
                    what: "the node account's Docker Compose".into(),
                    output: format!(
                        "it is {}; the {overlay} overlay needs {major}.{minor}.{patch} or later, because it uses the `!override` tag, which older releases do not support (the result is undefined: lists may be merged rather than replaced). Upgrade the Docker Compose plugin the node account runs (docker-compose-plugin, or its own ~/.docker/cli-plugins), then run again",
                        other.unwrap_or_else(|| "not a version this flow can read".to_owned())
                    ),
                })
            }
        }
    }
    let cmd = wrapper(env, &["node", "config", "--images"], Effect::Reads);
    let out = run(env, &cmd)?;
    if !out.success() {
        return Ok(Inspected::Unreadable(failure_of(&cmd, &out)));
    }
    let extras = verify_node_images(env.opts.profile, &out.stdout).map_err(|why| Failure {
        what: "the node project's images".into(),
        output: why,
    })?;
    let mut warnings = Vec::new();
    let cmd = wrapper(env, &["node", "config", "--format", "json"], Effect::Reads);
    let out = run(env, &cmd)?;
    if out.success() {
        match crate::resolved::admin_listen_problems(&out.stdout) {
            Ok(problems) => warnings.extend(problems),
            // A check that could not be made is said, not skipped.
            Err(why) => warnings.push(format!(
                "the node's administrator listener could not be checked: {why}"
            )),
        }
    } else if pods_only {
        return Ok(Inspected::Unreadable(failure_of(&cmd, &out)));
    } else {
        warnings.push(format!(
            "the node's administrator listener could not be checked: {}",
            failure_of(&cmd, &out).output
        ));
    }
    if pods_only {
        if let Err(found) = crate::resolved::verify_pods_only(&out.stdout) {
            return Err(Failure {
                what: "the node project still has the work plane, or it could not be checked".into(),
                output: format!(
                    "{}\nthe pods-only profile is the overlay alone: another overlay in STRATUM_NODE_OVERRIDES, or a Compose that did not apply the overlay's tags, leaves these in. Nothing was built",
                    found.join("\n")
                ),
            });
        }
    }
    Ok(Inspected::Fits(extras, warnings))
}

/// The warnings of the resolved configuration as text for the check's line,
/// with the overlays the instance names, which is where a local `command`
/// comes from.
fn warning_text(env: &Env<'_, '_>, warnings: &[String]) -> String {
    if warnings.is_empty() {
        return String::new();
    }
    let overrides = if env.inst.node_overrides.is_empty() {
        "none".to_owned()
    } else {
        env.inst.node_overrides.join(", ")
    };
    format!(
        "; warning: {} (STRATUM_NODE_OVERRIDES names: {overrides})",
        warnings.join("; ")
    )
}

/// The read-only check: what Compose resolves for the node project, as the
/// node account, must fit the profile. A configuration that cannot be read yet
/// is not an error here (the stage's own run reads it again and reports it).
///
/// # Errors
/// A resolved project that is not the profile's.
pub fn check(env: &mut Env<'_, '_>) -> Result<String, DeployError> {
    match inspect(env).map_err(|f| DeployError::failed(format!("{}: {}", f.what, f.output)))? {
        Inspected::Unreadable(f) => Ok(format!(
            "the node project's Compose configuration cannot be read yet ({})",
            last_line(&f.output)
        )),
        Inspected::Fits(extra, warnings) => {
            let also = if extra.is_empty() {
                String::new()
            } else {
                format!(
                    " (the instance's other overlays also build: {})",
                    extra.join(", ")
                )
            };
            let repeat = if env.opts.images == ImageSource::Archive {
                "a repeat of a load adds no image the daemon already holds"
            } else {
                "a repeat is a cached rebuild"
            };
            Ok(format!("the images this host holds cannot be listed through the release's scripts, so the stage is offered on every run; {repeat}{also}{}", warning_text(env, &warnings)))
        }
    }
}

/// Runs the stage: verify, then build, node project first.
///
/// # Errors
/// The command that failed and its output.
pub fn execute(env: &mut Env<'_, '_>) -> Result<(), Failure> {
    match inspect(env)? {
        Inspected::Unreadable(failure) => return Err(failure),
        Inspected::Fits(_, warnings) => {
            // Never silent: the build goes ahead, and the warning is on the
            // screen before it starts.
            for warning in &warnings {
                let _ = env.ui.line(&format!("warning: {warning}"));
            }
        }
    }
    if env.opts.images == ImageSource::Archive {
        // Each load is the script's own verdict on the file as it opens it. A refusal
        // (a digest that differs now, a directory someone else can write) stops the
        // stage at that archive and the ones before it stay loaded.
        let config = wrapper(env, &["node", "config", "--images"], Effect::Reads);
        let resolved = run(env, &config)?;
        if !resolved.success() {
            return Err(failure_of(&config, &resolved));
        }
        let expected = tags(&resolved.stdout);
        for archive in env.opts.archives.clone() {
            let out = run_ok(env, &load_command(env, &archive, &expected))?;
            env.ui.external(4, &out.stdout).map_err(|e| Failure {
                what: "output".into(),
                output: e.to_string(),
            })?;
        }
        return Ok(());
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
    fn inputs_are_read_from_syntax_and_from_froms_and_marked_pinned_or_not() {
        let text = "# syntax=docker/dockerfile:1.29.0@sha256:aaa\nFROM rust:1.99-slim@sha256:bbb AS tools\nFROM tools AS workspace\nFROM --platform=$BUILDPLATFORM gcr.io/x/cc:nonroot@sha256:ccc AS gate\nFROM gcr.io/x/cc:nonroot@sha256:ccc AS pod\nFROM debian:12-slim AS loose\nFROM gate\nFROM scratch\nRUN echo FROM nothing@sha256:ddd\n";
        assert_eq!(
            pinned_inputs(text),
            [
                "BuildKit frontend: docker/dockerfile:1.29.0@sha256:aaa (pinned)",
                "base image: rust:1.99-slim@sha256:bbb (pinned)",
                "base image: gcr.io/x/cc:nonroot@sha256:ccc (pinned)",
                "base image: debian:12-slim (NOT pinned by digest)",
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
        // Another overlay (the memory sidecar, for one) adds an image; it is
        // allowed and reported, for either profile. The image check is only a
        // first look: that the work plane is gone is decided from the
        // resolved configuration (`resolved`), and the egress service, whose
        // image is stratum-egress-jobs, is refused for pods-only there and in
        // preflight.
        let more = format!("{full}ruvnet/ruvector-postgres:2.0.5\n");
        assert_eq!(
            verify_node_images(Profile::Full, &more),
            Ok(vec!["ruvnet/ruvector-postgres".to_owned()])
        );
        assert_eq!(
            verify_node_images(
                Profile::PodsOnly,
                &format!("{pods}ruvnet/ruvector-postgres:2.0.5\n")
            ),
            Ok(vec!["ruvnet/ruvector-postgres".to_owned()])
        );
    }
}
